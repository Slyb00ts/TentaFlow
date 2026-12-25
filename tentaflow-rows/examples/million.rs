// =============================================================================
// File: tentaflow-rows/examples/million.rs
// Purpose: A server with a million made-up scans in SQLite, to try a grid against
//          real questions and answers in CBOR. The page of the catalogue asks it.
// Usage:   cargo run --release -p tentaflow-rows --features sqlite --example million
//          then mockups_unified/rust.html?co=remote (it asks 127.0.0.1:4180)
// =============================================================================

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

use rusqlite::types::Value as Held;
use rusqlite::{params, Connection};
use tentaflow_rows::{pack, prepare, unpack, Ask, Column, Table, Told};
use tentaflow_view::data::{Change, FieldKind, Id, Value};

const NOW_S: i64 = 1_798_117_080;

fn fill(db: &Connection, rows: i64) -> rusqlite::Result<()> {
    db.execute_batch(&format!(
        "CREATE TABLE scans (id INTEGER PRIMARY KEY, at_s INTEGER NOT NULL, patient TEXT, kind TEXT, dose REAL, minutes INTEGER, doctor TEXT, ward TEXT, state TEXT, urgent INTEGER, gone INTEGER NOT NULL DEFAULT 0);
         WITH RECURSIVE n(i, r) AS (SELECT 1, 48271 UNION ALL SELECT i + 1, r * 48271 % 2147483647 FROM n WHERE i < {rows})
         INSERT INTO scans
         SELECT i, {NOW_S} - i * 151 - r % 140, printf('P-%05d', 1000 + r / 7 % 18000),
             CASE r / 11 % 9 WHEN 0 THEN 'MR' WHEN 1 THEN 'MR' WHEN 2 THEN 'RTG' WHEN 3 THEN 'RTG' WHEN 4 THEN 'USG' WHEN 5 THEN 'PET' ELSE 'TK' END,
             CASE WHEN r / 11 % 9 IN (0, 1, 4) THEN NULL ELSE round(4 + (r / 13 % 90 + r / 17 % 90 + r / 19 % 60) / 10.0, 1) END,
             6 + r / 23 % 22 + r / 29 % 22,
             CASE r / 31 % 6 WHEN 0 THEN 'dr Marta Zielińska' WHEN 1 THEN 'dr Tomasz Wrona' WHEN 2 THEN 'dr Krystyna Wójcik' WHEN 3 THEN 'dr Łukasz Ćwik' WHEN 4 THEN 'dr Ewa Śliwa' ELSE 'dr Adam Żak' END,
             CASE r / 37 % 6 WHEN 0 THEN 'Kardiologia' WHEN 1 THEN 'Ortopedia' WHEN 2 THEN 'Neurologia' WHEN 3 THEN 'Pediatria' ELSE 'Onkologia' END,
             CASE r / 41 % 9 WHEN 0 THEN 'wait' WHEN 1 THEN 'wait' WHEN 2 THEN 'fix' ELSE 'ok' END,
             r / 43 % 10 = 0, 0
         FROM n;
         UPDATE scans SET state = 'high' WHERE dose > 24;
         CREATE INDEX scans_at ON scans(at_s DESC);"
    ))
}

fn table() -> Table {
    let number = |decimals: u8, unit: &str| FieldKind::Number { decimals, unit: unit.into() };
    let choice = || FieldKind::Choice(std::rc::Rc::from([]));
    Table {
        from: "scans s",
        only: Some(("s.gone = ?1".into(), vec![Held::Integer(0)])),
        id: "s.id",
        parent: None,
        order: "s.at_s DESC",
        fixed: None,
        columns: vec![
            Column::new("when", FieldKind::Time { clock: true }, "s.at_s / 60 * 60000").order("s.at_s"),
            Column::new("patient", FieldKind::Text, "s.patient"),
            Column::new("kind", choice(), "s.kind"),
            Column::new("dose", number(1, "mGy"), "s.dose"),
            Column::new("minutes", number(0, "min"), "s.minutes"),
            Column::new("doctor", FieldKind::Person, "s.doctor"),
            Column::new("ward", FieldKind::Text, "s.ward"),
            Column::new("state", choice(), "s.state"),
            Column::new("urgent", FieldKind::Bool, "s.urgent"),
        ],
    }
}

/// What only the owner of the data can do: check a change and save it.
fn change(db: &Connection, change: &Change) -> rusqlite::Result<Told> {
    let gone = |ids: &[Id], gone: bool| -> rusqlite::Result<()> {
        for id in ids {
            if let Id::Number(id) = id {
                db.execute("UPDATE scans SET gone = ?2 WHERE id = ?1", params![*id as i64, gone])?;
            }
        }
        Ok(())
    };
    Ok(match change {
        Change::Set { field, value, .. } if &**field == "dose" && value.number().is_some_and(|dose| dose > 50.0) => Told::Refused("Dawka powyżej 50 mGy wymaga zgody kierownika pracowni.".into()),
        Change::Set { id: Id::Number(id), field, value } => {
            let column = match &**field {
                "when" => "at_s",
                "patient" => "patient",
                "kind" => "kind",
                "dose" => "dose",
                "minutes" => "minutes",
                "doctor" => "doctor",
                "ward" => "ward",
                "state" => "state",
                "urgent" => "urgent",
                _ => return Ok(Told::Refused("Nie ma takiego pola.".into())),
            };
            let value = match value {
                Value::Time(ms) => Held::Integer(ms / 1000),
                Value::Number(number) => Held::Real(*number),
                Value::Bool(yes) => Held::Integer(i64::from(*yes)),
                other => other.text().map_or(Held::Null, |text| Held::Text(text.into())),
            };
            db.execute(&format!("UPDATE scans SET {column} = ?2 WHERE id = ?1"), params![*id as i64, value])?;
            Told::Saved(table().rows(db, &[Id::Number(*id)])?)
        }
        Change::Remove { ids } => {
            gone(ids, true)?;
            Told::Saved(Vec::new())
        }
        Change::Restore { ids } => {
            gone(ids, false)?;
            Told::Saved(table().rows(db, ids)?)
        }
        _ => Told::Refused("Tego nie można tu zrobić.".into()),
    })
}

fn answer(db: &Connection, bytes: &[u8]) -> Vec<u8> {
    let Some(ask) = unpack::<Ask>(bytes) else { return pack(&Told::Refused("Serwer nie rozumie pytania.".into())) };
    let began = std::time::Instant::now();
    let told = match &ask {
        Ask::Apply(own) => change(db, own),
        _ => table().told(db, &ask).map(|told| told.expect("it is no change")),
    };
    let told = told.unwrap_or_else(|why| {
        eprintln!("{why}");
        Told::Refused("Baza danych nie odpowiada.".into())
    });
    let bytes = pack(&told);
    println!("{:>5} ms {:>7} B {}", began.elapsed().as_millis(), bytes.len(), match &ask {
        Ask::Load { query, .. } => format!("rows {}..{}", query.start, query.start + query.count),
        Ask::Facets { field, .. } => format!("counts of {field}"),
        Ask::Apply(_) => "change".into(),
    });
    bytes
}

fn serve(db: &Connection, mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let (mut line, mut length, mut first) = (String::new(), 0, String::new());
    loop {
        line.clear();
        if reader.read_line(&mut line)? <= 2 {
            break;
        }
        if first.is_empty() {
            first = line.clone();
        }
        if let Some(own) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = own.trim().parse().unwrap_or(0);
        }
    }
    let mut asked = vec![0; length.min(4 << 20)];
    reader.read_exact(&mut asked)?;
    let body = if first.starts_with("POST") { answer(db, &asked) } else { Vec::new() };
    write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/cbor\r\ncontent-length: {}\r\naccess-control-allow-origin: *\r\naccess-control-allow-headers: *\r\nconnection: close\r\n\r\n", body.len())?;
    stream.write_all(&body)
}

fn main() {
    let file = std::env::temp_dir().join(format!("tentaflow-million-{}.db", std::process::id()));
    let open = || {
        let db = Connection::open(&file).expect("a database");
        db.busy_timeout(std::time::Duration::from_secs(5)).expect("a setting");
        prepare(&db).expect("functions");
        db
    };
    let db = open();
    db.pragma_update(None, "journal_mode", "wal").expect("a setting");
    fill(&db, 1_000_000).expect("a million scans");
    // As in the program: a few readers at once, so the counts do not hold up the rows.
    let readers = [db, open(), open(), open()];
    // They keep it open; nothing is left behind when the server is stopped.
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", file.display()));
    }
    let listener = TcpListener::bind("127.0.0.1:4180").expect("port 4180");
    println!("a million scans at http://127.0.0.1:4180");
    let streams = std::sync::Mutex::new(listener.incoming());
    std::thread::scope(|all| {
        for db in readers {
            let streams = &streams;
            all.spawn(move || loop {
                let next = streams.lock().expect("a lock").next();
                match next {
                    Some(Ok(stream)) => serve(&db, stream).unwrap_or_else(|why| eprintln!("{why}")),
                    _ => return,
                }
            });
        }
    });
}
