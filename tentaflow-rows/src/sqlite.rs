// =============================================================================
// File: tentaflow-rows/src/sqlite.rs
// Purpose: Answers the questions of a control from a SQLite database. Whoever
//          owns the data says once where the rows are and what their columns
//          hold; the order, the filters, the search, the tree and the counts are
//          the same as in `Memory`, which the tests compare with.
// Limits:  What a person may see is `Table::only`. A name of a field that comes
//          with a question only picks a column, it never becomes a part of SQL.
// =============================================================================

use std::rc::Rc;

use chrono::Offset;
use chrono::TimeZone;
use rusqlite::functions::{Context, FunctionFlags};
use rusqlite::types::{Value as Held, ValueRef};
use rusqlite::{params_from_iter, Connection, Result, Row};
use tentaflow_view::data::spread::{self, Buckets};
use tentaflow_view::data::{Facets, FieldKind, Filter, Id, Page, Query, Record, Test, Value};
use tentaflow_view::locale::{plain, sort_key};
use tentaflow_view::Str;

use crate::{Ask, Seen, Told, MOST_ROWS};

/// One field of the rows. `sql` is written by whoever owns the data and gives:
/// a text; a number; milliseconds since 1970 for a time; 0 or 1; a JSON list of
/// texts for tags.
pub struct Column {
    pub field: &'static str,
    pub kind: FieldKind,
    pub sql: &'static str,
    /// Something with the same order as `sql` that has an index.
    pub order: Option<&'static str>,
    /// The words a person looks for are looked for here too.
    pub searched: bool,
}

impl Column {
    pub fn new(field: &'static str, kind: FieldKind, sql: &'static str) -> Column {
        Column { field, kind, sql, order: None, searched: true }
    }

    pub fn order(mut self, sql: &'static str) -> Column {
        self.order = Some(sql);
        self
    }

    pub fn unsearched(mut self) -> Column {
        self.searched = false;
        self
    }

    fn holds(&self) -> Holds {
        match self.kind {
            FieldKind::Tags => Holds::Tags,
            FieldKind::Number { .. } | FieldKind::Time { .. } | FieldKind::Length | FieldKind::Bytes | FieldKind::Bool => Holds::Number,
            _ => Holds::Text,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Holds {
    Text,
    Number,
    Tags,
}

/// Where the rows are. `from` may join tables, but every row comes out once.
pub struct Table {
    pub from: &'static str,
    /// Which rows this person may see, with the values it needs: `a.owner = ?1`.
    pub only: Option<(String, Vec<Held>)>,
    pub id: &'static str,
    /// Identity of the row above in a tree. It is empty at the top, and where the
    /// person may not see the row above.
    pub parent: Option<&'static str>,
    /// Order of rows nobody asked to sort, and of rows that are equal.
    pub order: &'static str,
    /// Whether nobody may change the row.
    pub fixed: Option<&'static str>,
    pub columns: Vec<Column>,
}

/// Teaches the connection to compare texts the way a control does. Once for
/// every connection that answers.
pub fn prepare(db: &Connection) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_INNOCUOUS;
    db.create_scalar_function("rows_plain", 1, flags, |context| Ok(words(context).map(|text| plain(&text))))?;
    db.create_scalar_function("rows_key", 1, flags, |context| Ok(words(context).map(|text| sort_key(&text))))?;
    // A list of texts is ordered text by text; no letter begins with a zero.
    db.create_scalar_function("rows_keys", 1, flags, |context| {
        Ok(words(context).map(|list| {
            tags_of(&list).iter().fold(Vec::new(), |mut all, tag| {
                all.extend(sort_key(tag));
                all.push(0);
                all
            })
        }))
    })?;
    // The ranges are pairs of numbers in the order of their beginnings, none of
    // which reaches into the next one.
    db.create_scalar_function("rows_within", 2, flags, |context| {
        let number = match context.get_raw(0) {
            ValueRef::Integer(number) => number as f64,
            ValueRef::Real(number) => number,
            _ => return Ok(None),
        };
        let ranges = context.get_raw(1).as_blob()?;
        let at = |nth: usize| f64::from_le_bytes(ranges[nth * 8..nth * 8 + 8].try_into().expect("eight bytes"));
        let (mut low, mut high) = (0, ranges.len() / 16);
        while low < high {
            let middle = (low + high) / 2;
            if at(middle * 2) <= number { low = middle + 1 } else { high = middle }
        }
        Ok(Some(low > 0 && number <= at(low * 2 - 1)))
    })?;
    db.create_scalar_function("rows_day", 2, flags, |context| {
        let zone = zone(context.get_raw(1).as_str()?);
        Ok(spread::day_of(context.get::<f64>(0)?, |ms| minutes(zone, ms)))
    })
}

/// A number where a text was promised is still found and ordered.
fn words(context: &Context<'_>) -> Option<String> {
    match context.get_raw(0) {
        ValueRef::Text(text) => Some(String::from_utf8_lossy(text).into_owned()),
        ValueRef::Integer(number) => Some(number.to_string()),
        ValueRef::Real(number) => Some(number.to_string()),
        _ => None,
    }
}

fn zone(name: &str) -> chrono_tz::Tz {
    name.parse().unwrap_or(chrono_tz::UTC)
}

/// Minutes from UTC to the time of the person at that moment.
fn minutes(zone: chrono_tz::Tz, ms: i64) -> i32 {
    match chrono::DateTime::from_timestamp_millis(ms) {
        Some(moment) => zone.offset_from_utc_datetime(&moment.naive_utc()).fix().local_minus_utc() / 60,
        None => 0,
    }
}

fn tags_of(list: &str) -> Vec<String> {
    serde_json::from_str(list).unwrap_or_default()
}

/// SQL with the values its places stand for.
struct Sql {
    values: Vec<Held>,
}

impl Sql {
    fn put(&mut self, value: impl Into<Held>) -> String {
        self.values.push(value.into());
        format!("?{}", self.values.len())
    }
}

/// What a question is about, without the part and the order.
struct Looked<'a> {
    filters: Vec<&'a Filter>,
    search: &'a str,
    seen: &'a [Seen],
}

impl Table {
    /// Answers everything but a change, which only the owner of the data can make;
    /// for that it is `None`.
    pub fn told(&self, db: &Connection, ask: &Ask) -> Result<Option<Told>> {
        Ok(match ask {
            Ask::Load { query, seen } => Some(Told::Page(self.page(db, query, seen)?)),
            Ask::Facets { field, query, seen, zone } => Some(Told::Facets(self.facets(db, field, query, seen, zone)?)),
            Ask::Apply(_) => None,
        })
    }

    /// The rows as they are now, for the answer to a change.
    pub fn rows(&self, db: &Connection, ids: &[Id]) -> Result<Vec<Rc<Record>>> {
        let mut sql = self.sql();
        let mut found = Vec::new();
        for id in ids {
            let place = sql.put(held(id));
            let text = format!("SELECT {} FROM {} WHERE {} AND {} = {place}", self.wanted("0"), self.from, self.only(), self.id);
            let mut query = db.prepare_cached(&text)?;
            found.extend(query.query_map(params_from_iter(&sql.values), |row| self.record(row))?.collect::<Result<Vec<_>>>()?);
            sql.values.pop();
        }
        self.with_children(db, None, found)
    }

    fn sql(&self) -> Sql {
        Sql { values: self.only.as_ref().map(|(_, values)| values.clone()).unwrap_or_default() }
    }

    fn only(&self) -> String {
        self.only.as_ref().map_or_else(|| "1".to_owned(), |(says, _)| format!("({says})"))
    }

    fn column(&self, field: &str) -> Option<&Column> {
        self.columns.iter().find(|column| column.field == field)
    }

    /// Identity, whether it is only on the way, whether it is fixed, the values.
    fn wanted(&self, path: &str) -> String {
        let mut wanted = format!("{}, {path}, {}", self.id, self.fixed.unwrap_or("0"));
        for column in &self.columns {
            wanted.push_str(", ");
            wanted.push_str(column.sql);
        }
        wanted
    }

    fn record(&self, row: &Row<'_>) -> Result<Record> {
        let mut values = Vec::with_capacity(self.columns.len());
        for (at, column) in self.columns.iter().enumerate() {
            values.push(value_of(column, row.get_ref(at + 3)?));
        }
        Ok(Record { id: id_of(row.get_ref(0)?), values, has_children: false, only_path: row.get(1)?, fixed: row.get::<_, Option<bool>>(2)?.unwrap_or(false) })
    }

    pub fn page(&self, db: &Connection, query: &Query, seen: &[Seen]) -> Result<Page> {
        let looked = Looked { filters: query.filters.iter().collect(), search: &query.search, seen };
        let mut sql = self.sql();
        let fits = self.fits(&looked, &mut sql);
        let tree = self.parent.filter(|_| fits != "1").map(|parent| self.found(parent, &fits));
        let (mut from, mut place, path) = match &tree {
            Some(_) => (format!("{} JOIN rows_shown ON rows_shown.id = {}", self.from, self.id), self.only(), "rows_shown.path"),
            None => (self.from.to_owned(), format!("{} AND {fits}", self.only()), "0"),
        };
        if let Some(parent) = self.parent {
            let under = match &query.parent {
                Some(id) => format!("{parent} = {}", sql.put(held(id))),
                None => format!("{parent} IS NULL"),
            };
            place = format!("{place} AND {under}");
        }
        from = format!("{from} WHERE {place}");
        let with = tree.as_deref().unwrap_or("");

        let mut sums = String::new();
        for field in query.sums.iter() {
            let own = self.column(field).filter(|column| column.holds() == Holds::Number).map_or("0", |column| column.sql);
            sums.push_str(&format!(", coalesce(sum({own}), 0.0)"));
        }
        let (total, sums) = db.prepare_cached(&format!("{with}SELECT count(*){sums} FROM {from}"))?.query_row(params_from_iter(&sql.values), |row| {
            let sums = (0..query.sums.len()).map(|at| row.get(at + 1)).collect::<Result<Vec<f64>>>()?;
            Ok((count_of(row, 0)?, sums))
        })?;

        let mut order = String::new();
        for sort in query.sort.iter() {
            if let Some(column) = self.column(&sort.field) {
                let by = match (column.order, column.holds()) {
                    (Some(own), _) => own.to_owned(),
                    (None, Holds::Number) => column.sql.to_owned(),
                    (None, Holds::Text) => format!("rows_key({})", self.shown(column, seen, &mut sql)),
                    (None, Holds::Tags) => format!("CASE WHEN {0} <> '[]' THEN rows_keys({0}) END", column.sql),
                };
                order.push_str(&format!("{by} {} NULLS LAST, ", if sort.down { "DESC" } else { "ASC" }));
            }
        }
        let (count, start) = (sql.put(query.count.min(MOST_ROWS) as i64), sql.put(query.start as i64));
        let text = format!("{with}SELECT {} FROM {from} ORDER BY {order}{} LIMIT {count} OFFSET {start}", self.wanted(path), self.order);
        let rows = db.prepare_cached(&text)?.query_map(params_from_iter(&sql.values), |row| self.record(row))?.collect::<Result<Vec<_>>>()?;
        Ok(Page { total, rows: self.with_children(db, tree.is_some().then_some(&looked), rows)?, sums })
    }

    /// Says of every row whether something is under it.
    fn with_children(&self, db: &Connection, looked: Option<&Looked<'_>>, mut rows: Vec<Record>) -> Result<Vec<Rc<Record>>> {
        if let Some(parent) = self.parent.filter(|_| !rows.is_empty()) {
            let mut sql = self.sql();
            let (with, from) = match looked {
                Some(looked) => {
                    let fits = self.fits(looked, &mut sql);
                    (self.found(parent, &fits), format!("{} JOIN rows_shown ON rows_shown.id = {}", self.from, self.id))
                }
                None => (String::new(), self.from.to_owned()),
            };
            let ids: Vec<String> = rows.iter().map(|row| sql.put(held(&row.id))).collect();
            let text = format!("{with}SELECT DISTINCT {parent} FROM {from} WHERE {} AND {parent} IN ({})", self.only(), ids.join(", "));
            let above = db.prepare_cached(&text)?.query_map(params_from_iter(&sql.values), |row| Ok(id_of(row.get_ref(0)?)))?.collect::<Result<std::collections::HashSet<_>>>()?;
            for row in &mut rows {
                row.has_children = above.contains(&row.id);
            }
        }
        Ok(rows.into_iter().map(Rc::new).collect())
    }

    /// In a tree a row that fits is shown with all that is under it, and with the
    /// rows above it as the way to it.
    fn found(&self, parent: &str, fits: &str) -> String {
        format!(
            "WITH RECURSIVE rows_all(id, parent) AS MATERIALIZED (SELECT {id}, {parent} FROM {from} WHERE {only}), \
             rows_hit(id) AS MATERIALIZED (SELECT {id} FROM {from} WHERE {only} AND {fits}), \
             rows_in(id) AS (SELECT id FROM rows_hit UNION SELECT rows_all.id FROM rows_in JOIN rows_all ON rows_all.parent = rows_in.id), \
             rows_up(id) AS (SELECT id FROM rows_hit UNION SELECT rows_all.parent FROM rows_up JOIN rows_all ON rows_all.id = rows_up.id WHERE rows_all.parent IS NOT NULL), \
             rows_shown(id, path) AS MATERIALIZED (SELECT id, 0 FROM rows_in UNION ALL SELECT id, 1 FROM rows_up WHERE id NOT IN (SELECT id FROM rows_in)) ",
            id = self.id,
            from = self.from,
            only = self.only(),
        )
    }

    /// The text a person sees in this column.
    fn shown(&self, column: &Column, seen: &[Seen], sql: &mut Sql) -> String {
        let words = seen.iter().find(|seen| &*seen.field == column.field).map_or(&[][..], |seen| &seen.words);
        if words.is_empty() {
            return format!("nullif({}, '')", column.sql);
        }
        let mut says = format!("CASE {}", column.sql);
        for (value, label) in words {
            let (value, label) = (sql.put(value.to_string()), sql.put(label.to_string()));
            says.push_str(&format!(" WHEN {value} THEN {label}"));
        }
        format!("{says} ELSE nullif({}, '') END", column.sql)
    }

    /// `1` when nothing is asked for.
    fn fits(&self, looked: &Looked<'_>, sql: &mut Sql) -> String {
        let mut all = Vec::new();
        for filter in &looked.filters {
            if let Some(column) = self.column(&filter.field) {
                all.extend(match column.holds() {
                    Holds::Number => number_fits(column.sql, &filter.test, sql),
                    Holds::Text => text_fits(&format!("coalesce({}, '')", column.sql), &filter.test, sql),
                    Holds::Tags => tags_fit(column.sql, &filter.test, sql),
                });
            }
        }
        // Every word has to be somewhere in the row, not all in one field.
        for word in looked.search.split_whitespace() {
            let word = sql.put(plain(word));
            let any: Vec<String> = self
                .columns
                .iter()
                .filter(|column| column.searched)
                .filter_map(|column| match column.holds() {
                    Holds::Text => Some(format!("instr(rows_plain({}), {word}) > 0", self.shown(column, looked.seen, sql))),
                    Holds::Tags => Some(any_tag(column.sql, &format!("instr(rows_plain(value), {word}) > 0"))),
                    Holds::Number => None,
                })
                .collect();
            all.push(if any.is_empty() { "0".to_owned() } else { format!("({})", any.join(" OR ")) });
        }
        if all.is_empty() { "1".to_owned() } else { all.join(" AND ") }
    }

    pub fn facets(&self, db: &Connection, field: &str, query: &Query, seen: &[Seen], zone_name: &str) -> Result<Option<Facets>> {
        let Some(column) = self.column(field) else { return Ok(None) };
        // The own filter of the field would hide the values it could be changed to.
        let looked = Looked { filters: query.filters.iter().filter(|filter| &*filter.field != field).collect(), search: &query.search, seen };
        let mut sql = self.sql();
        let from = format!("{} WHERE {} AND {}", self.from, self.only(), self.fits(&looked, &mut sql));
        let own = column.sql;
        if column.holds() != Holds::Number {
            let text = match column.holds() {
                Holds::Tags => format!(
                    "WITH rows_tags(tags) AS MATERIALIZED (SELECT {own} FROM {from}) \
                     SELECT value, count(*) FROM rows_tags, json_each(tags) GROUP BY value \
                     UNION ALL SELECT NULL, count(*) FROM rows_tags WHERE coalesce(tags, '[]') = '[]'"
                ),
                _ => format!("SELECT nullif({own}, ''), count(*) FROM {from} GROUP BY 1"),
            };
            let (mut counts, mut missing) = (Vec::new(), 0);
            let mut found = db.prepare_cached(&text)?;
            let mut found = found.query(params_from_iter(&sql.values))?;
            while let Some(row) = found.next()? {
                match row.get::<_, Option<String>>(0)? {
                    Some(word) => counts.push((Str::from(word), count_of(row, 1)?)),
                    None => missing = count_of(row, 1)?,
                }
            }
            return Ok(Some(Facets::Choices { more: spread::most_first(&mut counts), counts, missing }));
        }

        let (from_value, to_value, missing) = db
            .prepare_cached(&format!("SELECT min({own}), max({own}), count(*) - count({own}) FROM {from}"))?
            .query_row(params_from_iter(&sql.values), |row| Ok((row.get::<_, Option<f64>>(0)?, row.get::<_, Option<f64>>(1)?, count_of(row, 2)?)))?;
        let (Some(least), Some(most)) = (from_value, to_value) else { return Ok(Some(spread::none(missing))) };
        let shape = Buckets::new(&column.kind, least, most);
        let mut buckets = vec![0; shape.many];
        if shape.step > 0.0 {
            let many = sql.values.len();
            let bucket = format!("min(CAST(({own} - {}) / {} AS INTEGER), {})", sql.put(shape.edge), sql.put(shape.step), shape.many - 1);
            let text = format!("SELECT {bucket}, count(*) FROM {from} AND {own} IS NOT NULL GROUP BY 1");
            for found in db.prepare_cached(&text)?.query_map(params_from_iter(&sql.values), |row| Ok((count_of(row, 0)?, count_of(row, 1)?)))? {
                let (bucket, count) = found?;
                buckets[bucket] = count;
            }
            sql.values.truncate(many);
        } else {
            buckets[0] = db.prepare_cached(&format!("SELECT count({own}) FROM {from}"))?.query_row(params_from_iter(&sql.values), |row| count_of(row, 0))?;
        }

        let days = matches!(column.kind, FieldKind::Time { .. });
        let (each, listed) = if days { (format!("rows_day({own}, {})", sql.put(zone_name.to_owned())), spread::LISTED_DAYS) } else { (own.to_owned(), spread::LISTED) };
        let text = format!("SELECT {each}, count(*) FROM {from} AND {own} IS NOT NULL GROUP BY 1 ORDER BY 1 {} LIMIT {}", if days { "DESC" } else { "ASC" }, listed + 1);
        let clock = zone(zone_name);
        let mut values = db
            .prepare_cached(&text)?
            .query_map(params_from_iter(&sql.values), |row| {
                let number: f64 = row.get(0)?;
                let (from, to) = if days { spread::day_range(number as i64, |ms| minutes(clock, ms)) } else { (number, number) };
                Ok((from, to, count_of(row, 1)?))
            })?
            .collect::<Result<Vec<_>>>()?;
        if values.len() > listed {
            values.clear();
        }
        Ok(Some(Facets::Spread { from: least, to: most, step: shape.step, buckets, missing, values }))
    }
}

fn number_fits(own: &str, test: &Test, sql: &mut Sql) -> Option<String> {
    Some(match test {
        Test::Between { from, to } => {
            let mut both = vec![format!("{own} IS NOT NULL")];
            both.extend(from.map(|from| format!("{own} >= {}", sql.put(from))));
            both.extend(to.map(|to| format!("{own} <= {}", sql.put(to))));
            format!("({})", both.join(" AND "))
        }
        Test::Above(limit) => format!("{own} > {}", sql.put(*limit)),
        Test::Below(limit) => format!("{own} < {}", sql.put(*limit)),
        Test::Same(value) => value.number().map_or_else(|| "0".to_owned(), |value| format!("{own} = {}", sql.put(value))),
        Test::Not(value) => format!("{own} IS NOT {}", sql.put(value.number()?)),
        Test::Within { ranges, missing } => format!("coalesce(rows_within({own}, {}), {})", sql.put(packed(ranges)), u8::from(*missing)),
        Test::Without { ranges, missing } => format!("NOT coalesce(rows_within({own}, {}), {})", sql.put(packed(ranges)), u8::from(*missing)),
        Test::Is(wanted) => format!("({own} <> 0) = {}", u8::from(*wanted)),
        Test::Missing => format!("{own} IS NULL"),
        Test::Present => format!("{own} IS NOT NULL"),
        _ => return None,
    })
}

fn packed(ranges: &[(f64, f64)]) -> Vec<u8> {
    let mut ranges: Vec<(f64, f64)> = ranges.iter().copied().filter(|(from, to)| from <= to).collect();
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut joined: Vec<(f64, f64)> = Vec::with_capacity(ranges.len());
    for (from, to) in ranges {
        match joined.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => joined.push((from, to)),
        }
    }
    joined.iter().flat_map(|(from, to)| [from.to_le_bytes(), to.to_le_bytes()]).flatten().collect()
}

/// `own` is never missing here: no text is the empty text.
fn text_fits(own: &str, test: &Test, sql: &mut Sql) -> Option<String> {
    Some(match test {
        Test::Contains(part) => format!("instr(rows_plain({own}), {}) > 0", sql.put(plain(part))),
        Test::Lacks(part) => format!("instr(rows_plain({own}), {}) = 0", sql.put(plain(part))),
        Test::Starts(part) => {
            let part = sql.put(plain(part));
            format!("substr(rows_plain({own}), 1, length({part})) = {part}")
        }
        Test::Ends(part) => {
            let part = sql.put(plain(part));
            format!("(length(rows_plain({own})) >= length({part}) AND substr(rows_plain({own}), length(rows_plain({own})) - length({part}) + 1) = {part})")
        }
        Test::Same(value) => value.text().map_or_else(|| "0".to_owned(), |value| format!("rows_plain({own}) = {}", sql.put(plain(value)))),
        Test::Not(value) => format!("rows_plain({own}) <> {}", sql.put(plain(value.text()?))),
        Test::OneOf(list) => format!("{own} IN (SELECT value FROM json_each({}))", sql.put(listed(list))),
        Test::NoneOf(list) => format!("{own} NOT IN (SELECT value FROM json_each({}))", sql.put(listed(list))),
        Test::Missing => format!("{own} = ''"),
        Test::Present => format!("{own} <> ''"),
        _ => return None,
    })
}

fn listed(list: &[Str]) -> String {
    serde_json::to_string(list).expect("texts are always written")
}

/// SQLite 3.51 gives a wrong part of the rows when `EXISTS` stands alone in the
/// condition of a question with an `OFFSET`; compared with a number it does not.
fn any_tag(own: &str, fits: &str) -> String {
    format!("EXISTS (SELECT 1 FROM json_each({own}) WHERE {fits}) = 1")
}

/// Of many tags one is enough, and for a refusal none may fit. The empty text
/// picked from the list stands for no tag at all.
fn tags_fit(own: &str, test: &Test, sql: &mut Sql) -> Option<String> {
    let none = format!("coalesce({own}, '[]') = '[]'");
    let has_empty = |list: &[Str]| list.iter().any(|tag| tag.is_empty());
    Some(match test {
        Test::Missing => none,
        Test::Present => format!("NOT {none}"),
        Test::Lacks(_) | Test::Not(_) | Test::NoneOf(_) => {
            let all = format!("NOT EXISTS (SELECT 1 FROM json_each({own}) WHERE NOT {})", text_fits("json_each.value", test, sql)?);
            match test {
                Test::NoneOf(list) if has_empty(list) => format!("(NOT {none} AND {all})"),
                _ => all,
            }
        }
        _ => {
            let any = any_tag(own, &text_fits("json_each.value", test, sql)?);
            match test {
                Test::OneOf(list) if has_empty(list) => format!("({none} OR {any})"),
                _ => any,
            }
        }
    })
}

fn count_of(row: &Row<'_>, at: usize) -> Result<usize> {
    Ok(row.get::<_, i64>(at)? as usize)
}

fn held(id: &Id) -> Held {
    match id {
        Id::Number(id) => Held::Integer(*id as i64),
        Id::Text(id) => Held::Text(id.to_string()),
    }
}

fn id_of(own: ValueRef<'_>) -> Id {
    match own {
        ValueRef::Integer(id) => Id::Number(id as u64),
        ValueRef::Text(id) => Id::Text(String::from_utf8_lossy(id).into()),
        other => Id::Text(format!("{other:?}").into()),
    }
}

fn value_of(column: &Column, own: ValueRef<'_>) -> Value {
    let number = match own {
        ValueRef::Integer(number) => Some(number as f64),
        ValueRef::Real(number) => Some(number),
        _ => None,
    };
    let text = || match own {
        ValueRef::Text(text) if !text.is_empty() => Some(String::from_utf8_lossy(text)),
        _ => None,
    };
    match (&column.kind, number) {
        (FieldKind::Tags, _) => Value::Many(text().map(|list| tags_of(&list).into_iter().map(Str::from).collect()).unwrap_or_else(|| Rc::from([]))),
        (FieldKind::Time { .. }, Some(ms)) => Value::Time(ms as i64),
        (FieldKind::Bool, Some(yes)) => Value::Bool(yes != 0.0),
        (FieldKind::Number { .. } | FieldKind::Length | FieldKind::Bytes, Some(number)) => Value::Number(number),
        (FieldKind::Number { .. } | FieldKind::Length | FieldKind::Bytes | FieldKind::Time { .. } | FieldKind::Bool, None) => Value::Missing,
        // A number where a text was promised is still shown.
        (_, Some(number)) => Value::Text(number.to_string().into()),
        _ => text().map_or(Value::Missing, |text| Value::Text(text.into())),
    }
}
