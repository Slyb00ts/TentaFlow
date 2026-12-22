// ===== File: events/browse.rs - the cross-run query behind the Events browser =====
//
// `store::read_run` answers "what happened in THIS run". The browser asks the
// other question - "what happened on this node, newest first, narrowed to the
// origins / actor / window I care about" - and that is a different query shape:
// no run in hand, a variable set of predicates, and a page boundary that has to
// survive a log which is appended to and swept while a person is reading it.
//
// **Paging is KEYSET, not OFFSET.** Two reasons, both structural rather than
// stylistic. (1) `run_events` is written continuously and the retention sweep
// deletes from the other end, so the row COUNT before any given row changes
// between two requests; `LIMIT ?  OFFSET ?` names a count, so page 2 fetched a
// second later silently repeats rows that new appends pushed down and skips the
// ones that fell off. A cursor names a POSITION in the order, so it stays
// correct under both. (2) SQLite implements OFFSET by producing and discarding
// the skipped rows, so the cost of page N grows with N - on a diagnostic log
// sized in millions of rows the deep pages are exactly the ones an investigator
// scrolls to. The price is that there is no jump-to-page-17, which a timeline
// browser does not offer anyway.
//
// The order is `at_ms DESC, run_id DESC, seq DESC`. `at_ms` alone is NOT a
// total order - a burst of events shares a millisecond - so the cursor carries
// the table's primary key as the tiebreaker; without it the rows sharing the
// boundary millisecond are dropped or repeated.
//
// **Visibility is a WHERE clause, never a post-filter.** `restrict_to_actor_user_id`
// is part of the query, so a caller who may see only their own runs never has
// another principal's row in memory, cannot page past a hidden row into a wrong
// cursor, and gets a full page of what they may see rather than a page with
// holes in it.
//
// Nothing here derives, pairs or totals anything: a page is the rows as stored.
// A run that is still in flight has an opening event and no closing one, and
// that is what the browser receives - the duration it does not have is not
// computed here (invariant 6).

use anyhow::{anyhow, Result};
use rusqlite::types::Value;

use crate::db::DbPool;
use crate::flow_engine::dispatcher::FlowOrigin;

use super::store::{
    decode_stored_row, read_stored_row, StoredEvent, MAX_READ_LIMIT, STORED_COLUMNS,
};

/// Position in the browse order. Produced by [`browse`], consumed by the next
/// call; the three parts together are unique because `(run_id, seq)` is the
/// table's primary key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventCursor {
    pub at_ms: i64,
    pub run_id: String,
    pub seq: i64,
}

/// Everything the browse query may be narrowed by.
///
/// `origins` is typed as `FlowOrigin` rather than as strings: the slugs reach
/// SQL from a closed enum, so an origin this build does not know is refused at
/// the edge instead of quietly matching no rows and looking like an empty node.
#[derive(Debug, Default)]
pub struct EventFilter<'a> {
    /// `None` = no origin constraint. `Some(&[])` = every origin was deselected,
    /// which matches NOTHING - deselecting everything must not show everything.
    pub origins: Option<&'a [FlowOrigin]>,
    /// Exact `actor_id`: a user uuid, an API key uid, an addon instance id or a
    /// system component id.
    pub actor_id: Option<&'a str>,
    pub org_id: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub correlation_id: Option<&'a str>,
    /// Inclusive bounds on `at_ms`, epoch milliseconds.
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    pub search: Option<Search<'a>>,
    /// VISIBILITY, not a user-supplied filter: when set, only rows whose
    /// `actor_user_id` equals it. `actor_user_id` rather than `actor_id`
    /// because a run made by an API key bound to this user IS this user's run,
    /// and `actor_id` would hold the key's uid instead.
    pub restrict_to_actor_user_id: Option<&'a str>,
    /// `None` = first page.
    pub cursor: Option<&'a EventCursor>,
}

/// Free text over the run id, the call id, the flow node id and the stored
/// payload. The payload was redacted by the writer, so this searches what is on
/// disk and can never surface a value the writer removed.
///
/// The log keeps a flow and its blocks by id only; their names live in the main
/// database. The caller resolves which of them `text` names, so the match is
/// part of this query: it is paged and narrowed like every other predicate.
#[derive(Debug, Clone, Copy, Default)]
pub struct Search<'a> {
    pub text: &'a str,
    /// Ids of the flows whose name contains `text`.
    pub flows: &'a [String],
    /// Blocks whose name contains `text`.
    pub blocks: &'a [NamedBlock],
}

/// A block of a run's own flow, as the log can tell it apart: a node id repeats
/// between flows, and a node can change its type under the same id.
#[derive(Debug, serde::Serialize)]
pub struct NamedBlock {
    pub flow_id: String,
    pub node_id: String,
    pub step: String,
}

/// The rows a flow's name stands on: the opening of each of its runs. The ids
/// come as one JSON parameter, so their number never meets the variable limit.
const FLOW_NAMED: &str = "(kind = 'request_started' AND json_extract(payload_json, '$.flow_id') \
     IN (SELECT value FROM json_each(?)))";

/// The rows a block's name stands on: the starts of that block in runs of its
/// own flow. A step inside an agent has a parent call and a node id of another
/// flow, so it never answers to the name.
const BLOCK_NAMED: &str = "(kind = 'step_start' \
     AND json_extract(payload_json, '$.parent_call_id') IS NULL \
     AND (node_id, json_extract(payload_json, '$.step'), \
          (SELECT json_extract(opening.payload_json, '$.flow_id') FROM run_events AS opening \
           WHERE opening.run_id = run_events.run_id AND opening.kind = 'request_started' \
           ORDER BY opening.seq LIMIT 1)) \
     IN (SELECT json_extract(value, '$.node_id'), json_extract(value, '$.step'), \
                json_extract(value, '$.flow_id') FROM json_each(?)))";

/// One page plus the position to resume from.
#[derive(Debug)]
pub struct EventPage {
    pub events: Vec<StoredEvent>,
    /// `None` when the page came back short, which is the only evidence this
    /// query has that the result set ended. A page that filled exactly to the
    /// limit yields a cursor even when nothing follows it - the next request
    /// then comes back empty. Claiming "no more" without having looked would be
    /// asserting something the query never observed.
    pub next_cursor: Option<EventCursor>,
}

/// Escapes the LIKE metacharacters so a search for `100%` looks for the literal
/// text and not for "anything starting with 100". The escape character itself
/// goes first, otherwise it would escape the escapes this function just added.
fn like_pattern(needle: &str) -> String {
    let escaped = needle
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

fn predicates(filter:&EventFilter<'_>)->(Vec<String>,Vec<Value>){
    let mut conditions: Vec<String> = Vec::new();
    let mut params: Vec<Value> = Vec::new();

    if let Some(origins) = filter.origins {
        let placeholders = vec!["?"; origins.len()].join(", ");
        conditions.push(format!("origin IN ({placeholders})"));
        params.extend(origins.iter().map(|o| Value::Text(o.as_str().to_string())));
    }
    if let Some(actor_id) = filter.actor_id {
        conditions.push("actor_id = ?".to_string());
        params.push(Value::Text(actor_id.to_string()));
    }
    if let Some(org_id) = filter.org_id {
        conditions.push("org_id = ?".to_string());
        params.push(Value::Text(org_id.to_string()));
    }
    if let Some(session_id) = filter.session_id {
        conditions.push("session_id = ?".to_string());
        params.push(Value::Text(session_id.to_string()));
    }
    if let Some(correlation_id) = filter.correlation_id {
        conditions.push("correlation_id = ?".to_string());
        params.push(Value::Text(correlation_id.to_string()));
    }
    if let Some(from_ms) = filter.from_ms {
        conditions.push("at_ms >= ?".to_string());
        params.push(Value::Integer(from_ms));
    }
    if let Some(to_ms) = filter.to_ms {
        conditions.push("at_ms <= ?".to_string());
        params.push(Value::Integer(to_ms));
    }
    if let Some(search) = filter.search.filter(|s| !s.text.is_empty()) {
        let pattern = like_pattern(search.text);
        let mut matches = Vec::new();
        for column in ["run_id", "call_id", "node_id", "payload_json"] {
            matches.push(format!("{column} LIKE ? ESCAPE '\\'"));
            params.push(Value::Text(pattern.clone()));
        }
        if !search.flows.is_empty() {
            matches.push(FLOW_NAMED.to_string());
            params.push(Value::Text(serde_json::json!(search.flows).to_string()));
        }
        if !search.blocks.is_empty() {
            matches.push(BLOCK_NAMED.to_string());
            params.push(Value::Text(serde_json::json!(search.blocks).to_string()));
        }
        conditions.push(format!("({})", matches.join(" OR ")));
    }
    if let Some(user_id) = filter.restrict_to_actor_user_id {
        conditions.push("actor_user_id = ?".to_string());
        params.push(Value::Text(user_id.to_string()));
    }
    (conditions,params)
}

/// A page of events across runs, newest first.
///
/// `limit` is clamped exactly as `store::read_run` clamps it - one ceiling for
/// every reader of this table, so no caller can turn a browse into a full dump.
pub fn browse(pool: &DbPool, filter: &EventFilter<'_>, limit: usize) -> Result<EventPage> {
    // An explicitly empty origin set is answered without touching the database:
    // there is no row it could match, and `origin IN ()` is not valid SQLite.
    if filter.origins.is_some_and(|origins| origins.is_empty()) {
        return Ok(EventPage {
            events: Vec::new(),
            next_cursor: None,
        });
    }

    let limit = limit.clamp(1, MAX_READ_LIMIT);
    let (mut conditions,mut params)=predicates(filter);
    if let Some(cursor) = filter.cursor {
        // "Strictly after this position" spelled out in the ORDER BY's own
        // order. Written as nested comparisons rather than as a row-value
        // `(a, b, c) < (?, ?, ?)` because a row-value comparison is not usable
        // by SQLite's index machinery here.
        conditions.push(
            "(at_ms < ? OR (at_ms = ? AND (run_id < ? OR (run_id = ? AND seq < ?))))".to_string(),
        );
        params.push(Value::Integer(cursor.at_ms));
        params.push(Value::Integer(cursor.at_ms));
        params.push(Value::Text(cursor.run_id.clone()));
        params.push(Value::Text(cursor.run_id.clone()));
        params.push(Value::Integer(cursor.seq));
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conditions.join(" AND "))
    };
    params.push(Value::Integer(limit as i64));

    let sql = format!(
        "SELECT {STORED_COLUMNS} FROM run_events{where_clause} \
         ORDER BY at_ms DESC, run_id DESC, seq DESC LIMIT ?"
    );

    let conn = pool.read().map_err(|e| anyhow!("events db read: {e}"))?;
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params), read_stored_row)?;

    let mut events = Vec::new();
    for row in rows {
        events.push(decode_stored_row(row?)?);
    }

    let next_cursor = (events.len() == limit)
        .then(|| events.last())
        .flatten()
        .map(|last| EventCursor {
            at_ms: last.at_ms,
            run_id: last.run_id.clone(),
            seq: last.seq,
        });

    Ok(EventPage {
        events,
        next_cursor,
    })
}

pub(crate) struct EventGroup {
    pub anchor:StoredEvent,
    pub first_ms:i64,
    pub last_ms:i64,
    pub questions:u32,
    pub steps:u32,
    pub failures:u32,
    pub cancelled:u32,
    pub finished:u32,
    pub hits:u32,
    pub position:u32,
    pub total:u32,
    /// Every matching execution of a question, the first one first. Empty on a
    /// conversation and for a question executed once.
    pub executions:Vec<EventExecution>,
}

/// One execution of a question: its first run, or one that repeated it.
pub(crate) struct EventExecution {
    pub anchor:StoredEvent,
    pub first_ms:i64,
    pub last_ms:i64,
    pub steps:u32,
    pub failed:bool,
    pub cancelled:bool,
    pub finished:bool,
    pub hits:u32,
    /// Which repeat of the question it is; 0 is its first execution.
    pub repeat:u32,
}

/// What one page of the tree lists.
#[derive(Clone, Copy)]
pub(crate) enum Branch<'a> {
    Conversations,
    /// Only the conversation this run belongs to.
    Conversation(&'a str),
    /// The questions of the conversation this run belongs to.
    Questions(&'a str),
}

// A session id can be supplied by an integration. It never establishes common ownership.
const ROOT_KEY:&str = "json_array(org_id,origin,actor_kind,actor_id,actor_user_id,
    CASE WHEN NULLIF(session_id,'') IS NOT NULL AND COALESCE(actor_user_id,actor_id) IS NOT NULL
         THEN 'session:' || session_id ELSE 'run:' || run_id END)";

// The question a run executes: the run Core named on its opening row when it
// repeats one, and the run itself otherwise.
const QUESTION:&str = "coalesce(max(CASE WHEN kind='request_started'
    THEN json_extract(payload_json,'$.repeats') END),run_id)";

// A question ended the way its best execution did: a repeat that failed does
// not take back the answer it was to replace.
//
// The place of a question comes from the whole conversation, so it stays what
// it was when a filter or a page hides its neighbours. Every run of one scope
// has the same organization and account: whoever sees one sees them all. The
// actor index bounds the lookup, and a run outside a session stands alone.
pub(crate) fn tree(pool:&DbPool,filter:&EventFilter<'_>,branch:Branch<'_>,limit:usize)
    ->Result<(Vec<EventGroup>,Option<EventCursor>)>{
    if filter.origins.is_some_and(|o|o.is_empty()) {return Ok((Vec::new(),None));}
    let (mut conditions,mut args)=predicates(filter);
    if let Branch::Conversation(seed)|Branch::Questions(seed)=branch {
        conditions.push(format!("{ROOT_KEY}=(SELECT {ROOT_KEY} FROM run_events WHERE run_id=? ORDER BY seq LIMIT 1)"));
        args.push(Value::Text(seed.to_owned()));
    }
    let questions=matches!(branch,Branch::Questions(_));
    let grouping=if questions{"question"}else{"thread"};
    // Every execution of a listed question, but only the anchor of a conversation.
    let listed=if questions{"page.group_key=runs.question"}else{"page.anchor_id=runs.run_id"};
    let order=if questions{"earliest ASC,anchor_id ASC"}else{"latest DESC,anchor_id DESC"};
    let predicate=if conditions.is_empty(){"1".into()}else{conditions.join(" AND ")};
    let after=if let Some(cursor)=filter.cursor{
        args.push(Value::Integer(cursor.at_ms));
        args.push(Value::Text(cursor.run_id.clone()));
        if questions{"(earliest,anchor_id)>(?,?)"}else{"(latest,anchor_id)<(?,?)"}
    }else{"1"};
    let limit=limit.clamp(1,100);
    args.push(Value::Integer((limit+1) as i64));
    let sql=format!(
        "WITH hits AS (
            SELECT run_id AS matched_id,{ROOT_KEY} AS scope,count(*) AS matches
            FROM run_events WHERE {predicate}
            GROUP BY matched_id,scope
        ), runs AS (
            SELECT scope AS thread,run_id,{QUESTION} AS question,min(at_ms) AS first_at,max(at_ms) AS last_at,
                 min(seq) AS first_seq,sum(kind IN ('step_start','tool_call')) AS step_count,
                 max(kind='request_finished') AS ended,
                 coalesce(max(CASE WHEN kind='request_finished' THEN
                     json_extract(payload_json,'$.status') IN ('failed','error') END),
                     max(kind='error' OR (kind='step_end' AND
                         json_extract(payload_json,'$.status') IN ('failed','error'))),0) AS failed,
                 max(CASE WHEN kind='request_finished' AND
                     json_extract(payload_json,'$.status')='cancelled' THEN 1 ELSE 0 END) AS cancelled,
                 matches
            FROM hits JOIN run_events ON matched_id=run_id AND scope={ROOT_KEY}
            GROUP BY scope,run_id
        ), asked AS (
            SELECT thread,question,min(first_at) AS first_at,max(last_at) AS last_at,
                 max(CASE WHEN turn=1 THEN run_id END) AS first_run,sum(step_count) AS step_count,min(ended) AS ended,
                 max(ended AND NOT failed AND NOT cancelled) AS answered,max(failed) AS failed,
                 max(cancelled) AS cancelled,sum(matches) AS matches
            FROM (SELECT *,row_number() OVER (PARTITION BY thread,question ORDER BY first_at,run_id) AS turn FROM runs)
            GROUP BY thread,question
        ), summaries AS (
            SELECT {grouping} AS group_key,thread,min(first_at) AS earliest,max(last_at) AS latest,max(first_run) AS anchor_id,
              count(*) AS questions,sum(step_count) AS steps,
              sum(failed AND NOT answered) AS failures,sum(ended) AS finished,sum(matches) AS hits_count,
              sum(cancelled AND NOT failed AND NOT answered) AS cancelled
            FROM asked GROUP BY group_key,thread
        ), page AS (
            SELECT * FROM summaries WHERE {after}
            ORDER BY {order} LIMIT ?
        ), anchors AS (
            SELECT page.*,runs.run_id AS listed_id,first_seq,first_at,last_at,step_count,
                   runs.failed AS run_failed,runs.cancelled AS run_cancelled,ended,matches
            FROM page JOIN runs ON page.thread=runs.thread AND {listed}
        ), sessions AS (
            SELECT thread,json_extract(thread,'$[3]') AS owner,substr(json_extract(thread,'$[5]'),9) AS name
            FROM page WHERE json_extract(thread,'$[5]') LIKE 'session:%'
        ), known AS (
            SELECT * FROM (SELECT {ROOT_KEY} AS place_scope,run_id AS place_id,{QUESTION} AS place_question,min(at_ms) AS started
                  FROM run_events
                  WHERE actor_id IN (SELECT owner FROM sessions) AND session_id IN (SELECT name FROM sessions)
                  GROUP BY place_scope,place_id)
            WHERE place_scope IN (SELECT thread FROM sessions)
        ), places AS (
            SELECT place_scope AS question_scope,place_question AS question_id,
                   row_number() OVER (PARTITION BY place_scope ORDER BY min(started),place_question) AS place,
                   count(*) OVER (PARTITION BY place_scope) AS total
            FROM known GROUP BY place_scope,place_question
        ), repeats AS (
            SELECT place_scope,place_id,place_question,CASE WHEN place_id=place_question THEN 0 ELSE
                   row_number() OVER (PARTITION BY place_scope,place_question,place_id=place_question ORDER BY started,place_id) END AS repeat
            FROM known
        )
        SELECT {STORED_COLUMNS},earliest,latest,questions,steps,failures,finished,hits_count,anchors.cancelled,
               coalesce(place,1),coalesce(total,1),
               first_at,last_at,step_count,run_failed,run_cancelled,ended,matches,coalesce(repeat,0),anchor_id
        FROM anchors JOIN run_events ON run_id=listed_id AND seq=first_seq
        LEFT JOIN repeats ON place_scope=thread AND place_id=listed_id
        LEFT JOIN places ON question_scope=thread AND question_id=place_question
        ORDER BY {order},first_at ASC,listed_id ASC"
    );
    let conn=pool.read().map_err(|e|anyhow!("events db read: {e}"))?;
    let mut statement=conn.prepare(&sql)?;
    let mut rows=statement.query(rusqlite::params_from_iter(args))?;
    let mut groups:Vec<EventGroup>=Vec::new();
    while let Some(row)=rows.next()? {
        let anchor=decode_stored_row(read_stored_row(row)?)?;
        // The first execution of a question comes first and is its anchor.
        if row.get::<_,String>(32)?==anchor.run_id {
            groups.push(EventGroup{
                anchor:anchor.clone(),first_ms:row.get(14)?,last_ms:row.get(15)?,
                questions:row.get(16)?,steps:row.get(17)?,failures:row.get(18)?,finished:row.get(19)?,hits:row.get(20)?,cancelled:row.get(21)?,
                position:if questions{row.get(22)?}else{0},total:row.get(23)?,executions:Vec::new(),
            });
        }
        if !questions {continue;}
        let question=groups.last_mut().ok_or_else(||anyhow!("an execution without its question"))?;
        question.executions.push(EventExecution{
            anchor,first_ms:row.get(24)?,last_ms:row.get(25)?,steps:row.get(26)?,
            failed:row.get(27)?,cancelled:row.get(28)?,finished:row.get(29)?,hits:row.get(30)?,repeat:row.get(31)?,
        });
    }
    for group in &mut groups {
        if let [only]=group.executions.as_slice() {
            if only.repeat==0 {group.executions.clear();}
        }
    }
    let next=if groups.len()>limit{
        groups.truncate(limit);
        groups.last().map(|g|EventCursor{at_ms:if questions{g.first_ms}else{g.last_ms},run_id:g.anchor.run_id.clone(),seq:g.anchor.seq})
    }else{None};
    Ok((groups,next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::DbPool;
    use crate::events::store::{append, EventPayload, RunEvent};
    use crate::events::test_support::events_db;
    use crate::flow_engine::dispatcher::FlowActor;

    fn request_started() -> EventPayload {
        EventPayload::RequestStarted {
            model: Some("qwen3".into()),
            flow_id: None,
            service_type: Some("llm".into()),
            modality: Some("text".into()),
            bus_source: None,
            repeats: None,
        }
    }

    /// Appends one event and returns nothing - every test below cares about
    /// what comes back out, not about the `seq` going in.
    fn seed(
        pool: &DbPool,
        run_id: &str,
        at_ms: i64,
        origin: FlowOrigin,
        actor: &FlowActor,
        payload: EventPayload,
    ) {
        append(
            pool,
            RunEvent::new(run_id, at_ms, origin, actor, payload),
        )
        .expect("append");
    }

    fn run_ids(page: &EventPage) -> Vec<(&str, i64)> {
        page.events
            .iter()
            .map(|e| (e.run_id.as_str(), e.at_ms))
            .collect()
    }

    // A terminal status counts once, even when the same error was also emitted by a step.
    #[test]
    fn tree_pages_complete_questions_without_merging_equal_session_names() {
        let (_dir,pool)=events_db();
        for (org,user,run,at) in [("a","u","first",1),("a","u","second",2),("a","v","unrelated",2),("b","u","foreign",2)]{
            for payload in [request_started(),EventPayload::StepStart{step:"llm".into(),parent_call_id:None},EventPayload::StepEnd{step:"llm".into(),status:"ok".into()}]{
                append(&pool,RunEvent::new(run,at,FlowOrigin::Chat,&FlowActor::user(user),payload)
                    .with_org(org).with_session("same")).unwrap();
            }
        }
        let filter=EventFilter{org_id:Some("a"),..Default::default()};
        let (page,cursor)=tree(&pool,&filter,Branch::Conversations,1).unwrap();
        let cursor=cursor.unwrap();
        let (next,end)=tree(&pool,&EventFilter{cursor:Some(&cursor),..filter},Branch::Conversations,1).unwrap();
        assert!(end.is_none());
        assert_eq!(page[0].questions+next[0].questions,3);
        let filter=EventFilter{org_id:Some("a"),restrict_to_actor_user_id:Some("u"),..Default::default()};
        let (mine,_)=tree(&pool,&filter,Branch::Conversations,2).unwrap();
        assert_eq!((mine.len(),mine[0].questions,mine[0].steps,mine[0].hits),(1,2,2,6));
        let (questions,_)=tree(&pool,&filter,Branch::Questions("first"),4).unwrap();
        assert_eq!(questions.iter().map(|g|g.anchor.run_id.as_str()).collect::<Vec<_>>(),["first","second"]);
        let select=EventFilter{search:Some(Search{text:"step_end",..Default::default()}),..filter};
        let (part,next)=tree(&pool,&select,Branch::Questions("first"),1).unwrap();
        assert_eq!((part[0].hits,part[0].steps,part[0].anchor.run_id.as_str()),(1,1,"first"));
        let (later,end)=tree(&pool,&EventFilter{cursor:next.as_ref(),..select},Branch::Questions("first"),1).unwrap();
        assert!(end.is_none());
        assert_eq!(later[0].anchor.run_id,"second");
        assert!(tree(&pool,&filter,Branch::Questions("foreign"),4).unwrap().0.is_empty());
        assert!(tree(&pool,&filter,Branch::Conversation("foreign"),4).unwrap().0.is_empty());
        // Neither paging nor a filter that hides the first question renumbers the second.
        let late=EventFilter{from_ms:Some(2),..filter};
        let (visible,_)=tree(&pool,&late,Branch::Questions("second"),4).unwrap();
        for question in [&later[0],&visible[0]] {
            assert_eq!((question.anchor.run_id.as_str(),question.position,question.total),("second",2,2));
        }
        let (conversation,_)=tree(&pool,&late,Branch::Conversation("second"),4).unwrap();
        assert_eq!((conversation.len(),conversation[0].questions,conversation[0].total),(1,1,2));
        for (run,status) in [("first","failed"),("second","cancelled")] {
            for event in [EventPayload::StepEnd{step:"llm".into(),status:"failed".into()},
                EventPayload::RequestFinished{status:status.into(),duration_ms:Some(1)}] {
                append(&pool,RunEvent::new(run,3,FlowOrigin::Chat,&FlowActor::user("u"),event)
                    .with_org("a").with_session("same")).unwrap();
            }
        }
        let (totals,_)=tree(&pool,&filter,Branch::Conversations,2).unwrap();
        assert_eq!((totals[0].failures,totals[0].cancelled,totals[0].finished),(1,1,2));
    }

    /// Generating an answer again used to look like one more question. Only what Core wrote on
    /// the opening row joins two runs, so another account cannot join a run of its own to them.
    #[test]
    fn a_question_asked_again_keeps_its_number_and_holds_its_executions() {
        let (_dir, pool) = events_db();
        for (user, run, at, repeats, status) in [
            ("u", "first", 1, None, "completed"),
            ("u", "second", 2, None, "completed"),
            ("v", "foreign", 4, Some("second"), "completed"),
            ("u", "again", 5, Some("second"), "failed"),
            ("u", "third", 7, None, "completed"),
        ] {
            let mut opening = request_started();
            if let EventPayload::RequestStarted { repeats: of, .. } = &mut opening {
                *of = repeats.map(str::to_owned);
            }
            let closing = EventPayload::RequestFinished {
                status: status.into(),
                duration_ms: Some(1),
            };
            for payload in [opening, closing] {
                let actor = FlowActor::user(user);
                let event = RunEvent::new(run, at, FlowOrigin::Chat, &actor, payload)
                    .with_org("a")
                    .with_session("same");
                append(&pool, event).unwrap();
            }
        }
        let mine = EventFilter {
            org_id: Some("a"),
            restrict_to_actor_user_id: Some("u"),
            ..Default::default()
        };
        let shown = |filter: EventFilter<'_>, limit| {
            let (questions, next) =
                tree(&pool, &filter, Branch::Questions("again"), limit).unwrap();
            let questions: Vec<_> = questions
                .into_iter()
                .map(|question| {
                    let executions: Vec<_> = question
                        .executions
                        .into_iter()
                        .map(|run| (run.anchor.run_id, run.repeat, run.failed))
                        .collect();
                    (
                        question.position,
                        question.total,
                        question.failures,
                        executions,
                    )
                })
                .collect();
            (questions, next)
        };

        let (conversations, _) = tree(&pool, &mine, Branch::Conversations, 4).unwrap();
        assert_eq!(conversations.len(), 1);
        let conversation = &conversations[0];
        // A repeat that failed does not take back the answer it was to replace.
        assert_eq!(
            (
                conversation.questions,
                conversation.total,
                conversation.finished,
                conversation.failures,
            ),
            (3, 3, 3, 0)
        );

        let second = ("second".to_string(), 0, false);
        let again = ("again".to_string(), 1, true);
        let (page, next) = shown(EventFilter { ..mine }, 2);
        assert_eq!(
            page,
            [(1, 3, 0, vec![]), (2, 3, 0, vec![second, again.clone()])]
        );
        let after = EventFilter {
            cursor: next.as_ref(),
            ..mine
        };
        assert_eq!(shown(after, 2).0, [(3, 3, 0, vec![])]);

        // The first execution is out of the range, and the repeat still says what it is.
        let late = EventFilter {
            from_ms: Some(5),
            ..mine
        };
        assert_eq!(
            shown(late, 4).0,
            [(2, 3, 1, vec![again]), (3, 3, 0, vec![])]
        );
    }

    #[test]
    fn rows_sharing_a_millisecond_are_paged_without_loss_or_repeat() {
        let (_dir, pool) = events_db();
        let anna = FlowActor::user("anna");
        for run in ["r-1", "r-2", "r-3", "r-4"] {
            seed(
                &pool,
                run,
                777,
                FlowOrigin::Chat,
                &anna,
                request_started(),
            );
        }

        let mut seen: Vec<String> = Vec::new();
        let mut cursor: Option<EventCursor> = None;
        // Bounded on purpose. Four rows at two per page need three requests;
        // a cursor that fails to advance would otherwise re-serve the same page
        // for ever, and a test that hangs reports nothing at all.
        for _ in 0..4 {
            let page = browse(
                &pool,
                &EventFilter {
                    cursor: cursor.as_ref(),
                    ..EventFilter::default()
                },
                2,
            )
            .unwrap();
            if page.events.is_empty() {
                break;
            }
            seen.extend(page.events.iter().map(|e| e.run_id.clone()));
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        seen.sort();
        assert_eq!(seen, vec!["r-1", "r-2", "r-3", "r-4"]);
    }

    /// The visibility narrowing is a WHERE clause. Proven at the query layer so
    /// the handler test above it is not the only thing standing between one
    /// principal and another's timeline.
    #[test]
    fn the_visibility_filter_excludes_another_principals_rows() {
        let (_dir, pool) = events_db();
        let anna = FlowActor::user("anna");
        let marek = FlowActor::user("marek");
        // An API key BOUND to anna: her run, made through a key.
        let anna_key = FlowActor::api_key("key-42", Some("anna".into()));
        // A service key with no binding: nobody's run.
        let service = FlowActor::api_key("key-svc", None);

        seed(
            &pool,
            "r-anna",
            100,
            FlowOrigin::Chat,
            &anna,
            request_started(),
        );
        seed(
            &pool,
            "r-marek",
            200,
            FlowOrigin::Chat,
            &marek,
            request_started(),
        );
        seed(
            &pool,
            "r-anna-key",
            300,
            FlowOrigin::Api,
            &anna_key,
            request_started(),
        );
        seed(
            &pool,
            "r-service",
            400,
            FlowOrigin::Api,
            &service,
            request_started(),
        );

        let page = browse(
            &pool,
            &EventFilter {
                restrict_to_actor_user_id: Some("anna"),
                ..EventFilter::default()
            },
            10,
        )
        .unwrap();
        assert_eq!(
            run_ids(&page),
            vec![("r-anna-key", 300), ("r-anna", 100)],
            "a key bound to anna is anna's run; marek's and the unbound key's are not"
        );
    }

    #[test]
    fn the_org_filter_never_reaches_rows_with_no_tenant() {
        let (_dir, pool) = events_db();
        let anna = FlowActor::user("anna");
        append(
            &pool,
            RunEvent::new("r-org", 100, FlowOrigin::Chat, &anna, request_started())
                .with_org("org-a"),
        )
        .unwrap();
        // A camera trigger: no organisation was minted for it.
        seed(
            &pool,
            "r-none",
            200,
            FlowOrigin::Camera,
            &FlowActor::system(),
            request_started(),
        );

        let page = browse(
            &pool,
            &EventFilter {
                org_id: Some("org-a"),
                ..EventFilter::default()
            },
            10,
        )
        .unwrap();
        assert_eq!(run_ids(&page), vec![("r-org", 100)]);
    }

    /// A `%` typed into the search box is a literal, not "match anything".
    /// Without the escape this query would return both rows.
    #[test]
    fn search_wildcards_are_escaped_to_literals() {
        let (_dir, pool) = events_db();
        let anna = FlowActor::user("anna");
        seed(
            &pool,
            "r-literal",
            100,
            FlowOrigin::Api,
            &anna,
            EventPayload::ToolCall {
                parent_call_id: None, name: "coverage 100%done".into(),
                arguments: Default::default(),
            },
        );
        seed(
            &pool,
            "r-decoy",
            200,
            FlowOrigin::Api,
            &anna,
            EventPayload::ToolCall {
                parent_call_id: None, name: "coverage 100 of the done items".into(),
                arguments: Default::default(),
            },
        );

        let page = browse(
            &pool,
            &EventFilter {
                search: Some(Search {
                    text: "100%done",
                    ..Search::default()
                }),
                ..EventFilter::default()
            },
            10,
        )
        .unwrap();
        assert_eq!(run_ids(&page), vec![("r-literal", 100)]);
    }

}
