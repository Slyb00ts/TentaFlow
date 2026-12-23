//! The import end to end on a real database: parse, plan, the operations it
//! answers with, export, and the round trip between them.

use super::report::{IssueKind, Report};
use super::*;
use crate::services::org;
use crate::services::org_structure::tests::{day, today, Fixture, ORG};
use crate::services::org_structure::types::*;
use crate::services::org_structure::{self as svc};

const HEADER: &str = "kod jednostki;nazwa jednostki;kod nadrzędnej;typ;kod stanowiska;stanowisko;\
sztabowe;kierownik jednostki;stanowisko główne;login/e-mail osoby;część etatu;\
przełożony (kod stanowiska);zastępca kierownika (kolejność);od kiedy";

/// One row of the test file, by column; an unset field is an empty cell.
#[derive(Default, Clone)]
struct R<'a> {
    unit: &'a str,
    name: &'a str,
    parent: &'a str,
    kind: &'a str,
    pos: &'a str,
    title: &'a str,
    staff: &'a str,
    head: &'a str,
    primary: &'a str,
    person: &'a str,
    share: &'a str,
    manager: &'a str,
    deputy: &'a str,
    from: &'a str,
}

fn line(r: &R) -> String {
    [
        r.unit, r.name, r.parent, r.kind, r.pos, r.title, r.staff, r.head, r.primary, r.person,
        r.share, r.manager, r.deputy, r.from,
    ]
    .join(";")
}

fn csv(rows: &[R]) -> Vec<u8> {
    let mut text = String::from(HEADER);
    for row in rows {
        text.push('\n');
        text.push_str(&line(row));
    }
    text.into_bytes()
}

fn member(f: &Fixture, login: &str, name: &str) -> String {
    let id = crate::db::repository::create_user_account(
        &f.pool,
        login,
        "hash",
        name,
        &format!("{login}@firma.pl"),
    )
    .unwrap();
    let role_id: String = f
        .pool
        .read()
        .unwrap()
        .query_row("SELECT role_id FROM roles LIMIT 1", [], |r| r.get(0))
        .unwrap();
    org::add_membership(&f.pool, ORG, &id, &role_id, "test").unwrap();
    id
}

fn request<'a>(bytes: &'a [u8], mode: Mode) -> ImportRequest<'a> {
    ImportRequest {
        format: FileFormat::Csv,
        bytes,
        mode,
        as_of: None,
        resolutions: &[],
    }
}

/// Runs the file and saves the operations it is answered with.
fn load(f: &Fixture, bytes: &[u8], mode: Mode) -> Report {
    let report = run(&f.pool, &f.ctx(), &request(bytes, mode)).unwrap();
    let failures = repo::run_batch(
        &f.pool,
        &f.ctx(),
        "batch",
        true,
        repo::BatchMode {
            backdating_checked: false,
        },
        |s| {
            let executed = super::apply::execute(s, &report.ops)?;
            s.record_summary("org.structure.batch", format!("org:{ORG}"), json!({}));
            Ok(BatchOutcome {
                keep: executed.failures.is_empty(),
                value: executed.failures,
            })
        },
    )
    .unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    report
}

fn apply(f: &Fixture, bytes: &[u8]) -> Report {
    load(f, bytes, Mode::Upsert)
}

fn kinds(issues: &[report::Issue]) -> Vec<(u32, IssueKind)> {
    issues.iter().map(|i| (i.row, i.kind)).collect()
}

fn units(f: &Fixture) -> Vec<Unit> {
    svc::list_units_at(&f.pool, ORG, today()).unwrap()
}

/// A small company: IT with a head, a deputy and a developer, and a Dev team
/// under it with a lead.
fn company() -> Vec<R<'static>> {
    vec![
        R {
            unit: "IT",
            name: "Dział IT",
            pos: "IT-DIR",
            title: "Dyrektor",
            head: "tak",
            person: "anna",
            ..R::default()
        },
        R {
            unit: "IT",
            pos: "IT-DEP",
            title: "Zastępca",
            manager: "IT-DIR",
            deputy: "1",
            person: "bartek",
            ..R::default()
        },
        R {
            unit: "DEV",
            name: "Zespół Dev",
            parent: "IT",
            pos: "DEV-LEAD",
            title: "Kierownik zespołu",
            head: "tak",
            manager: "IT-DIR",
            person: "celina",
            share: "0,5",
            ..R::default()
        },
        R {
            unit: "DEV",
            pos: "DEV-1",
            title: "Developer",
            manager: "DEV-LEAD",
            ..R::default()
        },
        R {
            unit: "DEV",
            pos: "DEV-2",
            title: "Developer",
            manager: "DEV-LEAD",
            person: "darek",
            ..R::default()
        },
    ]
}

fn people(f: &Fixture) {
    for (login, name) in [
        ("anna", "Anna Nowak"),
        ("bartek", "Bartek Kowal"),
        ("celina", "Celina Wiśniewska"),
        ("darek", "Darek Zając"),
    ] {
        member(f, login, name);
    }
}

// ---------------------------------------------------------------------------
// Replace
// ---------------------------------------------------------------------------

fn replace(f: &Fixture, rows: &[R]) -> Report {
    load(f, &csv(rows), Mode::Replace)
}

#[test]
fn a_replace_that_matches_nothing_is_refused_instead_of_ending_everything() {
    let f = Fixture::new();
    people(&f);
    apply(&f, &csv(&company()));
    let other = [R {
        unit: "X",
        name: "Inna firma",
        pos: "X-1",
        title: "Prezes",
        head: "tak",
        ..R::default()
    }];

    let report = replace(&f, &other);

    assert_eq!(
        kinds(&report.errors),
        [(0, IssueKind::ReplaceMatchesNothing)]
    );
    assert_eq!(units(&f).len(), 2);
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

fn export(f: &Fixture, format: FileFormat, include_contact: bool) -> export::ExportFile {
    export::export_structure(
        &f.pool,
        ORG,
        format,
        None,
        None,
        include_contact,
        columns::HeaderLanguage::Polish,
    )
    .unwrap()
}

#[test]
fn a_member_who_is_not_an_administrator_gets_no_logins_and_no_emails() {
    let f = Fixture::new();
    people(&f);
    apply(&f, &csv(&company()));

    let admin_text = String::from_utf8(export(&f, FileFormat::Csv, true).bytes).unwrap();
    let member_text = String::from_utf8(export(&f, FileFormat::Csv, false).bytes).unwrap();
    let header = |text: &str| {
        text.trim_start_matches('\u{feff}')
            .lines()
            .next()
            .unwrap()
            .to_string()
    };
    assert!(
        header(&admin_text).contains("login/e-mail osoby")
            && header(&admin_text).contains(";e-mail;")
    );
    assert!(
        !header(&member_text).contains("login")
            && !header(&member_text).split(';').any(|h| h == "e-mail")
    );
    assert!(admin_text.contains("anna@firma.pl") && admin_text.contains(";anna;"));
    assert!(!member_text.contains("anna@firma.pl"), "no address");
    assert!(!member_text.contains(";anna;"), "no login");
    assert!(
        member_text.contains("Anna Nowak"),
        "the name is what the tree already shows"
    );

    let xlsx = export(&f, FileFormat::Xlsx, false);
    let table = parse::read(FileFormat::Xlsx, &xlsx.bytes).unwrap();
    assert!(
        !table
            .headers
            .iter()
            .any(|h| h.contains("login") || h == "e-mail"),
        "{:?}",
        table.headers
    );
}

#[test]
fn a_name_that_looks_like_a_formula_is_written_inert_and_read_back_as_typed() {
    let f = Fixture::new();
    let unit = f.unit("=HYPERLINK(\"http://x\")", None);
    let boss = f.position(&unit, "-Szef", None);
    svc::set_head(
        &f.pool,
        &f.ctx(),
        &unit.unit_id,
        Some(&boss.position_id),
        day(0),
    )
    .unwrap();

    let file = export(&f, FileFormat::Csv, true);
    let text = String::from_utf8(file.bytes.clone()).unwrap();
    assert!(
        text.contains("'=HYPERLINK") && text.contains("'-Szef"),
        "{text}"
    );

    let report = apply(&f, &file.bytes);
    assert_eq!(
        report.counts.unchanged, report.counts.rows,
        "{:?} {:?}",
        report.rows, report.errors
    );
    assert_eq!(units(&f)[0].name, "=HYPERLINK(\"http://x\")");
}

// ---------------------------------------------------------------------------
// Hostile and awkward files
// ---------------------------------------------------------------------------

fn xlsx_from_sheet_xml(sheet_xml: &str) -> Vec<u8> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for (name, body) in [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
    ] {
        writer.start_file(name, options).unwrap();
        writer.write_all(body.as_bytes()).unwrap();
    }
    writer
        .start_file("xl/worksheets/sheet1.xml", options)
        .unwrap();
    writer.write_all(sheet_xml.as_bytes()).unwrap();
    writer.finish().unwrap().into_inner()
}

const SHEET_HEAD: &str = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>kod jednostki</t></is></c><c r="B1" t="inlineStr"><is><t>nazwa jednostki</t></is></c></row>"#;

fn xlsx_error(f: &Fixture, bytes: &[u8]) -> Option<&'static str> {
    let report = run(
        &f.pool,
        &f.ctx(),
        &ImportRequest {
            format: FileFormat::Xlsx,
            ..request(bytes, Mode::Upsert)
        },
    )
    .unwrap();
    report.file_error.as_ref().map(FileError::code)
}

#[test]
fn a_workbook_with_one_cell_in_the_far_corner_is_refused_before_anything_is_allocated() {
    let f = Fixture::new();
    let sheet = format!(
        r#"{SHEET_HEAD}<row r="1048576"><c r="XFD1048576" t="inlineStr"><is><t>z</t></is></c></row></sheetData></worksheet>"#
    );
    assert_eq!(
        xlsx_error(&f, &xlsx_from_sheet_xml(&sheet)),
        Some("sheet_too_large")
    );
    // Too many columns on a row that is otherwise near the top.
    let wide = format!(
        r#"{SHEET_HEAD}<row r="2"><c r="CZ2" t="inlineStr"><is><t>z</t></is></c></row></sheetData></worksheet>"#
    );
    assert_eq!(
        xlsx_error(&f, &xlsx_from_sheet_xml(&wide)),
        Some("sheet_too_large")
    );
}

#[test]
fn a_workbook_that_inflates_past_the_cap_is_refused_by_what_comes_out_not_what_it_declares() {
    let f = Fixture::new();
    // ~40 MiB of spaces deflates to a few KB.
    let padding = " ".repeat(40 << 20);
    let bomb = xlsx_from_sheet_xml(&format!("{SHEET_HEAD}</sheetData></worksheet>{padding}"));
    assert!(
        bomb.len() < MAX_FILE_BYTES,
        "the bomb itself is small: {}",
        bomb.len()
    );
    assert_eq!(xlsx_error(&f, &bomb), Some("file_expands_too_large"));

    // The same file with the size in the archive's directory falsified to 1000.
    let mut lying = bomb.clone();
    let mut at = 0;
    while let Some(found) = lying[at..].windows(4).position(|w| w == b"PK\x01\x02") {
        let header = at + found;
        let name_len = u16::from_le_bytes([lying[header + 28], lying[header + 29]]) as usize;
        if &lying[header + 46..header + 46 + name_len] == b"xl/worksheets/sheet1.xml" {
            lying[header + 24..header + 28].copy_from_slice(&1000u32.to_le_bytes());
        }
        at = header + 4;
    }
    assert!(
        matches!(
            xlsx_error(&f, &lying),
            Some("file_expands_too_large" | "unreadable_file")
        ),
        "a lying directory is refused, never inflated"
    );
}

#[test]
fn a_new_organization_gets_the_unit_types_its_file_names_and_a_typo_is_not_a_new_type() {
    let f = Fixture::new();
    people(&f);
    let mut rows = company();
    rows[0].kind = "Dział";
    rows[2].kind = "Zespół";
    let report = apply(&f, &csv(&rows));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let types: Vec<String> = svc::list_unit_types(&f.pool, ORG)
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(types.len(), 2, "{types:?}");

    rows[2].kind = "Zespul";
    let report = replace(&f, &rows);
    assert_eq!(kinds(&report.errors), [(4, IssueKind::UnknownUnitType)]);
}

#[test]
fn only_the_first_file_brings_days_of_the_past() {
    let f = Fixture::new();
    people(&f);
    let mut rows = company();
    for row in &mut rows {
        row.from = "2024-03-01";
    }
    let hired = |report: &Report| -> Vec<NaiveDate> {
        report
            .ops
            .iter()
            .filter_map(|op| match &op.kind {
                super::plan::OpKind::Assign { from, .. } => Some(*from),
                _ => None,
            })
            .collect()
    };
    let past = NaiveDate::from_ymd_opt(2024, 3, 1).unwrap();
    let first = run(&f.pool, &f.ctx(), &request(&csv(&rows), Mode::Upsert)).unwrap();
    assert!(first.errors.is_empty(), "{:?}", first.errors);
    assert!(hired(&first).iter().all(|day| *day == past) && !hired(&first).is_empty());

    // The row of a position somebody else takes over still carries the day of the person before.
    f.unit("Zarząd", None);
    let later = run(&f.pool, &f.ctx(), &request(&csv(&rows), Mode::Upsert)).unwrap();
    assert!(hired(&later).iter().all(|day| *day == today()) && !hired(&later).is_empty());
}
