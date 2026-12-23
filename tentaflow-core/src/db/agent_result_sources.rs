// =============================================================================
// File: db/agent_result_sources.rs - v250: who may read what the agents wrote before their runs
//       recorded the sources they had read.
// =============================================================================

use std::collections::HashMap;

use anyhow::Result;
use chrono::{Duration, NaiveDateTime};
use rusqlite::{params, types::FromSql, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tracing::info;

use super::repository::LOCAL_NODE_ID_SETTING;
use crate::sync::{core_baseline::BASELINE_ADOPT_STATE_KEY, runtime::UNIDENTIFIED_NODE};

/// The blocks that give the model nothing of a source. `tool_exec` may stand here, because a
/// tool that ran has left messages of its own in the conversation.
const PLAIN_BLOCKS: [&str; 12] = [
    "trigger",
    "stt",
    "combine",
    "agent",
    "tts",
    "output",
    "conversation_history",
    "agent_context",
    "compact_context",
    "llm",
    "tool_exec",
    "persist_turn",
];

/// A run whose question is the result of a sub-agent.
const HANDS_OVER: &str = "prompt LIKE 'A delegated task you spawned finished with this result:%'";

/// No run from before says what it was made from. Its result, the task of a sub-agent and one
/// that hands a result over therefore get a grant that names nobody: they keep their text, and
/// it is not given out.
///
/// The exception is an answer in the chat for which all that is stored agrees that only the
/// person's own conversation went into it. It gets the grant of a run that read no source, so
/// that person reads it as before, and nobody else does.
pub(super) fn settle_results_from_before(conn: &Connection) -> Result<()> {
    let own = own_answers(conn)?;
    for (id, grant) in &own {
        conn.execute(
            "UPDATE agent_runs SET document_access = ?2 WHERE id = ?1",
            [id, grant],
        )?;
    }
    let closed = conn.execute(
        &format!(
            "UPDATE agent_runs SET document_access = '{{}}'
             WHERE document_access IS NULL AND (result <> '' OR (prompt <> '' AND (
               parent_run_id IS NOT NULL OR {HANDS_OVER})))"
        ),
        [],
    )?;
    info!(
        kept_open = own.len(),
        closed, "agent results from before their sources were recorded"
    );
    Ok(())
}

/// The runs whose answer was made from their person's own conversation only, with the grant each
/// one gets.
fn own_answers(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut own = Vec::new();
    let Some(dated_since) = flows_dated_since(conn)? else {
        return Ok(own);
    };
    let runs = chat_runs(conn)?;
    let mut flows = HashMap::new();
    // A run reads the conversation before it, so each answer stands on all the earlier ones.
    for conversation in conversations(conn, &runs)? {
        for run in &conversation {
            let reader = (&run.org, &run.user);
            if reader != (&conversation[0].org, &conversation[0].user)
                || !read_nothing(conn, run, dated_since, &mut flows)?
            {
                break;
            }
            let grant = json!({
                "org": run.org, "user": run.user, "shared": false, "documents": [],
                "sources": {"projects": [], "documents": []},
            });
            own.push((run.id.clone(), grant.to_string()));
        }
    }
    Ok(own)
}

/// A finished run of a person in the chat.
struct Run {
    id: String,
    org: String,
    user: String,
    correlation: String,
    execution: i64,
    created: NaiveDateTime,
    finished: NaiveDateTime,
}

/// A question with its answer, so that no text is kept in memory.
type Turn = [u8; 32];

fn turn(question: &str, answer: &str) -> Turn {
    let mut hash = Sha256::new();
    hash.update((question.len() as u64).to_le_bytes());
    hash.update(question);
    hash.update(answer);
    hash.finalize().into()
}

/// A value of another type than it should have, or text that is none, counts as missing. It
/// proves nothing and must not stop the upgrade.
fn get<T: FromSql>(row: &Row<'_>, column: &str) -> Option<T> {
    row.get::<_, Option<T>>(column).ok().flatten()
}

fn text(row: &Row<'_>, column: &str) -> Option<String> {
    get(row, column).filter(|text: &String| !text.is_empty())
}

fn time(row: &Row<'_>, column: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(&text(row, column)?, "%Y-%m-%d %H:%M:%S").ok()
}

/// Every question and answer of a run, and the run when it is a finished one from the chat.
/// `None` also when several runs share both texts: the stored messages do not say whose they are.
fn chat_runs(conn: &Connection) -> Result<HashMap<Turn, Option<Run>>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT id, org_id, user_id, prompt, result, correlation_id, flow_execution_id,
                created_at, finished_at,
                document_access IS NULL AND status = 'completed' AND origin = 'chat'
                  AND actor_kind = 'user' AND actor_user_id = user_id
                  AND parent_run_id IS NULL AND NOT {HANDS_OVER} AS chat
         FROM agent_runs WHERE prompt <> '' AND result <> ''"
    ))?;
    let read = |row: &Row<'_>| {
        get(row, "chat").filter(|chat: &bool| *chat)?;
        Some(Run {
            id: text(row, "id")?,
            org: text(row, "org_id")?,
            user: text(row, "user_id")?,
            correlation: text(row, "correlation_id")?,
            execution: get(row, "flow_execution_id")?,
            created: time(row, "created_at")?,
            finished: time(row, "finished_at")?,
        })
    };
    let mut runs = HashMap::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if let (Some(question), Some(answer)) = (text(row, "prompt"), text(row, "result")) {
            runs.entry(turn(&question, &answer))
                .and_modify(|run| *run = None)
                .or_insert_with(|| read(row));
        }
    }
    Ok(runs)
}

/// The runs that each conversation starts with, up to the first message that is anything else
/// than a question with its answer right behind it. A tool, a sub-agent, a document, a file and
/// a gap all end it, and so does a turn that is stored more than once.
fn conversations<'a>(
    conn: &Connection,
    runs: &'a HashMap<Turn, Option<Run>>,
) -> Result<Vec<Vec<&'a Run>>> {
    let mut stmt = conn.prepare(
        "SELECT session_id, org_id, owner, org_id IS NULL AND owner IS NULL AS unowned,
                seq, role, content, created_at,
                COALESCE(tool_calls, '[]') = '[]' AND COALESCE(tool_call_id, payload_ref,
                  payload_kind, citations_json, document_access, superseded_by) IS NULL AS plain
         FROM conversation_messages ORDER BY session_id, seq",
    )?;
    let mut conversations: Vec<Vec<&Run>> = Vec::new();
    let mut stored = HashMap::<&str, usize>::new();
    let (mut session, mut next, mut whole, mut asked) = (None, 0_i64, false, None);
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let this = text(row, "session_id");
        if this.is_none() || this != session {
            conversations.push(Vec::new());
            (next, whole, asked) = (0, this.is_some(), None);
            session = this;
        }
        whole &= get(row, "plain") == Some(true) && get(row, "seq") == Some(next);
        next += 1;
        let owner = match get(row, "unowned") {
            Some(true) => None,
            _ => Some((text(row, "org_id"), text(row, "owner"))),
        };
        let question = asked.take();
        match (text(row, "role").as_deref(), text(row, "content")) {
            (Some("user"), Some(content)) => {
                whole &= question.is_none();
                asked = Some((content, owner));
            }
            (Some("assistant"), Some(answer)) => {
                let run = question.and_then(|(question, asker)| {
                    let run = runs.get(&turn(&question, &answer))?.as_ref()?;
                    *stored.entry(&run.id).or_default() += 1;
                    let own = (Some(run.org.clone()), Some(format!("user:{}", run.user)));
                    let at = time(row, "created_at")?;
                    let fits = asker == owner
                        && owner.is_none_or(|owner| owner == own)
                        && (run.created..=run.finished).contains(&at);
                    fits.then_some(run)
                });
                match (run, conversations.last_mut()) {
                    (Some(run), Some(conversation)) if whole => conversation.push(run),
                    _ => whole = false,
                }
            }
            _ => whole = false,
        }
    }
    for conversation in &mut conversations {
        let once = |run: &&&Run| stored.get(run.id.as_str()) == Some(&1);
        conversation.truncate(conversation.iter().take_while(once).count());
    }
    Ok(conversations)
}

/// Whether no block and no other flow could give a source to this run.
fn read_nothing(
    conn: &Connection,
    run: &Run,
    dated_since: NaiveDateTime,
    flows: &mut HashMap<String, Option<NaiveDateTime>>,
) -> Result<bool> {
    let mut stmt = conn.prepare_cached(
        "SELECT flow_id, parent_execution_id, started_at, execution_log,
                status = 'completed' AND origin = 'chat' AND correlation_id = ?2
                  AND actor_user_id = ?3 AS same
         FROM flow_executions WHERE id = ?1",
    )?;
    // From the flow of the agent up to the flow of the chat.
    let mut chain = Vec::new();
    let mut next = Some(run.execution);
    while let Some(id) = next {
        let mut rows = stmt.query(params![id, run.correlation, run.user])?;
        let Some(row) = rows.next()? else {
            return Ok(false);
        };
        let (Some(true), Some(flow), Some(started), Some(log), Ok(parent)) = (
            get(row, "same"),
            text(row, "flow_id"),
            time(row, "started_at"),
            text(row, "execution_log"),
            row.get::<_, Option<i64>>("parent_execution_id"),
        ) else {
            return Ok(false);
        };
        let changed = match flows.get(&flow) {
            Some(known) => *known,
            None => {
                let read = plain_flow_changed_at(conn, &flow)?;
                flows.insert(flow, read);
                read
            }
        };
        // A running node may use a compiled flow for a minute after its change.
        let in_force = changed
            .is_some_and(|changed| changed.max(dated_since) + Duration::minutes(2) < started);
        if !in_force
            || !plain_steps(&log, chain.is_empty())
            || parent.is_some_and(|parent| parent >= id)
        {
            return Ok(false);
        }
        chain.push(id);
        next = parent;
    }
    // A flow behind the name of a model runs under the same person with nothing that ties it to
    // the run, so any other flow of that person in this time may be one. Ids follow the time.
    let mut stmt = conn.prepare_cached(
        "SELECT id, started_at, actor_user_id IS ?2 AS same
         FROM flow_executions WHERE id > ?1 ORDER BY id",
    )?;
    let mut rows = stmt.query(params![chain.last(), run.user])?;
    while let Some(row) = rows.next()? {
        if time(row, "started_at").is_some_and(|at| at > run.finished) {
            break;
        }
        if get(row, "same") == Some(true) && get(row, "id").is_none_or(|id| !chain.contains(&id)) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn is_plain(block: &Value) -> bool {
    block
        .as_str()
        .is_some_and(|kind| PLAIN_BLOCKS.contains(&kind))
}

/// Whether only plain blocks ran and none failed, and `stored` that one of them stored the turn.
fn plain_steps(log: &str, stored: bool) -> bool {
    let Ok(Value::Array(steps)) = serde_json::from_str(log) else {
        return false;
    };
    let ended = |step: &Value, how: &str| step["status"]["status"] == how;
    let stores = |step: &Value| step["node_type"] == "persist_turn" && ended(step, "ok");
    !steps.is_empty()
        && steps.iter().all(|step| {
            is_plain(&step["node_type"]) && (ended(step, "ok") || ended(step, "skipped"))
        })
        && (!stored || steps.iter().any(stores))
}

/// When a flow made of plain blocks only was last changed. The steps of a run are not enough:
/// of a loop they name just the first block. A conversation chosen in a block may be another one,
/// and a published flow is registered again without a new time.
fn plain_flow_changed_at(conn: &Connection, flow: &str) -> Result<Option<NaiveDateTime>> {
    let mut stmt = conn.prepare_cached(
        "SELECT flow_json, updated_at FROM flows WHERE id = ?1 AND published_model_name IS NULL",
    )?;
    let mut rows = stmt.query([flow])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let graph = text(row, "flow_json").and_then(|graph| serde_json::from_str(&graph).ok());
    let plain = graph.is_some_and(|graph: Value| {
        graph["nodes"].as_array().is_some_and(|nodes| {
            !nodes.is_empty()
                && nodes.iter().all(|node| {
                    let session = &node["config"]["session_id"];
                    is_plain(&node["type"]) && (session.is_null() || session == "")
                })
        })
    });
    Ok(time(row, "updated_at").filter(|_| plain))
}

/// Since when a flow cannot have changed without a new `updated_at`. Taking a baseline over from
/// another node replaces the flows and leaves their time. It records itself in `settings`, but
/// that record is also removed, so without it only a node that has met no other one is sure.
fn flows_dated_since(conn: &Connection) -> Result<Option<NaiveDateTime>> {
    let mut stmt = conn.prepare("SELECT updated_at FROM settings WHERE key = ?1")?;
    let mut rows = stmt.query([BASELINE_ADOPT_STATE_KEY])?;
    if let Some(row) = rows.next()? {
        return Ok(time(row, "updated_at"));
    }
    let local: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [LOCAL_NODE_ID_SETTING],
            |row| Ok(get(row, "value")),
        )
        .optional()?
        .flatten();
    let met: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM (
             SELECT node_id FROM sync_nodes UNION SELECT node_id FROM trusted_nodes
             UNION SELECT node_id FROM revoked_nodes UNION SELECT hlc_node FROM core_resource_versions)
         WHERE node_id IS NOT ?1 AND node_id <> ?2)",
        params![local, UNIDENTIFIED_NODE],
        |row| row.get(0),
    )?;
    Ok((!met).then_some(NaiveDateTime::MIN))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_studio::citations::{DocumentAccess, Withheld, CONTINUATION};

    const STEPS: &str = r#"[{"node_type":"trigger","status":{"status":"ok"}},
        {"node_type":"tts","status":{"status":"skipped"}},
        {"node_type":"persist_turn","status":{"status":"ok"}}]"#;

    /// A database with runs from before.
    struct Old {
        conn: Connection,
        minute: u32,
    }

    impl Old {
        fn new() -> Self {
            let conn = Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            for (flow, block, changed) in [
                ("chat", "agent", "2026-11-01"),
                ("plain", "llm", "2026-11-01"),
                ("searching", "knowledge_search", "2026-11-01"),
                ("edited", "llm", "2026-12-02"),
            ] {
                let graph = json!({"nodes": [
                    {"id": "t", "type": "trigger"},
                    {"id": "b", "type": block, "region": "loop"},
                    {"id": "p", "type": "persist_turn", "config": {}},
                ], "edges": []});
                conn.execute(
                    "INSERT INTO flows (id, name, flow_json, status, updated_at)
                     VALUES (?1, ?1, ?2, 'active', ?3 || ' 10:00:00')",
                    params![flow, graph.to_string(), changed],
                )
                .unwrap();
            }
            Self { conn, minute: 0 }
        }

        /// A turn of anna, a minute after the one before: "question <id>" and "answer <id>".
        fn turn(&mut self, id: &str, session: &str, seq: i64, flow: &str, steps: &str) {
            self.minute += 1;
            let at = |second: u32| format!("2026-12-01 10:{:02}:{second:02}", self.minute);
            let execution = |flow: &str, parent: Option<i64>| {
                self.conn
                    .execute(
                        "INSERT INTO flow_executions (flow_id, parent_execution_id, started_at,
                            status, execution_log, origin, actor_kind, actor_user_id, correlation_id)
                         VALUES (?1, ?2, ?3, 'completed', ?4, 'chat', 'user', 'anna', ?5)",
                        params![flow, parent, at(0), steps, id],
                    )
                    .unwrap();
                self.conn.last_insert_rowid()
            };
            let chat = execution("chat", None);
            let agent = execution(flow, Some(chat));
            self.conn
                .execute(
                    "INSERT INTO agent_runs (id, agent_id, user_id, org_id, status, prompt, result,
                        flow_execution_id, created_at, finished_at, origin, actor_kind,
                        actor_user_id, correlation_id)
                     VALUES (?1, 'helper', 'anna', 'org', 'completed', 'question ' || ?1,
                        'answer ' || ?1, ?2, ?3, ?4, 'chat', 'user', 'anna', ?1)",
                    params![id, agent, at(0), at(30)],
                )
                .unwrap();
            for (seq, role, text) in [
                (seq, "user", "question "),
                (seq + 1, "assistant", "answer "),
            ] {
                self.conn
                    .execute(
                        "INSERT INTO conversation_messages
                            (session_id, seq, role, content, created_at)
                         VALUES (?1, ?2, ?3, ?4 || ?5, ?6)",
                        params![session, seq, role, text, id, at(20)],
                    )
                    .unwrap();
            }
        }
    }

    /// Only the turns made from nothing but the person's own conversation are given back, to
    /// that person alone. Whatever is damaged or leaves a doubt closes a turn and the later ones
    /// of its conversation, and does not stop the upgrade.
    #[tokio::test]
    async fn an_old_answer_is_given_back_only_when_all_that_is_stored_agrees() {
        let mut old = Old::new();
        old.turn("first", "a", 0, "plain", STEPS);
        old.turn("second", "a", 2, "plain", STEPS);
        old.turn("searched", "b", 0, "searching", STEPS);
        old.turn("after-searched", "b", 2, "plain", STEPS);
        old.turn("edited", "c", 0, "edited", STEPS);
        old.turn("gap", "d", 1, "plain", STEPS);
        for (id, steps) in [
            ("no-steps", "[]"),
            ("damaged-steps", "[{"),
            ("no-list", r#"{"node_type":"persist_turn"}"#),
            ("no-type", r#"[{"status":{"status":"ok"}}]"#),
            (
                "not-stored",
                r#"[{"node_type":"llm","status":{"status":"ok"}}]"#,
            ),
        ] {
            old.turn(id, id, 0, "plain", steps);
        }
        for id in [
            "tool",
            "twin",
            "other-twin",
            "no-time",
            "owned",
            "foreign",
            "abroad",
            "handed",
        ] {
            old.turn(id, id, 0, "plain", STEPS);
        }
        old.turn("bobs", "e", 0, "plain", STEPS);
        old.turn("after-bobs", "e", 2, "plain", STEPS);
        old.turn("beside", "f", 0, "plain", STEPS);
        let sql = "
            INSERT INTO flow_executions (flow_id, started_at, status, actor_user_id)
                SELECT 'searching', finished_at, 'completed', 'anna' FROM agent_runs
                WHERE id = 'beside';
            UPDATE conversation_messages SET seq = 3 WHERE content = 'answer tool';
            INSERT INTO conversation_messages (session_id, seq, role, content, tool_calls)
                VALUES ('tool', 1, 'assistant', '', '[{}]'), ('tool', 2, 'tool', 'found', NULL);
            UPDATE agent_runs SET prompt = 'question twin', result = 'answer twin'
                WHERE id = 'other-twin';
            UPDATE conversation_messages SET content = replace(content, 'other-', '')
                WHERE session_id = 'other-twin';
            UPDATE flow_executions SET started_at = x'ff' WHERE correlation_id = 'no-time';
            UPDATE conversation_messages SET org_id = 'org', owner = 'user:anna'
                WHERE session_id = 'owned';
            UPDATE conversation_messages SET org_id = 'org', owner = 'user:bob'
                WHERE session_id = 'foreign';
            UPDATE conversation_messages SET org_id = 'other', owner = 'user:anna'
                WHERE session_id = 'abroad';
            UPDATE agent_runs SET prompt = 'CONTINUATION' WHERE id = 'handed';
            UPDATE conversation_messages SET content = 'CONTINUATION'
                WHERE content = 'question handed';
            UPDATE agent_runs SET user_id = 'bob', actor_user_id = 'bob' WHERE id = 'bobs';
            UPDATE flow_executions SET actor_user_id = 'bob' WHERE correlation_id = 'bobs';";
        old.conn
            .execute_batch(&sql.replace("CONTINUATION", &format!("{CONTINUATION} found")))
            .unwrap();
        settle_results_from_before(&old.conn).unwrap();
        settle_results_from_before(&old.conn).unwrap();

        let ids: Vec<String> = old
            .conn
            .prepare("SELECT id FROM agent_runs")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let db: crate::db::DbPool = std::sync::Arc::new(crate::db::Db::from_connection(old.conn));
        for id in ids {
            let expected = match id.as_str() {
                "first" | "second" | "owned" => Ok(format!("answer {id}")),
                "bobs" => Err(Withheld::OtherPerson),
                _ => Err(Withheld::Unrecorded),
            };
            let given = DocumentAccess::agent_result(&db, &id, "org", "anna", None).await;
            assert_eq!(given, Some(expected), "{id}");
        }
        let bobs = DocumentAccess::agent_result(&db, "bobs", "org", "bob", None).await;
        assert_eq!(bobs, Some(Ok("answer bobs".to_owned())));
        for (org, user) in [("org", "admin"), ("other", "anna")] {
            let given = DocumentAccess::agent_result(&db, "first", org, user, None).await;
            assert_eq!(given, Some(Err(Withheld::OtherPerson)), "{user} in {org}");
        }
    }

    /// A baseline of another node replaces a flow without a sign on the flow itself.
    #[test]
    fn an_old_answer_stays_closed_when_its_flow_may_have_been_replaced() {
        let adopted = |day: &str| {
            format!(
                "INSERT INTO settings (key, value, updated_at)
                 VALUES ('{BASELINE_ADOPT_STATE_KEY}', '{{}}', '{day} 10:00:00')"
            )
        };
        for (met, open) in [
            (String::new(), true),
            (adopted("2026-11-30"), true),
            (adopted("2026-12-02"), false),
            (
                "INSERT INTO revoked_nodes (node_id) VALUES ('other')".into(),
                false,
            ),
        ] {
            let mut old = Old::new();
            old.turn("first", "a", 0, "plain", STEPS);
            old.conn.execute_batch(&met).unwrap();
            assert_eq!(own_answers(&old.conn).unwrap().len() == 1, open, "{met}");
        }
    }
}
