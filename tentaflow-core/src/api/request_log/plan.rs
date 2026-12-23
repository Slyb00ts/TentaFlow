// =============================================================================
// File: api/request_log/plan.rs - a question about the requests, in SQL that
//       both the file and the PostgreSQL database understand
//
// Both read `$1`; in the file its number is the place where it stands first, so
// an argument is added exactly where the text names it.
// =============================================================================

use tentaflow_protocol::request_log::{RequestLogResult, RequestLogRoute};

use super::Row;

/// The columns of a request, in the order [`Row`] is read in.
pub const COLUMNS: &str =
    "time_ms, id, method, route, path, status, duration_ms, ip, user_id, key_name";

/// Answers that mean nobody let the request in: no key, no right, too many.
const REFUSED: &str = "status IN (401, 403, 429)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Int(i64),
    Text(String),
}

#[derive(Debug, Clone, Default)]
pub struct Sql {
    pub text: String,
    pub args: Vec<Arg>,
}

impl Sql {
    fn say(&mut self, text: &str) {
        self.text.push_str(text);
    }

    fn give(&mut self, arg: Arg) {
        self.args.push(arg);
        self.text.push_str(&format!("${}", self.args.len()));
    }

    fn text(&mut self, text: &str) {
        self.give(Arg::Text(text.to_string()));
    }

    fn one_of(&mut self, column: &str, values: &[String]) {
        if values.is_empty() {
            return;
        }
        self.say(&format!(" OR {column} IN ("));
        for (n, value) in values.iter().enumerate() {
            if n > 0 {
                self.say(", ");
            }
            self.text(value);
        }
        self.say(")");
    }
}

/// The place of a request in the log, newest first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub time_ms: i64,
    pub id: String,
}

impl Place {
    pub fn of(row: &Row) -> Self {
        Self {
            time_ms: row.time_ms,
            id: row.id.clone(),
        }
    }
}

/// What a reader looks for.
#[derive(Debug, Clone, Default)]
pub struct Search {
    pub text: String,
    /// The accounts and the keys whose name has the text in it, and the routes
    /// the page has a name for.
    pub people: Vec<String>,
    pub keys: Vec<String>,
    pub routes: Vec<RequestLogRoute>,
}

#[derive(Debug, Clone, Default)]
pub struct Question {
    pub search: Option<Search>,
    pub result: Option<RequestLogResult>,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
}

impl Question {
    /// The requests after `before`, newest first; `more` = columns to read
    /// besides [`COLUMNS`].
    pub fn page(&self, more: &str, before: Option<&Place>, limit: usize) -> Sql {
        let mut sql = Sql::default();
        sql.say(&format!("SELECT {COLUMNS}{more} FROM api_requests WHERE "));
        self.conditions(&mut sql);
        if let Some(before) = before {
            sql.say(" AND (time_ms, id) < (");
            sql.give(Arg::Int(before.time_ms));
            sql.say(", ");
            sql.text(&before.id);
            sql.say(")");
        }
        sql.say(" ORDER BY time_ms DESC, id DESC LIMIT ");
        sql.give(Arg::Int(limit as i64));
        sql
    }

    /// How many there are, counted up to `most`: a log of a busy server is too
    /// long to be walked through for every page.
    pub fn count(&self, most: u64) -> Sql {
        let mut sql = Sql::default();
        sql.say("SELECT count(*) FROM (SELECT 1 AS one FROM api_requests WHERE ");
        self.conditions(&mut sql);
        sql.say(" LIMIT ");
        sql.give(Arg::Int(most as i64));
        sql.say(") AS found");
        sql
    }

    fn conditions(&self, sql: &mut Sql) {
        sql.say("time_ms >= ");
        sql.give(Arg::Int(self.from_ms.unwrap_or(0)));
        if let Some(to_ms) = self.to_ms {
            sql.say(" AND time_ms <= ");
            sql.give(Arg::Int(to_ms));
        }
        match self.result {
            None => {}
            Some(RequestLogResult::Ok) => sql.say(" AND status < 400"),
            Some(RequestLogResult::Refused) => sql.say(&format!(" AND {REFUSED}")),
            Some(RequestLogResult::Failed) => {
                sql.say(&format!(" AND status >= 400 AND NOT {REFUSED}"))
            }
        }
        if let Some(search) = &self.search {
            search.conditions(sql);
        }
    }
}

impl Search {
    fn conditions(&self, sql: &mut Sql) {
        let mut like = String::from("%");
        for c in self.text.to_lowercase().chars() {
            if matches!(c, '%' | '_' | '\\') {
                like.push('\\');
            }
            like.push(c);
        }
        like.push('%');
        sql.say(" AND (lower(path) LIKE ");
        sql.text(&like);
        for column in ["ip", "key_name"] {
            sql.say(&format!(" ESCAPE '\\' OR lower({column}) LIKE "));
            sql.text(&like);
        }
        sql.say(" ESCAPE '\\'");
        sql.one_of("user_id", &self.people);
        sql.one_of("key_name", &self.keys);
        for route in &self.routes {
            sql.say(" OR (");
            // A start that ends with `/` stands for all routes under it.
            match route.start.ends_with('/') {
                true => {
                    let length = route.start.chars().count();
                    sql.say(&format!("substr(route, 1, {length}) = "));
                }
                false => sql.say("route = "),
            }
            sql.text(&route.start);
            if let Some(method) = &route.method {
                sql.say(" AND method = ");
                sql.text(method);
            }
            sql.say(")");
        }
        sql.say(")");
    }
}
