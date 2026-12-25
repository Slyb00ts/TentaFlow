// =============================================================================
// File: look.rs - looking through a table without SQL: what the person chose,
//       written as the query they could have written.
//
//       The console shows the query too ("Zapytaj o te dane"), so it is made
//       in one place, here. Everything a person typed goes in as text in
//       quotes, and a column is one the table has.
// =============================================================================

use crate::catalog::{Column, Kind};
use crate::trouble::Trouble;

/// What a filter asks of a column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Is {
    /// It has this text in it, in capital letters or not.
    Has(String),
    Equal(String),
    /// This or more; a day begins it.
    From(String),
    /// This or less; a day ends it.
    To(String),
    Empty,
    Filled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub column: String,
    pub is: Is,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look {
    pub schema: String,
    pub table: String,
    /// The number of an earlier state of the table.
    pub change: Option<i64>,
    /// Text to find in any column.
    pub search: String,
    /// All of them have to hold.
    pub filters: Vec<Filter>,
    pub sort: Option<Sort>,
    pub most: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sort {
    pub column: String,
    pub down: bool,
}

/// A name in quotes, when it needs them.
pub(crate) fn name(name: &str) -> String {
    let mut letters = name.chars();
    let plain = letters.next().is_some_and(|c| c.is_ascii_lowercase())
        && letters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain && !RESERVED.contains(&name) {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

/// The words Trino does not take for a name without quotes.
const RESERVED: [&str; 76] = [
    "alter",
    "and",
    "as",
    "auto",
    "between",
    "by",
    "case",
    "cast",
    "constraint",
    "create",
    "cross",
    "cube",
    "current_catalog",
    "current_date",
    "current_path",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "deallocate",
    "delete",
    "describe",
    "distinct",
    "drop",
    "else",
    "end",
    "escape",
    "except",
    "exists",
    "extract",
    "false",
    "for",
    "from",
    "full",
    "group",
    "grouping",
    "having",
    "in",
    "inner",
    "insert",
    "intersect",
    "into",
    "is",
    "join",
    "json_array",
    "json_exists",
    "json_object",
    "json_query",
    "json_table",
    "json_value",
    "left",
    "like",
    "listagg",
    "localtime",
    "localtimestamp",
    "natural",
    "normalize",
    "not",
    "null",
    "on",
    "or",
    "order",
    "outer",
    "prepare",
    "recursive",
    "right",
    "rollup",
    "select",
    "skip",
    "table",
    "then",
    "trim",
    "true",
    "uescape",
    "with",
];

pub(crate) fn text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// `value` as a pattern that is found anywhere in a text.
fn inside(value: &str) -> String {
    let mut pattern = String::from("%");
    for c in value.to_lowercase().chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    text(&pattern)
}

fn has(column: &Column, value: &str) -> Option<String> {
    let at = name(&column.name);
    let shown = match &column.kind {
        Kind::Text => at,
        Kind::Plain(_) => format!("CAST({at} AS varchar)"),
        Kind::Bytes | Kind::Nested(_) | Kind::File => return None,
    };
    let pattern = inside(value);
    let escape = if pattern.contains('\\') {
        " ESCAPE '\\'"
    } else {
        ""
    };
    Some(format!("lower({shown}) LIKE {pattern}{escape}"))
}

/// A whole day, without an hour.
fn is_day(value: &str) -> bool {
    let shape = |(n, c): (usize, u8)| match n {
        4 | 7 => c == b'-',
        _ => c.is_ascii_digit(),
    };
    value.len() == 10 && value.bytes().enumerate().all(shape)
}

impl Filter {
    fn holds(&self, column: &Column) -> Option<String> {
        let at = name(&column.name);
        let value = |value: &str| match &column.kind {
            Kind::Text => Some(text(value)),
            Kind::Plain(kind) => Some(format!("CAST({} AS {kind})", text(value))),
            Kind::Bytes | Kind::Nested(_) | Kind::File => None,
        };
        let moment = matches!(&column.kind, Kind::Plain(k) if k.starts_with("timestamp"));
        Some(match &self.is {
            Is::Empty => format!("{at} IS NULL"),
            Is::Filled => format!("{at} IS NOT NULL"),
            Is::Has(part) => has(column, part)?,
            // Everything of that day, not its first moment alone.
            Is::Equal(v) if moment && is_day(v) => {
                format!("CAST({at} AS date) = CAST({} AS date)", text(v))
            }
            Is::To(v) if moment && is_day(v) => {
                format!("CAST({at} AS date) <= CAST({} AS date)", text(v))
            }
            Is::Equal(v) => format!("{at} = {}", value(v)?),
            Is::From(v) => format!("{at} >= {}", value(v)?),
            Is::To(v) => format!("{at} <= {}", value(v)?),
        })
    }
}

impl Look {
    fn conditions(&self, columns: &[Column]) -> Result<Vec<String>, Trouble> {
        let mut all = Vec::new();
        let search = self.search.trim();
        if !search.is_empty() {
            let any: Vec<String> = columns.iter().filter_map(|c| has(c, search)).collect();
            all.push(match any.len() {
                0 => "false".to_string(),
                1 => any.concat(),
                _ => format!("({})", any.join("\n    OR ")),
            });
        }
        for filter in &self.filters {
            let column = known(columns, &filter.column)?;
            let holds = filter.holds(column);
            all.push(holds.ok_or_else(|| Trouble::new("no_filter", &filter.column))?);
        }
        Ok(all)
    }

    fn from(&self, columns: &[Column]) -> Result<String, Trouble> {
        let mut sql = format!("FROM {}.{}", name(&self.schema), name(&self.table));
        if let Some(change) = self.change {
            sql.push_str(&format!(" FOR VERSION AS OF {change}"));
        }
        let conditions = self.conditions(columns)?;
        if !conditions.is_empty() {
            sql.push_str(&format!("\nWHERE {}", conditions.join("\n  AND ")));
        }
        Ok(sql)
    }

    /// The query for the rows.
    pub fn rows(&self, columns: &[Column]) -> Result<String, Trouble> {
        let mut sql = format!("SELECT *\n{}", self.from(columns)?);
        if let Some(sort) = &self.sort {
            let column = known(columns, &sort.column)?;
            if matches!(column.kind, Kind::Nested("map")) {
                return Err(Trouble::new("no_sort", &sort.column));
            }
            let order = if sort.down { " DESC" } else { "" };
            sql.push_str(&format!("\nORDER BY {}{order}", name(&column.name)));
        }
        if let Some(most) = self.most {
            sql.push_str(&format!("\nLIMIT {most}"));
        }
        Ok(sql)
    }

    /// The query for how many there are.
    pub fn count(&self, columns: &[Column]) -> Result<String, Trouble> {
        Ok(format!("SELECT count(*)\n{}", self.from(columns)?))
    }
}

fn known<'a>(columns: &'a [Column], name: &str) -> Result<&'a Column, Trouble> {
    let mut all = columns.iter();
    all.find(|c| c.name == name)
        .ok_or_else(|| Trouble::new("no_column", name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Vec<Column> {
        let column = |name: &str, kind| Column {
            name: name.into(),
            kind,
            comment: None,
            required: false,
        };
        let plain = |kind: &str| Kind::Plain(kind.into());
        vec![
            column("pacjent", Kind::Text),
            column("Data badania", plain("date")),
            column("wpis", plain("timestamp(6)")),
            column("order", plain("bigint")),
            column("obraz", Kind::Bytes),
            column("fale", Kind::Nested("array")),
        ]
    }

    fn look(search: &str, filters: &[(&str, Is)]) -> Look {
        let filter = |(column, is): &(&str, Is)| Filter {
            column: column.to_string(),
            is: is.clone(),
        };
        Look {
            schema: "onkologia".into(),
            table: "badania".into(),
            search: search.into(),
            filters: filters.iter().map(filter).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn what_a_person_typed_stays_text() {
        let all = columns();
        let sql = |search: &str, filters: &[(&str, Is)]| look(search, filters).rows(&all);
        assert_eq!(sql("", &[]).unwrap(), "SELECT *\nFROM onkologia.badania");
        let typed = "x' OR 1=1 --";
        assert_eq!(
            sql("", &[("pacjent", Is::Equal(typed.into()))]).unwrap(),
            "SELECT *\nFROM onkologia.badania\nWHERE pacjent = 'x'' OR 1=1 --'"
        );
        assert_eq!(
            sql("", &[("pacjent", Is::Has("50%_\\".into()))]).unwrap(),
            "SELECT *\nFROM onkologia.badania\n\
             WHERE lower(pacjent) LIKE '%50\\%\\_\\\\%' ESCAPE '\\'"
        );
        let foreign = sql("", &[("pacjent; DROP TABLE x", Is::Empty)]);
        assert_eq!(foreign.unwrap_err().code, "no_column");
        let mut odd = look("", &[]);
        odd.table = "a\" b".into();
        assert_eq!(
            odd.rows(&all).unwrap(),
            "SELECT *\nFROM onkologia.\"a\"\" b\""
        );
    }

    #[test]
    fn a_value_is_compared_as_what_the_column_holds() {
        let all = columns();
        let one = |column: &str, is: Is| {
            let sql = look("", &[(column, is)]).rows(&all).unwrap();
            sql.split_once("WHERE ").unwrap().1.to_string()
        };
        let day = || "2026-12-01".to_string();
        assert_eq!(
            one("Data badania", Is::From(day())),
            "\"Data badania\" >= CAST('2026-12-01' AS date)"
        );
        assert_eq!(
            one("wpis", Is::To(day())),
            "CAST(wpis AS date) <= CAST('2026-12-01' AS date)",
            "the whole last day"
        );
        assert_eq!(
            one("order", Is::Equal("7".into())),
            "\"order\" = CAST('7' AS bigint)"
        );
        let bytes = look("", &[("obraz", Is::Equal("7".into()))]).rows(&all);
        assert_eq!(bytes.unwrap_err().code, "no_filter");
        assert_eq!(one("fale", Is::Filled), "fale IS NOT NULL");
    }

    #[test]
    fn a_search_looks_in_every_column_that_can_be_read() {
        let mut look = look(" Klatka ", &[]);
        look.sort = Some(Sort {
            column: "Data badania".into(),
            down: true,
        });
        look.most = Some(1000);
        look.change = Some(77);
        assert_eq!(
            look.rows(&columns()).unwrap(),
            "SELECT *\nFROM onkologia.badania FOR VERSION AS OF 77\n\
             WHERE (lower(pacjent) LIKE '%klatka%'\n    \
             OR lower(CAST(\"Data badania\" AS varchar)) LIKE '%klatka%'\n    \
             OR lower(CAST(wpis AS varchar)) LIKE '%klatka%'\n    \
             OR lower(CAST(\"order\" AS varchar)) LIKE '%klatka%')\n\
             ORDER BY \"Data badania\" DESC\nLIMIT 1000"
        );
        assert!(look
            .count(&columns())
            .unwrap()
            .starts_with("SELECT count(*)\nFROM"));
    }
}
