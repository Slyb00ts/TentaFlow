// =============================================================================
// File: dispatch/tables/queries.rs - queries of people: starting them, handing
//       over their answers and stopping them, the queries people keep, and the
//       journal for the administrators.
//
//       A long query outlives the request that started it, so the person is
//       asked about again while it runs: whether the account is active, still
//       in the organization and still let into the app. The rights to the
//       tables are weighed in `tables/queries.rs`.
// =============================================================================

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tentaflow_protocol::tables::{
    TablesAsk, TablesColumn, TablesEnded, TablesJournalEntry, TablesJournalFilters, TablesLimits,
    TablesLook, TablesPart, TablesPayload as P, TablesSaved, TablesUsed,
};
use tentaflow_tables::look::{Filter, Is, Look, Sort};
use tentaflow_tables::runs::Limits;
use tentaflow_tables::trino::Column;

use super::collections::{answering, described, not_there, Who};
use super::*;
use crate::auth::sessions;
use crate::db::repository::tables_collections::{self as records, SavedQuery};
use crate::services::org_structure::import::export::guard_formula;
use crate::services::rbac::resolve_org_context;
use crate::tables::journal::Question;
use crate::tables::queries::{self as runs, NotWritten, Pass, Passes, Person, TooMany};

/// The rows of an answer on a screen.
const SCREEN_ROWS: u64 = 1_000;
const SQL_BYTES: usize = 100 * 1024;
const NAME_LETTERS: usize = 200;
const SAVED: usize = 500;
const JOURNAL_PAGE: usize = 200;

/// Asks again what the app lets the person do. The context keeps who they are
/// and where they work; the rights are read anew each time.
fn passes(ctx: &HandlerContext) -> Passes {
    let ctx = ctx.clone();
    Arc::new(move || {
        let org = ctx.org_context.as_ref()?;
        let db = &ctx.state.db;
        let account = repository::get_user_account_by_id(db, &org.user_id).ok()??;
        if !account.is_active {
            return None;
        }
        resolve_org_context(db, &org.user_id, Some(&org.org_id)).ok()?;
        require(&ctx, "tables.use").ok()?;
        Some(match require(&ctx, "tables.admin") {
            Ok(_) => Pass::Administer,
            Err(_) => Pass::Use,
        })
    })
}

/// Ends when the person signs out. A query asked from the console of another
/// node has no sign-in here: it ends when that console asks no more.
fn signed_out(ctx: &HandlerContext) -> impl Future<Output = ()> + Send + 'static {
    let sign_in = ctx
        .origin
        .is_local()
        .then(|| sessions::of_connection(ctx.connection_id))
        .flatten();
    let db = ctx.state.db.clone();
    async move {
        match sign_in {
            Some(id) => {
                sessions::over(db, id).await;
            }
            None => std::future::pending().await,
        }
    }
}

fn refused_sql(why: &str) -> ProtocolError {
    ProtocolError::bad_request(format!("the query: {why}"))
        .because("tables_query_text", [("why", why)])
}

fn looks(look: &TablesLook, schema: String, most: Option<u64>) -> Result<Look, ProtocolError> {
    let bad = |field: &str| {
        ProtocolError::bad_request(format!("unknown {field}"))
            .because("invalid", [("field", field)])
    };
    let filters = look.filters.iter().map(|f| {
        let value = f.value.clone();
        let is = match f.is.as_str() {
            "has" => Is::Has(value),
            "equal" => Is::Equal(value),
            "from" => Is::From(value),
            "to" => Is::To(value),
            "empty" => Is::Empty,
            "filled" => Is::Filled,
            _ => return Err(bad("filter")),
        };
        Ok(Filter {
            column: f.column.clone(),
            is,
        })
    });
    let change = look.change_id.as_ref().map(|id| id.parse());
    Ok(Look {
        schema,
        table: look.table.clone(),
        change: change.transpose().map_err(|_| bad("change_id"))?,
        search: look.search.clone(),
        filters: filters.collect::<Result<_, _>>()?,
        sort: look.sort.as_ref().map(|s| Sort {
            column: s.column.clone(),
            down: s.down,
        }),
        most,
    })
}

/// The query of a request, in SQL.
async fn sql_of(who: &Who<'_>, ask: &TablesAsk, csv: bool) -> Result<String, ProtocolError> {
    let look = match ask {
        TablesAsk::Sql { sql } => {
            // Trino takes one query, without the sign that ends it.
            let sql = sql.trim().trim_end_matches([';', ' ', '\n', '\r', '\t']);
            if sql.is_empty() {
                return Err(refused_sql("empty"));
            }
            if sql.len() > SQL_BYTES {
                return Err(refused_sql("too_long"));
            }
            return Ok(sql.to_string());
        }
        TablesAsk::Rows { look } | TablesAsk::Count { look } => look,
    };
    let (there, told) = described(who, &look.collection_id, &look.table).await?;
    let most = (!csv).then_some(SCREEN_ROWS);
    let wanted = looks(look, there.schema, most)?;
    let sql = match ask {
        TablesAsk::Count { .. } => wanted.count(&told.columns),
        _ => wanted.rows(&told.columns),
    };
    sql.map_err(trouble)
}

pub(super) async fn start(
    ctx: &HandlerContext,
    ask: &TablesAsk,
    csv: bool,
) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let service = answering()?;
    let limits = app::limits(&ctx.state.db).map_err(refused)?;
    let sql = sql_of(&who, ask, csv).await?;
    let person = Person {
        user_id: who.user_id.to_string(),
        passes: passes(ctx),
        csv,
    };
    let limits = Limits {
        rows: if csv { limits.file_rows } else { SCREEN_ROWS },
        time: Duration::from_secs(u64::from(limits.minutes) * 60),
    };
    let journal = app::journal().ok_or_else(|| trouble(Trouble::new("journal", "not open")))?;
    let started = runs::start(
        service.trino.clone(),
        ctx.state.db.clone(),
        journal,
        person,
        sql.clone(),
        limits,
        signed_out(ctx),
    );
    let run_id = started.map_err(|e| {
        if e.is::<TooMany>() {
            trouble(Trouble::new("too_many_queries", ""))
        } else if e.is::<NotWritten>() {
            trouble(Trouble::new("journal", format!("{e:#}")))
        } else {
            refused(e)
        }
    })?;
    Ok(P::QueryResponse { run_id, sql })
}

pub(super) async fn part(ctx: &HandlerContext, run_id: &str) -> Result<P, ProtocolError> {
    // No right is asked about here: the running query answers for them, and
    // whoever lost one is told so by its end.
    let user_id = person(ctx)?;
    let (part, csv) = runs::part(run_id, user_id).await.ok_or_else(not_there)?;
    let mut answer = TablesPart {
        ended: part.ended.map(|e| TablesEnded {
            code: e.code.into(),
            said: e.said,
        }),
        ..Default::default()
    };
    if csv {
        answer.csv = file_text(&part.columns, &part.rows).map_err(refused)?;
    } else {
        let row = |row: Vec<Value>| row.into_iter().map(shown).collect();
        answer.rows = part.rows.into_iter().map(row).collect();
    }
    answer.columns = part
        .columns
        .map(|all| all.into_iter().map(column).collect());
    Ok(P::QueryPartResponse { part: answer })
}

fn person(ctx: &HandlerContext) -> Result<&str, ProtocolError> {
    let org = ctx.org_context.as_ref();
    org.map(|o| o.user_id.as_str())
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required"))
}

pub(super) fn stop(ctx: &HandlerContext, run_id: &str) -> Result<P, ProtocolError> {
    match runs::stop(run_id, person(ctx)?) {
        true => Ok(P::DoneResponse {}),
        false => Err(not_there()),
    }
}

fn column(c: Column) -> TablesColumn {
    let nested = ["array", "map", "row", "varbinary"];
    TablesColumn {
        plain: !nested.iter().any(|n| c.kind.starts_with(n)),
        file: tentaflow_tables::catalog::holds_files(&c.kind),
        name: c.name,
        kind: c.kind,
        description: None,
    }
}

fn shown(value: Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text),
        other => Some(other.to_string()),
    }
}

/// Rows as a Polish Excel opens them without asking. Text never starts a
/// formula there; a number below zero stays a number.
fn file_text(columns: &Option<Vec<Column>>, rows: &[Vec<Value>]) -> anyhow::Result<String> {
    let mut start = Vec::new();
    if columns.is_some() {
        start.extend_from_slice("\u{feff}".as_bytes());
    }
    let mut csv = csv::WriterBuilder::new()
        .delimiter(b';')
        .flexible(true)
        .from_writer(start);
    if let Some(columns) = columns {
        csv.write_record(columns.iter().map(|c| guard_formula(&c.name)))?;
    }
    for row in rows {
        csv.write_record(row.iter().map(|value| match value {
            Value::Null => String::new(),
            Value::Bool(_) | Value::Number(_) => value.to_string(),
            Value::String(text) if text.parse::<f64>().is_ok() => text.clone(),
            Value::String(text) => guard_formula(text),
            nested => guard_formula(&nested.to_string()),
        }))?;
    }
    let bytes = csv.into_inner().map_err(|e| anyhow::anyhow!("csv: {e}"))?;
    Ok(String::from_utf8(bytes)?)
}

// ---- the queries a person keeps -----------------------------------------------

pub(super) fn saved(ctx: &HandlerContext) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let kept = records::saved_queries(&ctx.state.db, who.user_id).map_err(refused)?;
    let queries = kept.into_iter().map(|q| TablesSaved {
        query_id: q.id,
        name: q.name,
        sql: q.sql,
        changed_ms: q.changed_ms,
    });
    Ok(P::SavedListResponse {
        queries: queries.collect(),
    })
}

pub(super) fn save(ctx: &HandlerContext, query: &TablesSaved) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let db = &ctx.state.db;
    let name = query.name.trim();
    if name.is_empty() || name.chars().count() > NAME_LETTERS {
        return Err(ProtocolError::bad_request("a name is empty or too long")
            .because("invalid", [("field", "name")]));
    }
    if query.sql.trim().is_empty() || query.sql.len() > SQL_BYTES {
        return Err(refused_sql("empty"));
    }
    let new = query.query_id.is_empty();
    if new
        && records::saved_queries(db, who.user_id)
            .map_err(refused)?
            .len()
            >= SAVED
    {
        return Err(trouble(Trouble::new("too_many_saved", "")));
    }
    let kept = SavedQuery {
        id: match new {
            true => uuid::Uuid::new_v4().to_string(),
            false => query.query_id.clone(),
        },
        name: name.to_string(),
        sql: query.sql.clone(),
        changed_ms: chrono::Utc::now().timestamp_millis(),
    };
    match records::save_query(db, who.user_id, &kept).map_err(refused)? {
        true => Ok(P::SavedPutResponse { query_id: kept.id }),
        false => Err(not_there()),
    }
}

pub(super) fn forget(ctx: &HandlerContext, id: &str) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    match records::remove_query(&ctx.state.db, who.user_id, id).map_err(refused)? {
        true => Ok(P::DoneResponse {}),
        false => Err(not_there()),
    }
}

// ---- the journal and the limits -----------------------------------------------

fn place_in(mark: &str) -> Result<(i64, String), ProtocolError> {
    let read = || {
        let (time, id) = mark.split_once(':')?;
        Some((time.parse().ok()?, id.to_string()))
    };
    read().ok_or_else(|| ProtocolError::bad_request("that is no place in the journal"))
}

pub(super) fn journal(
    ctx: &HandlerContext,
    filters: &TablesJournalFilters,
    after: Option<&str>,
    limit: u32,
) -> Result<P, ProtocolError> {
    require(ctx, "tables.admin")?;
    let journal = app::journal().ok_or_else(|| trouble(Trouble::new("off", "")))?;
    let accounts = repository::list_user_accounts(&ctx.state.db).map_err(refused)?;
    let wanted = filters.person.trim().to_lowercase();
    let people = (!wanted.is_empty()).then(|| {
        let named = accounts
            .iter()
            .filter(|a| a.username.to_lowercase().contains(&wanted));
        named.map(|a| a.id.clone()).collect()
    });
    let limit = (limit as usize).clamp(1, JOURNAL_PAGE);
    let question = Question {
        people,
        table: filters.table.clone(),
        outcomes: filters.outcomes.clone(),
        from_ms: filters.from_ms,
        to_ms: filters.to_ms,
        before: after.map(place_in).transpose()?,
        // One more than the page: whether something is left.
        limit: limit + 1,
    };
    let mut found = journal.page(&question).map_err(refused)?;
    let more = found.len() > limit;
    found.truncate(limit);
    let last = found.last().filter(|_| more);
    let next = last.map(|e| format!("{}:{}", e.time_ms, e.id));
    let entries = found.into_iter().map(|e| {
        let account = accounts.iter().find(|a| a.id == e.user_id);
        TablesJournalEntry {
            run_id: e.id,
            time_ms: e.time_ms,
            person: account.map(|a| a.username.clone()),
            user_id: e.user_id,
            tables: e
                .tables
                .into_iter()
                .map(|t| TablesUsed {
                    schema: t.schema,
                    table: t.table,
                    changed: t.changed,
                    refused: t.refused,
                })
                .collect(),
            rows: e.rows,
            duration_ms: e.duration_ms,
            outcome: e.outcome,
            query: e.query,
            trace: e.trace,
            source: e.source,
        }
    });
    Ok(P::JournalResponse {
        entries: entries.collect(),
        next,
    })
}

pub(super) fn limits(ctx: &HandlerContext) -> Result<P, ProtocolError> {
    require(ctx, "tables.admin")?;
    Ok(P::LimitsResponse {
        limits: app::limits(&ctx.state.db).map_err(refused)?,
    })
}

pub(super) async fn set_limits(
    ctx: &HandlerContext,
    limits: &TablesLimits,
) -> Result<P, ProtocolError> {
    let instance = require(ctx, "tables.admin")?;
    let place = place(ctx, &instance)?;
    place.set_limits(limits).await.map_err(refused)?;
    Ok(P::DoneResponse {})
}

#[cfg(test)]
#[path = "queries_tests.rs"]
mod stops;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_in_a_file_never_starts_a_formula_and_numbers_stay_numbers() {
        let column = |name: &str| Column {
            name: name.into(),
            kind: "varchar".into(),
        };
        let columns = Some(vec![column("pacjent"), column("=wynik")]);
        let rows = [
            vec![json!("=HYPERLINK(\"http://zły\")"), json!(-5.5)],
            vec![json!("Jan; \"Kowal\""), json!("-12.30")],
            vec![Value::Null, json!([1, 2])],
        ];
        assert_eq!(
            file_text(&columns, &rows).unwrap(),
            "\u{feff}pacjent;'=wynik\n\
             \"'=HYPERLINK(\"\"http://zły\"\")\";-5.5\n\
             \"Jan; \"\"Kowal\"\"\";-12.30\n;[1,2]\n"
        );
        assert_eq!(file_text(&None, &rows[1..2]).unwrap().lines().count(), 1);
    }
}
