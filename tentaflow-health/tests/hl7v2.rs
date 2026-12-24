// ===== File: tests/hl7v2.rs - messages read, checked, changed and answered =====

use serde_json::{json, Value};
use tentaflow_health::hl7v2::{
    answer, arrived, check, decode, encode, messages_of, number_to_send, refuse_unread, verdict,
    Accepted, Definitions, Kind, Letters, Message, Path, Problem, Rule, Unsendable, Verdict,
    VERSIONS,
};

/// A result of a laboratory, made up.
const RESULT: &str = concat!(
    "MSH|^~\\&|LAB|SZPITAL|REJESTR|CMC|20261223101500+0100||ORU^R01^ORU_R01|LAB-1|P|2.5.1|||||POL|UNICODE UTF-8\r",
    "PID|1||104882^^^SZPITAL&2.999.1&ISO^MR~44051401359^^^PESEL^NI||Testowa^Anna^Maria||19800314|F|||Zmyślona 4^^Gliwice^^44-100\r",
    "OBR|1||Z-7|GLU^Glukoza^L|||20261223080000\r",
    "OBX|1|NM|GLU^Glukoza^L||92.5|mg/dl|70-99|N|||F|||20261223090000\r",
    "OBX|2|TX|OPIS^Opis^L||Wynik w normie \\T\\ bez uwag\\.br\\Kontrola za rok||||||F\r",
    "ZXX|własne pole|7\r",
);

fn read(text: &str) -> Message {
    Message::read(text.as_bytes(), None).unwrap()
}

fn path(text: &str) -> Path {
    text.parse().unwrap()
}

fn problems(text: &str) -> Vec<(String, Rule)> {
    let found = check(&read(text)).into_iter();
    found.map(|problem| (problem.place, problem.rule)).collect()
}

#[test]
fn every_level_of_a_value_can_be_read() {
    let message = read(RESULT);
    for (place, value) in [
        ("MSH-1", json!("|")),
        ("MSH-2", json!("^~\\&")),
        ("MSH-9.2", json!("R01")),
        ("PID-5.1", json!("Testowa")),
        (
            "PID-3",
            json!({ "1": "104882", "4": { "1": "SZPITAL", "2": "2.999.1", "3": "ISO" }, "5": "MR" }),
        ),
        ("PID-3[2].1", json!("44051401359")),
        ("PID-3.4.2", json!("2.999.1")),
        ("PID-8", json!("F")),
        ("PID-8.1.1", json!("F")),
        (
            "OBX[2]-5",
            json!("Wynik w normie & bez uwag\nKontrola za rok"),
        ),
        ("ZXX-1", json!("własne pole")),
    ] {
        assert_eq!(message.get(&path(place)), Some(value), "{place}");
    }
    for place in [
        "PID-4", "PID-5.9", "PID-99", "PID[2]-5", "OBX[3]-5", "PID-3[3]", "PV1-2",
    ] {
        assert_eq!(message.get(&path(place)), None, "{place}");
    }
    // Signs with nothing between them are no value, and one component may have parts too.
    let odd = read("MSH|^~\\&|A\rNTE|&^&|a&b\r");
    assert_eq!(odd.get(&path("NTE-1")), None);
    assert_eq!(
        odd.get(&path("NTE-2")),
        Some(json!({ "1": { "1": "a", "2": "b" } }))
    );
    // Asked for all of them, one entry for a segment, so the two lists go together.
    for (place, values) in [
        ("PID-3[*].1", json!(["104882", "44051401359"])),
        ("OBX[*]-3.1", json!(["GLU", "OPIS"])),
        ("OBX[*]-6", json!(["mg/dl", null])),
        ("OBX[2]-3[*].1", json!(["OPIS"])),
        ("PID-4[*]", json!([])),
        ("AL1[*]-3", json!([])),
        ("MSH[*]-2", json!(["^~\\&"])),
    ] {
        assert_eq!(message.get(&path(place)), Some(values), "{place}");
    }
    assert_eq!(message.text("PID-3"), "104882");
}

#[test]
fn an_untouched_message_goes_on_as_it_came() {
    assert_eq!(read(RESULT).write(), RESULT);
    // Only the ends of the segments are made the same.
    let other_ends = RESULT.replace('\r', "\r\n");
    assert_eq!(read(&other_ends).write(), RESULT);
    // Signs of its own, a sequence nobody here knows and a deleted value.
    let odd = "MSH#$%@*#A\rPID#1##x@Z9@y##\"\"#a*b$$c\r";
    assert_eq!(read(odd).write(), odd);
}

#[test]
fn a_changed_value_changes_nothing_else() {
    let mut message = read(RESULT);
    let mut set = |place: &str, value: Value| message.set(&path(place), &value).unwrap();
    set("PID-5.1", json!("Nowak|Test"));
    set("PID-3[2]", Value::Null);
    set("PID-3[3].4.2", json!("2.999.2"));
    set("PID-8", json!("U"));
    set(
        "PID-11",
        json!([{ "1": { "1": "Krótka & Długa 1" }, "3": "Łódź" }, "druga"]),
    );
    set("OBX[2]-5", json!("a\nb"));
    set("OBX[3]-1", json!(3));
    set("NTE-3", json!("uwaga"));
    let expected = RESULT
        .replace("Testowa^Anna^Maria", "Nowak\\F\\Test^Anna^Maria")
        .replace("~44051401359^^^PESEL^NI", "~~^^^&2.999.2")
        .replace(
            "|F|||Zmyślona 4^^Gliwice^^44-100",
            "|U|||Krótka \\T\\ Długa 1^^Łódź~druga",
        )
        .replace(
            "Wynik w normie \\T\\ bez uwag\\.br\\Kontrola za rok",
            "a\\.br\\b",
        )
        .replace("ZXX|", "OBX|3\rZXX|")
        + "NTE|||uwaga\r";
    assert_eq!(message.write(), expected);

    for (place, value, rule) in [
        ("MSH-2", json!("x"), Rule::Separators),
        ("OBX[9]-1", json!("x"), Rule::SegmentMissing),
        ("MSH[2]-3", json!("x"), Rule::SegmentMissing),
        ("PID-5.1.1", json!({ "1": "x" }), Rule::Format),
        ("PID-5.1", json!(["x"]), Rule::Format),
        ("PID-5", json!({ "nazwisko": "x" }), Rule::Format),
        ("OBX[*]-1", json!("x"), Rule::Format),
        ("PID-3[*].1", json!("x"), Rule::Format),
    ] {
        let before = message.write();
        let refused = message.set(&path(place), &value);
        assert_eq!(refused, Err(Problem::new(place, rule)));
        assert_eq!(message.write(), before, "{place}");
    }
}

#[test]
fn a_message_is_made_from_nothing() {
    let kind = Kind {
        code: "ORU",
        event: "R01",
        structure: "ORU_R01",
    };
    let mut message = Message::new("2.7", kind, "20261223101500", "TF-1").unwrap();
    for (place, value) in [
        ("PID-3", json!({ "1": "104882", "5": "MR" })),
        ("PID-5", json!({ "1": "Testowa", "2": "Anna", "7": "L" })),
        ("OBR-1", json!(1)),
        ("OBR-4", json!({ "1": "GLU" })),
    ] {
        message.set(&path(place), &value).unwrap();
    }
    for (at, value) in [92.5, 101.0].into_iter().enumerate() {
        let number = message.add("OBX").unwrap();
        assert_eq!(number, at + 1);
        let row = [
            ("1", json!(number)),
            ("2", json!("NM")),
            ("3.1", json!("GLU")),
            ("5", json!(value)),
            ("11", json!("F")),
        ];
        for (field, value) in row {
            message
                .set(&path(&format!("OBX[{number}]-{field}")), &value)
                .unwrap();
        }
    }
    let expected = "MSH|^~\\&#|||||20261223101500||ORU^R01^ORU_R01|TF-1|P|2.7||||||UNICODE UTF-8\r\
        PID|||104882^^^^MR||Testowa^Anna^^^^^L\rOBR|1|||GLU\r\
        OBX|1|NM|GLU||92.5||||||F\rOBX|2|NM|GLU||101.0||||||F\r";
    assert_eq!(message.write(), expected);
    assert_eq!(check(&message), []);
}

#[test]
fn letters_are_those_msh_18_names() {
    let text = RESULT.replace("UNICODE UTF-8", "8859/2");
    let latin = Letters::named("8859/2").unwrap();
    let sent = latin.write(&text).unwrap();
    assert!(sent.len() < text.len(), "a letter is one byte");
    let mut message = Message::read(&sent, None).unwrap();
    assert_eq!(message.text("PID-11.1"), "Zmyślona 4");
    assert_eq!(message.encode().unwrap(), sent);
    // A letter the receiver would get as something else is not sent at all.
    message.set(&path("PID-5.2"), &json!("Анна")).unwrap();
    assert_eq!(message.encode(), Err(Problem::new("MSH-18", Rule::Letters)));

    // Nothing is said and the letters are there: UTF-8 when it is that, the set the
    // administrator gave for this sender, or a refusal. Never a guess.
    let short = "MSH|^~\\&|LAB||||||ADT^A01|1|P|2.5.1\rPID|||1||Żak\r";
    assert_eq!(read(short).text("PID-5.1"), "Żak");
    let short = Letters::named("windows-1250")
        .unwrap()
        .write(short)
        .unwrap();
    assert_eq!(
        Message::read(&short, None),
        Err(Problem::new("MSH-18", Rule::Letters))
    );
    let known = Message::read(&short, Letters::named("windows-1250")).unwrap();
    assert_eq!(known.text("PID-5.1"), "Żak");
    assert_eq!(known.encode().unwrap(), short);
    for name in ["ISO IR87", "UNICODE UTF-16", "nieznany"] {
        let text = RESULT.replace("UNICODE UTF-8", name);
        let refused = Message::read(text.as_bytes(), None);
        assert_eq!(
            refused,
            Err(Problem::new("MSH-18", Rule::CharacterSet)),
            "{name}"
        );
    }
}

#[test]
fn a_text_goes_out_in_the_letters_it_names() {
    let text = RESULT.replace("UNICODE UTF-8", "8859/2");
    let message = Message::read_text(&text).unwrap();
    assert_eq!(message.text("PID-11.1"), "Zmyślona 4");
    let latin = Letters::named("8859/2").unwrap();
    assert_eq!(message.encode().unwrap(), latin.write(&text).unwrap());
    // Nothing is said: ASCII, or UTF-8 when it is not enough.
    for text in [
        "MSH|^~\\&|LAB\rPID|||1||Nowak\r",
        "MSH|^~\\&|LAB\rPID|||1||Żak\r",
    ] {
        let message = Message::read_text(text).unwrap();
        assert_eq!(message.encode().unwrap(), text.as_bytes());
    }
    let unknown = RESULT.replace("UNICODE UTF-8", "ISO IR87");
    let refused = Message::read_text(&unknown).unwrap_err();
    assert_eq!(refused, Problem::new("MSH-18", Rule::CharacterSet));
}

#[test]
fn an_event_names_the_structure_of_its_messages() {
    let structure =
        |version: &str, code: &str, event: &str| Definitions::of(version)?.structure(code, event);
    for (version, code, event, name) in [
        ("2.5.1", "ORU", "R01", "ORU_R01"),
        ("2.5.1", "ADT", "A08", "ADT_A01"),
        ("2.6", "ADT", "A47", "ADT_A30"),
        ("2.7", "ADT", "A47", "ADT_A44"),
        ("2.7", "ACK", "A01", "ACK"),
    ] {
        assert_eq!(
            structure(version, code, event),
            Some(name),
            "{code}^{event}"
        );
    }
    assert_eq!(structure("2.7", "ADT", "Z01"), None);
    // Many systems name only the event; the message is checked all the same.
    let short = RESULT.replace("ORU^R01^ORU_R01", "ORU^R01");
    assert_eq!(problems(&short), []);
    let short = short.replace("OBR|1|", "ORC|1|");
    assert_eq!(problems(&short)[0], ("OBR".into(), Rule::SegmentMissing));
}

#[test]
fn what_is_no_message_is_refused_without_its_content() {
    let many = format!("MSH|^~\\&|{}\r", "|".repeat(1_100_000));
    for (text, place, rule) in [
        ("", "", Rule::NotAMessage),
        ("PID|1||tajne\r", "", Rule::NotAMessage),
        ("MSH", "MSH-2", Rule::Separators),
        ("MSH|", "MSH-2", Rule::Separators),
        ("MSH|^^\\&|A\r", "MSH-2", Rule::Separators),
        ("MSH|^~\\&#!|A\r", "MSH-2", Rule::Separators),
        ("MSH|^~\\&|A\rtajne\r", "#2", Rule::Segment),
        ("MSH|^~\\&|A\rPI|tajne\r", "#2", Rule::Segment),
        ("MSH|^~\\&|A\rżó|tajne\r", "#2", Rule::Segment),
        (&many, "", Rule::TooLarge),
    ] {
        let refused = Message::read(text.as_bytes(), None).unwrap_err();
        assert_eq!(
            (refused.place.as_str(), refused.rule),
            (place, rule),
            "{:.40}",
            text
        );
        assert!(!refused.to_string().contains("tajne"));
    }
}

#[test]
fn a_message_is_checked_against_its_own_version() {
    assert_eq!(problems(RESULT), []);
    let broken = RESULT
        .replace("|ORU^R01^ORU_R01|LAB-1|", "|ORU^R01^ORU_R01||")
        .replace("||Testowa^Anna^Maria||19800314|", "||||19800231|")
        .replace(
            "OBR|1||Z-7|GLU^Glukoza^L|||20261223080000\r",
            "PV1|1|I\rPV1|2|I\rMSA|AA|1\r",
        )
        .replace("92.5", "około 92")
        .replace(
            "|N|||F|||20261223090000",
            "|N|||?|||202612230960|||||||||||||x",
        );
    assert_eq!(
        problems(&broken),
        [
            ("PV1[2]".into(), Rule::SegmentRepeats),
            ("MSA".into(), Rule::SegmentOutOfPlace),
            ("OBR".into(), Rule::SegmentMissing),
            ("MSH-10".into(), Rule::ValueMissing),
            ("PID-5".into(), Rule::ValueMissing),
            ("PID-7.1".into(), Rule::Format),
            ("OBX-5".into(), Rule::Format),
            ("OBX-11".into(), Rule::Code),
            ("OBX-14.1".into(), Rule::Format),
            ("OBX-27".into(), Rule::ValueUnknown),
        ]
    );
    // PID-2 is there in 2.5.1 and withdrawn in 2.7, where PID-8 has parts.
    let newer = RESULT
        .replace("|2.5.1|", "|2.7|")
        .replace("PID|1||", "PID|1|7|");
    let found = problems(&newer);
    assert_eq!(found, [("PID-2".into(), Rule::ValueWithdrawn)]);
    let older = RESULT
        .replace("|2.5.1|", "|2.6|")
        .replace("PID|1||", "PID|1|7|");
    assert_eq!(problems(&older), []);
    assert_eq!(
        problems(&RESULT.replace("|2.5.1|", "|2.1|")),
        [("MSH-12".into(), Rule::Version)]
    );
    assert_eq!(
        problems("MSH|^~\\&|||||20261223||ZZZ^Z01^ZZZ_Z01|1|P|2.6\r"),
        [
            ("MSH-9".into(), Rule::Structure),
            ("MSH-9.1".into(), Rule::Code),
            ("MSH-9.2".into(), Rule::Code),
            ("MSH-9.3".into(), Rule::Code)
        ]
    );
}

#[test]
fn a_file_may_hold_a_batch() {
    let batch = format!(
        "FHS|^~\\&|A\rBHS|^~\\&|A\r{RESULT}{RESULT}BTS|2\rBHS|^~\\&|B\r{RESULT}BTS|1\rFTS|2\r"
    );
    assert_eq!(messages_of(&batch), [RESULT, RESULT, RESULT]);
    assert_eq!(messages_of(RESULT), [RESULT]);
    let latin = Letters::named("8859/2").unwrap();
    let batch = batch.replace("UNICODE UTF-8", "8859/2");
    let bytes = encode(&batch).unwrap();
    assert_eq!(bytes, latin.write(&batch).unwrap());
    assert_eq!(decode(&bytes, None).unwrap(), (batch, latin));
    assert_eq!(encode("nothing").unwrap_err().rule, Rule::NotAMessage);
    assert!(messages_of("nothing").is_empty());
}

#[test]
fn an_answer_goes_back_to_the_sender_and_names_no_value() {
    let message = read(RESULT);
    let taken = answer(&message, Accepted::Taken, &[], "20261223101501", "TF-9").unwrap();
    let header = "MSH|^~\\&|REJESTR|CMC|LAB|SZPITAL|20261223101501||ACK^R01^ACK|TF-9|P|2.5.1||||||UNICODE UTF-8\r";
    assert_eq!(taken.write(), format!("{header}MSA|AA|LAB-1\r"));
    assert_eq!(check(&taken), []);

    let broken = read(
        &RESULT
            .replace("92.5", "tajne")
            .replace("Testowa^Anna^Maria", ""),
    );
    let wrong = answer(
        &broken,
        Accepted::Wrong,
        &check(&broken),
        "20261223101501",
        "TF-9",
    )
    .unwrap();
    assert_eq!(
        wrong.write(),
        format!(
            "{header}MSA|AE|LAB-1\r\
             ERR||PID^1^5^1|101^Required field missing^HL70357|E||||a required value is missing\r\
             ERR||OBX^1^5^1|102^Data type error^HL70357|E||||the value is not written as its type says\r"
        )
    );
    assert_eq!(check(&wrong), []);

    // The newer way, asked for in MSH-15, and a version without ERR as it is today.
    let newer = read(&RESULT.replace("|2.5.1|||||", "|2.5.1|||AL|NE|"));
    let refused = answer(&newer, Accepted::NotNow, &[], "20261223101501", "TF-9").unwrap();
    assert_eq!(refused.text("MSA-1"), "CR");
    let older = read(&RESULT.replace("|2.5.1|", "|2.3|"));
    let wrong = answer(
        &older,
        Accepted::Wrong,
        &[Problem::new("PID-5", Rule::ValueMissing)],
        "1",
        "2",
    );
    assert!(wrong
        .unwrap()
        .write()
        .ends_with("MSA|AE|LAB-1|a required value is missing: PID-5\r"));

    let unread = Message::read(b"to nie jest wiadomosc", None).unwrap_err();
    let refused = refuse_unread(&unread, "20261223101501", "TF-9")
        .unwrap()
        .write();
    assert!(refused.contains("\rMSA|AR|\rERR|||207^Application internal error^HL70357|E||||the message does not begin with MSH\r"), "{refused}");
}

const NOW: &str = "20261223101501";

fn answered(reply: Option<Vec<u8>>) -> Message {
    Message::read(&reply.expect("the sender waits for an answer"), None).unwrap()
}

#[test]
fn a_message_is_taken_as_it_came_or_with_its_letters_named() {
    let taken = arrived(RESULT.as_bytes(), None, true).unwrap();
    assert_eq!(taken.payload, RESULT.as_bytes());
    assert_eq!(taken.sender(), "LAB|SZPITAL");
    let answer = answered(taken.reply(Accepted::Taken, NOW, "TF-9"));
    assert_eq!(
        (answer.text("MSA-1"), answer.text("MSA-2")),
        ("AA".into(), "LAB-1".into())
    );

    let unnamed = RESULT.replace("|UNICODE UTF-8", "|");
    let (polish, _, _) = encoding_rs::ISO_8859_2.encode(&unnamed);
    let refused = arrived(&polish, None, false).unwrap_err();
    assert_eq!(refused.problems, [Problem::new("MSH-18", Rule::Letters)]);
    // The sender still learns which message it was.
    assert_eq!(answered(refused.reply(NOW, "TF-9")).text("MSA-2"), "LAB-1");
    let taken = arrived(&polish, Some("8859/2"), false).unwrap();
    let kept = Message::read(&taken.payload, None).unwrap();
    assert_eq!(kept.text("MSH-18"), "8859/2");
    assert_eq!(kept.text("PID-11.1"), "Zmyślona 4");
    // What is UTF-8 is never read as anything else.
    let taken = arrived(unnamed.as_bytes(), Some("8859/2"), false).unwrap();
    let kept = Message::read(&taken.payload, None).unwrap();
    assert_eq!(kept.text("MSH-18"), "UNICODE UTF-8");
    assert_eq!(kept.text("PID-11.1"), "Zmyślona 4");
}

#[test]
fn a_wrong_message_is_refused_with_places_and_no_values() {
    let broken = RESULT.replace("92.5", "tajne");
    assert!(arrived(broken.as_bytes(), None, false).is_ok());
    let refused = arrived(broken.as_bytes(), None, true).unwrap_err();
    let answer = answered(refused.reply(NOW, "TF-9"));
    assert_eq!(
        (answer.text("MSA-1"), answer.text("MSA-2")),
        ("AE".into(), "LAB-1".into())
    );
    assert_eq!(answer.text("ERR-2.1"), "OBX");
    assert!(!answer.write().contains("tajne"));

    // Two messages without a number could not be told apart.
    let unnumbered = RESULT.replace("|LAB-1|", "||");
    for is_checked in [false, true] {
        let refused = arrived(unnumbered.as_bytes(), None, is_checked).unwrap_err();
        assert_eq!(
            refused.problems,
            [Problem::new("MSH-10", Rule::ValueMissing)]
        );
    }

    let refused = arrived(b"GET / HTTP/1.1", None, false).unwrap_err();
    assert_eq!(answered(refused.reply(NOW, "TF-9")).text("MSA-1"), "AR");
}

#[test]
fn a_repeat_is_the_same_message_and_a_used_number_is_not() {
    let identity = |text: &str| arrived(text.as_bytes(), None, false).unwrap().identity();
    let first = identity(RESULT);
    assert_eq!(
        first,
        identity(&RESULT.replace("20261223101500", "20261223101730"))
    );
    assert_eq!(first, identity(&RESULT.replace('\r', "\r\n")));
    assert_ne!(first, identity(&RESULT.replace("LAB-1", "LAB-2")));
    assert_ne!(first, identity(&RESULT.replace("92.5", "180")));
    assert_ne!(first, identity(&RESULT.replace("|LAB|", "|LAB2|")));
}

#[test]
fn a_sender_gets_only_the_answers_it_asks_for() {
    let replies = |asked: &str| {
        let text = RESULT.replace("|2.5.1|||||", &format!("|2.5.1|||{asked}||"));
        let message = arrived(text.as_bytes(), None, false).unwrap();
        [Accepted::Taken, Accepted::Wrong, Accepted::NotNow].map(|accepted| {
            let reply = message.reply(accepted, NOW, "TF-9");
            reply.map(|reply| Message::read(&reply, None).unwrap().text("MSA-1"))
        })
    };
    let some = |code: &str| Some(code.to_string());
    assert_eq!(replies(""), [some("AA"), some("AE"), some("AR")]);
    assert_eq!(replies("AL"), [some("CA"), some("CE"), some("CR")]);
    assert_eq!(replies("ER"), [None, some("CE"), some("CR")]);
    assert_eq!(replies("SU"), [some("CA"), None, None]);
    assert_eq!(replies("NE"), [None, None, None]);
}

#[test]
fn a_message_to_send_needs_a_number_and_an_answer_in_every_case() {
    assert_eq!(number_to_send(RESULT.as_bytes()), Ok("LAB-1".to_string()));
    let missing = Problem::new("MSH-10", Rule::ValueMissing);
    assert_eq!(
        number_to_send(RESULT.replace("|LAB-1|", "||").as_bytes()),
        Err(Unsendable::Wrong(missing))
    );
    for asked in ["NE", "ER", "SU"] {
        let text = RESULT.replace("|2.5.1|||||", &format!("|2.5.1|||{asked}||"));
        assert_eq!(
            number_to_send(text.as_bytes()),
            Err(Unsendable::Unanswered),
            "{asked}"
        );
    }
}

#[test]
fn an_answer_is_read_for_its_message_and_without_its_words() {
    let said = |rest: &str| {
        let answer = format!("MSH|^~\\&|REJESTR|CMC|LAB|SZPITAL|||ACK|7|P|2.5.1\r{rest}\r");
        verdict(answer.as_bytes(), "LAB-1")
    };
    assert_eq!(said("MSA|AA|LAB-1"), Some(Verdict::Taken));
    assert_eq!(said("MSA|CA|LAB-1"), Some(Verdict::Taken));
    assert_eq!(said("MSA|AA|LAB-2"), None);
    assert_eq!(said("MSA|AA|"), None);
    assert_eq!(said("PID|1"), None);
    assert_eq!(verdict(b"HTTP/1.1 400", "LAB-1"), None);
    // The words after the codes may quote the patient.
    let wrong = said("MSA|AE|LAB-1|Jan Kowalski\rERR||PID^1^5|101^Kowalski^HL70357|E||||Kowalski");
    assert_eq!(wrong, Some(Verdict::Wrong("AE, 101 at PID[1]-5".into())));
    assert_eq!(said("MSA|AR|"), Some(Verdict::NotNow("AR".into())));
    // This version it will never take, however often it is asked.
    let version = said("MSA|AR|LAB-1\rERR|||203^Unsupported version id^HL70357|E");
    assert_eq!(version, Some(Verdict::Wrong("AR, 203".into())));
    assert_eq!(
        said("MSA|AE|LAB-1||||101"),
        Some(Verdict::Wrong("AE, 101".into()))
    );
}

#[test]
fn all_three_versions_are_in_the_program() {
    for version in VERSIONS {
        let definitions = Definitions::of(version).unwrap();
        for name in [
            "MSH", "PID", "PV1", "OBR", "OBX", "AL1", "IAM", "MSA", "ERR",
        ] {
            assert!(definitions.segments.contains_key(name), "{version} {name}");
        }
        assert!(definitions.messages.contains_key("ADT_A01"));
    }
    assert!(Definitions::of("2.4").is_none());
}
