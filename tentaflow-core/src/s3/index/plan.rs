// =============================================================================
// File: s3/index/plan.rs - the SQL that finds files in the index.
//
//       The same tables and nearly the same statements serve the node's file
//       (SQLite) and a PostgreSQL database. A search takes one of two ways:
//
//       * a condition few files meet is asked first, by an index of its own
//         (`Pick`), and the rest is checked on those files;
//       * when every condition is met by many, the files are walked through
//         from the newest, a stretch at a time, until there are enough of
//         them or the time is up. The answer then says how far it came.
//
//       Which way it is, is found by counting, and never further than `FEW`.
// =============================================================================

use tentaflow_s3::search::{folded, Asked, Criteria, Place};

/// A condition met by no more files than this is asked first.
pub const FEW: i64 = 5_000;
/// Trigrams of a name that are looked up; the whole name is checked after.
const TRIGRAMS: usize = 24;
/// Longest part of a value and of a field's name the index keeps, in
/// characters: PostgreSQL has a limit for what an index holds.
const VALUE: usize = 256;
const NAME: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Sqlite,
    /// `trigrams`: the server has `pg_trgm`, and the names their index.
    Postgres {
        trigrams: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Int(i64),
    Text(String),
}

/// A statement and what its placeholders stand for.
#[derive(Debug, Clone)]
pub struct Sql {
    dialect: Dialect,
    pub text: String,
    pub args: Vec<Arg>,
}

impl Sql {
    fn new(dialect: Dialect) -> Self {
        Self {
            dialect,
            text: String::new(),
            args: Vec::new(),
        }
    }

    fn push(&mut self, text: &str) -> &mut Self {
        self.text.push_str(text);
        self
    }

    fn arg(&mut self, arg: Arg) -> &mut Self {
        self.args.push(arg);
        let sign = match self.dialect {
            Dialect::Sqlite => '?',
            Dialect::Postgres { .. } => '$',
        };
        self.text.push(sign);
        self.text.push_str(&self.args.len().to_string());
        self
    }

    fn int(&mut self, n: i64) -> &mut Self {
        self.arg(Arg::Int(n))
    }

    fn text(&mut self, t: impl Into<String>) -> &mut Self {
        self.arg(Arg::Text(t.into()))
    }
}

/// Names of the fields and the tags of a file, told apart.
pub fn field(name: &str) -> String {
    format!("m:{}", cut(name, NAME))
}

pub fn tag(name: &str) -> String {
    format!("t:{}", cut(name, NAME))
}

/// The form a value is kept and compared in.
pub fn value(text: &str) -> String {
    cut(text, VALUE)
}

fn cut(text: &str, chars: usize) -> String {
    folded(text).chars().take(chars).collect()
}

/// A field or a tag with a value, or with its beginning.
#[derive(Debug, Clone)]
struct Said {
    name: String,
    value: String,
    begins: bool,
}

fn said(c: &Criteria) -> Vec<Said> {
    let one = |name: String, text: &str| match text.strip_suffix('*') {
        Some(begin) if !begin.is_empty() => Said {
            name,
            value: value(begin),
            begins: true,
        },
        _ => Said {
            name,
            value: value(text),
            begins: false,
        },
    };
    let meta = c.meta.iter().map(|(n, v)| one(field(n), v));
    meta.chain(c.tags.iter().map(|(n, v)| one(tag(n), v)))
        .collect()
}

/// Finds a part of a text wherever it stands.
fn like(part: &str) -> String {
    let mut out = String::from("%");
    for c in part.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// Every three characters in a row, for the index of names; `None` when the
/// text is too short to have any.
fn trigrams(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut all: Vec<String> = chars.windows(3).map(|w| w.iter().collect()).collect();
    all.sort();
    all.dedup();
    all.truncate(TRIGRAMS);
    let quoted: Vec<String> = all
        .iter()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    (!quoted.is_empty()).then(|| quoted.join(" "))
}

/// A condition few files may meet, with an index of its own.
#[derive(Debug, Clone)]
pub enum Pick {
    Sum(String),
    Name(String),
    Said(usize),
    Size,
    Kind(String),
    Date,
    Buckets,
}

/// One search, ready to be written in SQL.
pub struct Plan<'a> {
    dialect: Dialect,
    criteria: &'a Criteria,
    name: Option<String>,
    said: Vec<Said>,
    /// Numbers of the buckets, as SQL writes a list.
    buckets: String,
    after: Option<Place>,
}

impl<'a> Plan<'a> {
    pub fn new(dialect: Dialect, asked: &Asked<'a>, after: Option<Place>) -> Self {
        let buckets: Vec<String> = asked
            .buckets
            .iter()
            .map(|id| tentaflow_s3::search::bucket_number(id).to_string())
            .collect();
        Self {
            dialect,
            criteria: asked.criteria,
            name: asked.criteria.name.as_deref().map(folded),
            said: said(asked.criteria),
            buckets: buckets.join(", "),
            after,
        }
    }

    /// What may be asked first, the likeliest to be rare before the others.
    pub fn picks(&self) -> Vec<Pick> {
        let c = self.criteria;
        let mut out = Vec::new();
        out.extend(c.sha256.clone().map(Pick::Sum));
        if let Some(name) = &self.name {
            let indexed = match self.dialect {
                Dialect::Sqlite => trigrams(name),
                Dialect::Postgres { trigrams: true } if name.chars().count() >= 3 => {
                    Some(like(name))
                }
                Dialect::Postgres { .. } => None,
            };
            out.extend(indexed.map(Pick::Name));
        }
        out.extend((0..self.said.len()).map(Pick::Said));
        if c.min_size.is_some() || c.max_size.is_some() {
            out.push(Pick::Size);
        }
        out.extend(c.kind.clone().map(Pick::Kind));
        if c.from_ms.is_some() || c.to_ms.is_some() {
            out.push(Pick::Date);
        }
        out.push(Pick::Buckets);
        out
    }

    /// Joins to each row before it the file `on` leads to, looked up by its
    /// index; `keep`: a row without a file stays. PostgreSQL takes `OFFSET 0`
    /// as an order to do just that, as SQLite does `CROSS JOIN`: on tables
    /// just filled it has no statistics yet, and would compare every row with
    /// every file.
    fn each(&self, on: &str, keep: bool) -> String {
        match self.dialect {
            Dialect::Sqlite => {
                let kind = if keep { "LEFT" } else { "CROSS" };
                format!(" {kind} JOIN s3_files f ON {on}")
            }
            Dialect::Postgres { .. } => {
                let kind = if keep { "LEFT" } else { "INNER" };
                format!(
                    " {kind} JOIN LATERAL (SELECT * FROM s3_files f WHERE {on} OFFSET 0) f \
                     ON 1 = 1"
                )
            }
        }
    }

    /// `AND` with the bounds of the date on the table `t`.
    fn dates(&self, sql: &mut Sql, t: &str) {
        for (bound, op) in [(self.criteria.from_ms, ">="), (self.criteria.to_ms, "<")] {
            if let Some(ms) = bound {
                sql.push(&format!(" AND {t}.modified_ms {op} ")).int(ms);
            }
        }
    }

    fn sizes(&self, sql: &mut Sql, t: &str) {
        for (bound, op) in [
            (self.criteria.min_size, ">="),
            (self.criteria.max_size, "<="),
        ] {
            if let Some(n) = bound {
                let n = i64::try_from(n).unwrap_or(i64::MAX);
                sql.push(&format!(" AND {t}.size {op} ")).int(n);
            }
        }
    }

    /// `AND` with the value of a field on the table `s`, by its index.
    fn says(&self, sql: &mut Sql, said: &Said) {
        sql.push(" AND s.name = ").text(said.name.clone());
        if said.begins {
            sql.push(" AND s.value >= ").text(said.value.clone());
            let end = format!("{}{}", said.value, char::MAX);
            sql.push(" AND s.value < ").text(end);
        } else {
            sql.push(" AND s.value = ").text(said.value.clone());
        }
    }

    /// The ids of the files that meet one condition.
    fn picked(&self, sql: &mut Sql, pick: &Pick) {
        match pick {
            Pick::Sum(sum) => {
                sql.push("SELECT f.id FROM s3_files f WHERE f.sha256 = ")
                    .text(sum.clone());
            }
            Pick::Name(part) if self.dialect == Dialect::Sqlite => {
                sql.push("SELECT rowid AS id FROM s3_file_names WHERE s3_file_names MATCH ")
                    .text(part.clone());
            }
            Pick::Name(part) => {
                sql.push("SELECT f.id FROM s3_files f WHERE f.name LIKE ")
                    .text(part.clone());
            }
            Pick::Said(i) => {
                sql.push("SELECT f.id FROM s3_file_said s")
                    .push(&self.each("f.bucket = s.bucket AND f.seq = s.seq", false))
                    .push(" WHERE 1 = 1");
                self.says(sql, &self.said[*i]);
                self.dates(sql, "s");
            }
            Pick::Size => {
                sql.push("SELECT f.id FROM s3_files f WHERE 1 = 1");
                self.sizes(sql, "f");
            }
            Pick::Kind(kind) => {
                sql.push("SELECT f.id FROM s3_files f WHERE f.kind = ")
                    .text(kind.clone());
                self.dates(sql, "f");
            }
            Pick::Date => {
                sql.push("SELECT f.id FROM s3_files f WHERE 1 = 1");
                self.dates(sql, "f");
            }
            Pick::Buckets => {
                sql.push("SELECT f.id FROM s3_files f WHERE f.bucket IN (")
                    .push(&self.buckets)
                    .push(")");
            }
        }
    }

    /// `AND` with every condition on the file `f`.
    fn filters(&self, sql: &mut Sql) {
        let c = self.criteria;
        sql.push(" AND f.bucket IN (").push(&self.buckets).push(")");
        if !c.versions {
            sql.push(" AND f.latest = 1");
        }
        self.dates(sql, "f");
        self.sizes(sql, "f");
        if let Some(kind) = &c.kind {
            sql.push(" AND f.kind = ").text(kind.clone());
        }
        if let Some(sum) = &c.sha256 {
            sql.push(" AND f.sha256 = ").text(sum.clone());
        }
        if let Some(name) = &self.name {
            sql.push(" AND f.name LIKE ")
                .text(like(name))
                .push(" ESCAPE '\\'");
        }
        for said in &self.said {
            // By the file: its few fields are read, not every file of a value.
            sql.push(
                " AND EXISTS (SELECT 1 FROM s3_file_said s \
                 WHERE s.bucket = f.bucket AND s.seq = f.seq",
            );
            self.says(sql, said);
            sql.push(match self.dialect {
                Dialect::Sqlite => ")",
                Dialect::Postgres { .. } => " OFFSET 0)",
            });
        }
    }

    fn after(&self, sql: &mut Sql, t: &str, after: Option<Place>) {
        if let Some(p) = after {
            sql.push(&format!(" AND ({t}.modified_ms, {t}.bucket, {t}.seq) < ("))
                .int(p.modified_ms)
                .push(", ")
                .int(p.bucket)
                .push(", ")
                .int(p.seq)
                .push(")");
        }
    }

    /// How many files meet the condition, up to one more than `few`.
    pub fn count(&self, pick: &Pick, few: i64) -> Sql {
        let mut sql = Sql::new(self.dialect);
        sql.push("SELECT count(*) FROM (");
        self.picked(&mut sql, pick);
        sql.push(" LIMIT ").int(few + 1).push(") p");
        sql
    }

    /// The files among those that meet `pick`: place, then name.
    pub fn among(&self, pick: &Pick, limit: usize) -> Sql {
        let mut sql = Sql::new(self.dialect);
        sql.push("WITH p AS MATERIALIZED (");
        self.picked(&mut sql, pick);
        sql.push(") SELECT f.modified_ms, f.bucket, f.seq, f.key FROM p")
            .push(&self.each("f.id = p.id", false))
            .push(" WHERE 1 = 1");
        self.filters(&mut sql);
        self.after(&mut sql, "f", self.after);
        sql.push(" ORDER BY f.modified_ms DESC, f.bucket DESC, f.seq DESC LIMIT ")
            .int(limit as i64);
        sql
    }

    /// The next `stretch` files after `after`, from the newest: place, then
    /// the name, NULL when the file is not one of those looked for. Along
    /// the files with the first whole value or with the kind, if the search
    /// has one.
    pub fn walk(&self, after: Option<Place>, stretch: usize) -> Sql {
        let mut sql = Sql::new(self.dialect);
        let said = self.said.iter().find(|s| !s.begins);
        let t = if let Some(said) = said {
            sql.push(
                "WITH w AS MATERIALIZED (SELECT s.modified_ms, s.bucket, s.seq \
                 FROM s3_file_said s WHERE 1 = 1",
            );
            self.says(&mut sql, said);
            "s"
        } else {
            sql.push("SELECT f.modified_ms, f.bucket, f.seq, CASE WHEN 1 = 1");
            self.filters(&mut sql);
            sql.push(" THEN f.key END FROM s3_files f WHERE 1 = 1");
            if let Some(kind) = &self.criteria.kind {
                sql.push(" AND f.kind = ").text(kind.clone());
            }
            "f"
        };
        self.dates(&mut sql, t);
        self.after(&mut sql, t, after);
        sql.push(&format!(
            " ORDER BY {t}.modified_ms DESC, {t}.bucket DESC, {t}.seq DESC LIMIT "
        ))
        .int(stretch as i64);
        if said.is_some() {
            sql.push(") SELECT w.modified_ms, w.bucket, w.seq, f.key FROM w")
                .push(&self.each("f.bucket = w.bucket AND f.seq = w.seq", true));
            self.filters(&mut sql);
            sql.push(" ORDER BY w.modified_ms DESC, w.bucket DESC, w.seq DESC");
        }
        sql
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_looked_up_by_its_trigrams_and_checked_as_a_whole() {
        assert_eq!(trigrams("ab"), None);
        assert_eq!(trigrams("abcab").unwrap(), "\"abc\" \"bca\" \"cab\"");
        assert_eq!(trigrams("a\"b").unwrap(), "\"a\"\"b\"");
        assert_eq!(like("50%_a\\"), "%50\\%\\_a\\\\%");
    }

    /// The numbers of the placeholders are those of the arguments, in both
    /// languages.
    #[test]
    fn placeholders_follow_the_arguments() {
        let criteria = Criteria {
            name: Some("P-7".into()),
            kind: Some("bam".into()),
            from_ms: Some(1),
            meta: vec![("operator".into(), "OP*".into())],
            ..Default::default()
        };
        let asked = Asked {
            criteria: &criteria,
            buckets: vec!["b1".into()],
        };
        for (dialect, sign) in [
            (Dialect::Sqlite, '?'),
            (Dialect::Postgres { trigrams: true }, '$'),
        ] {
            let plan = Plan::new(dialect, &asked, None);
            let picks = plan.picks();
            assert_eq!(picks.len(), 5, "{picks:?}");
            for sql in picks
                .iter()
                .flat_map(|p| [plan.count(p, FEW), plan.among(p, 5)])
                .chain([plan.walk(None, 5)])
            {
                for n in 1..=sql.args.len() {
                    assert!(sql.text.contains(&format!("{sign}{n}")), "{sql:?}");
                }
                assert!(!sql.text.contains(&format!("{sign}{}", sql.args.len() + 1)));
            }
        }
    }
}
