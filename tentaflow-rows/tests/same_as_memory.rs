// =============================================================================
// File: tentaflow-rows/tests/same_as_memory.rs
// Purpose: A control must not feel where its rows are. The same rows are put into
//          `Memory` and into a database, both are asked the same thousands of
//          questions, and the answers have to be the same. Every question goes
//          through CBOR on its way, as it does between a browser and a server.
// =============================================================================

use std::rc::Rc;

use chrono::{Offset, TimeZone};
use rusqlite::{params, Connection};
use tentaflow_rows::{pack, prepare, unpack, Ask, Column, Seen, Table, Told, MOST_ROWS};
use tentaflow_view::data::{Choice, Facets, Field, FieldKind, Filter, Id, Memory, Page, Query, Reply, Sort, Source, Test, Ticket, Tone, Value};
use tentaflow_view::Str;

const ZONE: &str = "Europe/Warsaw";
const ROWS: u64 = 400;

fn warsaw(ms: i64) -> i32 {
    let moment = chrono::DateTime::from_timestamp_millis(ms).expect("a moment").naive_utc();
    chrono_tz::Europe::Warsaw.offset_from_utc_datetime(&moment).fix().local_minus_utc() / 60
}

/// The same numbers every time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % sides
    }

    fn one<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.roll(of.len())]
    }
}

const NAMES: [&str; 14] = ["Łódź", "Lublin", "Żory", "Zabrze", "Opole", "", "badanie 9", "badanie 10", "Ósma 100%", "ćma_nocna", "O'Hara", "Ząbkowice Śląskie", "straße", "zażółć gęślą"];
const TAGS: [&str; 6] = ["pilne", "Kontrola", "żółty", "dane \"A\"", "x", "xy"];
const STATES: [(&str, &str); 4] = [("ok", "opisane"), ("wait", "czeka"), ("new", "Żadne"), ("bad", "błąd")];

fn fields() -> Vec<Field> {
    let states: Rc<[Choice]> = STATES.iter().map(|(value, label)| Choice::new(value, label, Tone::Good)).collect();
    vec![
        Field::new("name", "Nazwa", FieldKind::Text),
        Field::new("dose", "Dawka", FieldKind::Number { decimals: 1, unit: "mGy".into() }),
        Field::new("at", "Kiedy", FieldKind::Time { clock: true }),
        Field::new("state", "Stan", FieldKind::Choice(states)),
        Field::new("tags", "Znaki", FieldKind::Tags),
        Field::new("done", "Gotowe", FieldKind::Bool),
        Field::new("size", "Rozmiar", FieldKind::Bytes),
    ]
}

/// One row in ten has nothing above it, the others are under one that came before.
fn both(tree: bool) -> (Memory, Connection, Table) {
    let mut dice = Dice(20_261_225);
    let mut memory = Memory::new(fields()).clock(warsaw);
    if tree {
        memory = memory.tree();
    }
    let db = Connection::open_in_memory().expect("a database");
    prepare(&db).expect("functions");
    db.execute_batch("CREATE TABLE scans (id INTEGER PRIMARY KEY, above INTEGER, name TEXT, dose REAL, at_s INTEGER, state TEXT, tags TEXT, done INTEGER, size INTEGER, hidden INTEGER)").expect("a table");
    let text = |own: &str| if own.is_empty() { Value::Missing } else { Value::Text(own.into()) };
    for id in 1..=ROWS {
        let above = (tree && id > 1 && dice.roll(10) > 0).then(|| 1 + dice.roll(id as usize - 1) as u64);
        let name = *dice.one(&NAMES);
        let dose = (dice.roll(8) > 0).then(|| dice.roll(600) as f64 / 10.0);
        // Around the nights when the clock is moved.
        let at = (dice.roll(9) > 0).then(|| *dice.one(&[1_774_738_800, 1_792_882_800, 1_798_153_200]) + dice.roll(4 * 86_400) as i64);
        let state = if dice.roll(7) == 0 { "" } else { dice.one(&STATES).0 };
        let mut tags: Vec<&str> = Vec::new();
        for _ in 0..dice.roll(4) {
            let tag = *dice.one(&TAGS);
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        let done = [None, Some(false), Some(true)][dice.roll(3)];
        let size = (dice.roll(6) > 0).then(|| dice.roll(5_000_000) as i64);
        let values = vec![
            text(name),
            dose.map_or(Value::Missing, Value::Number),
            at.map_or(Value::Missing, |at| Value::Time(at * 1000)),
            text(state),
            Value::Many(tags.iter().map(|tag| Str::from(*tag)).collect()),
            done.map_or(Value::Missing, Value::Bool),
            size.map_or(Value::Missing, |size| Value::Number(size as f64)),
        ];
        match above {
            Some(above) => memory.push_under(&Id::Number(above), Id::Number(id), values),
            None => memory.push(Id::Number(id), values),
        }
        let kept = if tags.is_empty() && dice.roll(2) == 0 { None } else { Some(serde_json::to_string(&tags).expect("tags")) };
        db.execute("INSERT INTO scans VALUES (?1, ?2, nullif(?3, ''), ?4, ?5, ?6, ?7, ?8, ?9, 0)", params![id as i64, above.map(|above| above as i64), name, dose, at, state, kept, done, size]).expect("a row");
    }
    // What a person may not see is never in an answer.
    db.execute("INSERT INTO scans SELECT id + 10000, above, name, dose, at_s, state, tags, done, size, 1 FROM scans", []).expect("hidden rows");
    let kinds = fields();
    let column = |field: &'static str, sql: &'static str| Column::new(field, kinds.iter().find(|own| &*own.id == field).expect("a field").kind.clone(), sql);
    let table = Table {
        from: "scans s",
        only: Some(("s.hidden = ?1".into(), vec![0i64.into()])),
        id: "s.id",
        parent: tree.then_some("s.above"),
        order: "s.id",
        fixed: None,
        columns: vec![
            column("name", "s.name"),
            column("dose", "s.dose"),
            column("at", "s.at_s * 1000").order("s.at_s"),
            column("state", "s.state"),
            column("tags", "s.tags"),
            column("done", "s.done"),
            column("size", "s.size"),
        ],
    };
    (memory, db, table)
}

fn ask(db: &Connection, table: &Table, ask: Ask) -> Told {
    let ask = unpack::<Ask>(&pack(&ask)).expect("the question comes through");
    let told = table.told(db, &ask).unwrap_or_else(|why| panic!("{why}\n{ask:?}")).expect("it is no change");
    unpack(&pack(&told)).expect("the answer comes through")
}

fn part(dice: &mut Dice) -> Str {
    let name = *dice.one(&NAMES);
    let letters: Vec<char> = name.chars().collect();
    let from = dice.roll(letters.len().max(1));
    letters.iter().skip(from).take(1 + dice.roll(3)).collect::<String>().into()
}

fn test(dice: &mut Dice, field: &str) -> Test {
    let some = |dice: &mut Dice, of: &[&str]| -> Rc<[Str]> { (0..1 + dice.roll(3)).map(|_| Str::from(*dice.one(of))).collect() };
    let mut texts: Vec<&str> = match field {
        "tags" => TAGS.to_vec(),
        "state" => STATES.iter().map(|state| state.0).collect(),
        _ => NAMES.to_vec(),
    };
    texts.push("");
    let number = |dice: &mut Dice| match field {
        "dose" => dice.roll(620) as f64 / 10.0,
        "at" => (1_774_738_800.0 + dice.roll(280 * 86_400) as f64) * 1000.0,
        _ => dice.roll(5_100_000) as f64,
    };
    match field {
        "done" => match dice.roll(3) {
            0 => Test::Is(dice.roll(2) == 0),
            1 => Test::Missing,
            _ => Test::Present,
        },
        "dose" | "at" | "size" => {
            let (a, b) = (number(dice), number(dice));
            let ranges: Rc<[(f64, f64)]> = (0..1 + dice.roll(5)).map(|_| { let from = number(dice); (from, from + if dice.roll(2) == 0 { 0.0 } else { number(dice) / 8.0 }) }).collect();
            match dice.roll(9) {
                0 => Test::Between { from: Some(a.min(b)), to: Some(a.max(b)) },
                1 => Test::Between { from: None, to: Some(a) },
                2 => Test::Above(a),
                3 => Test::Below(a),
                4 => Test::Same(Value::Number(a)),
                5 => Test::Not(Value::Number(a)),
                6 => Test::Within { ranges, missing: dice.roll(2) == 0 },
                7 => Test::Without { ranges, missing: dice.roll(2) == 0 },
                _ => Test::Missing,
            }
        }
        _ => match dice.roll(10) {
            0 => Test::Contains(part(dice)),
            1 => Test::Lacks(part(dice)),
            2 => Test::Starts(part(dice)),
            3 => Test::Ends(part(dice)),
            4 => Test::Same(Value::Text(Str::from(*dice.one(&texts)))),
            5 => Test::Not(Value::Text(Str::from(*dice.one(&texts)))),
            6 => Test::Missing,
            7 => Test::Present,
            8 => Test::OneOf(some(dice, &texts)),
            _ => Test::NoneOf(some(dice, &texts)),
        },
    }
}

fn question(dice: &mut Dice, tree: bool) -> Query {
    let names = ["name", "dose", "at", "state", "tags", "done", "size"];
    let mut filters: Vec<Filter> = Vec::new();
    for _ in 0..dice.roll(3) {
        let field = *dice.one(&names);
        if !filters.iter().any(|filter| &*filter.field == field) {
            filters.push(Filter { field: field.into(), test: test(dice, field) });
        }
    }
    let sort: Vec<Sort> = (0..dice.roll(3)).map(|_| Sort { field: Str::from(*dice.one(&names)), down: dice.roll(2) == 0 }).collect();
    let search: Str = match dice.roll(4) {
        0 => dice.one(&["czeka", "OPISANE zab", "zol", "9", "100%", "\"a\" x", "nie ma"]).to_string().into(),
        1 => part(dice),
        _ => "".into(),
    };
    Query {
        parent: (tree && dice.roll(4) > 0).then(|| Id::Number(1 + dice.roll(40) as u64)),
        start: dice.roll(3) * dice.roll(60),
        count: 1 + dice.roll(120),
        sort: sort.into(),
        filters: filters.into(),
        search,
        sums: Rc::from(["dose".into(), "size".into(), "name".into()]),
    }
}

fn same_pages(tree: bool, times: usize) {
    let (memory, db, table) = both(tree);
    let seen = Seen::of(&memory.fields());
    let mut dice = Dice(7);
    let (mut some, mut paths) = (0, 0);
    for nth in 0..times {
        let query = question(&mut dice, tree);
        let Reply::Now(here) = memory.load(&query, Ticket(0)) else { panic!("memory answers at once") };
        let Told::Page(there) = ask(&db, &table, Ask::Load { query: query.clone(), seen: seen.clone() }) else { panic!("a page") };
        let ids = |page: &Page| page.rows.iter().map(|row| row.id.to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!((here.total, ids(&here)), (there.total, ids(&there)), "question {nth}: {query:?}");
        assert_eq!(here.rows, there.rows, "question {nth}: {query:?}");
        for (here, there) in here.sums.iter().zip(&there.sums) {
            assert!((here - there).abs() < 1e-6, "question {nth}: {query:?}: {here} and {there}");
        }
        some += usize::from(!here.rows.is_empty() && here.total < ROWS as usize);
        paths += here.rows.iter().filter(|row| row.only_path).count();
    }
    assert!(some > times / 4, "{some} of {times} questions found a part of the rows");
    assert_eq!(paths > 50, tree, "{paths}");
}

#[test]
fn a_list_is_read_the_same_from_a_database_as_from_memory() {
    same_pages(false, 4000);
}

#[test]
fn a_tree_is_read_the_same_from_a_database_as_from_memory() {
    same_pages(true, 3000);
}

#[test]
fn values_are_counted_the_same() {
    let (memory, db, table) = both(false);
    let seen = Seen::of(&memory.fields());
    let mut dice = Dice(11);
    for nth in 0..1500 {
        let query = question(&mut dice, false);
        let field: Str = Str::from(*dice.one(&["name", "dose", "at", "state", "tags", "done", "size"]));
        let Reply::Now(Some(here)) = memory.facets(&field, &query, Ticket(0)) else { panic!("counts") };
        let Told::Facets(Some(there)) = ask(&db, &table, Ask::Facets { field: field.clone(), query: query.clone(), seen: seen.clone(), zone: ZONE.into() }) else { panic!("counts") };
        // Texts of the same count and the same sound stand in any order.
        let sorted = |facets: Facets| match facets {
            Facets::Choices { mut counts, missing, more } => {
                counts.sort();
                Facets::Choices { counts, missing, more }
            }
            other => other,
        };
        assert_eq!(sorted(here), sorted(there), "question {nth}: {field} of {query:?}");
    }
}

#[test]
fn a_question_cannot_ask_for_more_than_it_may() {
    let (_, db, table) = both(false);
    let everything = Query { parent: None, start: 0, count: usize::MAX, sort: Rc::from([]), filters: Rc::from([]), search: "".into(), sums: Rc::from([]) };
    let Told::Page(page) = ask(&db, &table, Ask::Load { query: everything.clone(), seen: Vec::new() }) else { panic!("a page") };
    assert_eq!(page.total, ROWS as usize, "the hidden rows are not even counted");
    db.execute_batch(&format!("WITH RECURSIVE n(i) AS (SELECT 20000 UNION ALL SELECT i + 1 FROM n WHERE i < 20000 + {MOST_ROWS}) INSERT INTO scans (id, name, hidden) SELECT i, 'x', 0 FROM n")).expect("more rows");
    let Told::Page(page) = ask(&db, &table, Ask::Load { query: everything.clone(), seen: Vec::new() }) else { panic!("a page") };
    assert_eq!(page.rows.len(), MOST_ROWS);
    // Names that are no fields pick nothing and never reach the database.
    let odd: Str = "name; DROP TABLE scans --".into();
    let query = Query { sort: Rc::from([Sort { field: odd.clone(), down: true }]), filters: Rc::from([Filter { field: odd.clone(), test: Test::Missing }]), sums: Rc::from([odd.clone()]), ..everything.clone() };
    let Told::Page(page) = ask(&db, &table, Ask::Load { query: query.clone(), seen: Vec::new() }) else { panic!("a page") };
    assert_eq!((page.total, page.sums), (ROWS as usize + MOST_ROWS + 1, vec![0.0]));
    assert_eq!(ask(&db, &table, Ask::Facets { field: odd, query, seen: Vec::new(), zone: ZONE.into() }), Told::Facets(None));
}

#[test]
fn rows_after_a_change_are_given_as_they_are_now() {
    let (memory, db, table) = both(true);
    let Reply::Now(page) = memory.load(&Query { parent: None, start: 0, count: 5, sort: Rc::from([]), filters: Rc::from([]), search: "".into(), sums: Rc::from([]) }, Ticket(0)) else { panic!("a page") };
    let ids: Vec<Id> = page.rows.iter().map(|row| row.id.clone()).chain([Id::Number(10_001)]).collect();
    assert_eq!(table.rows(&db, &ids).expect("rows"), page.rows, "the hidden one is not there");
}

/// How long a person waits for a screen of a million rows.
/// `cargo test --release -p tentaflow-rows --features sqlite -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, not a check"]
fn a_million_rows() {
    let (_, db, table) = both(false);
    db.execute_batch(
        "DELETE FROM scans; WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000000) \
         INSERT INTO scans SELECT i, NULL, 'Badanie nr ' || (i * 7919 % 1000003) || ' Żory', (i * 31 % 600) / 10.0, 1774738800 + i * 13, \
         CASE i % 3 WHEN 0 THEN 'ok' WHEN 1 THEN 'wait' END, '[\"pilne\",\"x\"]', i % 2, i * 101 % 5000000, 0 FROM n; \
         CREATE INDEX scans_at ON scans(at_s);",
    )
    .expect("a million rows");
    let all = Query { parent: None, start: 0, count: 100, sort: Rc::from([]), filters: Rc::from([]), search: "".into(), sums: Rc::from([]) };
    let sort = |field: &str| -> Rc<[Sort]> { Rc::from([Sort { field: field.into(), down: true }]) };
    let filter = |field: &str, test: Test| -> Rc<[Filter]> { Rc::from([Filter { field: field.into(), test }]) };
    let seen = Seen::of(&fields());
    for (says, query) in [
        ("the first part", all.clone()),
        ("the last part", Query { start: 999_900, ..all.clone() }),
        ("the newest first", Query { sort: sort("at"), ..all.clone() }),
        ("by a number", Query { sort: sort("dose"), ..all.clone() }),
        ("by a text", Query { sort: sort("name"), ..all.clone() }),
        ("a word in the name", Query { filters: filter("name", Test::Contains("zor".into())), ..all.clone() }),
        ("a tag", Query { filters: filter("tags", Test::OneOf(Rc::from(["pilne".into()]))), ..all.clone() }),
        ("a word anywhere", Query { search: "123456".into(), ..all.clone() }),
    ] {
        let before = std::time::Instant::now();
        let bytes = pack(&table.told(&db, &Ask::Load { query, seen: seen.clone() }).expect("an answer"));
        println!("{:>6} ms  {:>6} B  {says}", before.elapsed().as_millis(), bytes.len());
    }
    for field in ["state", "dose", "at", "size", "tags"] {
        let before = std::time::Instant::now();
        let bytes = pack(&table.told(&db, &Ask::Facets { field: field.into(), query: all.clone(), seen: seen.clone(), zone: ZONE.into() }).expect("an answer"));
        println!("{:>6} ms  {:>6} B  counts of {field}", before.elapsed().as_millis(), bytes.len());
    }
}
