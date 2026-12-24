// ===== File: hl7v2/answer.rs - what a receiver answers =====
//
// In the usual way one answer says the message is taken. A sender that fills MSH-15
// asks in the newer way, with separate answers for the taking and for the work done;
// this program gives the first of them.

use super::path::Path;
use super::problem::Problem;
use super::value::Kind;
use super::{Message, Segment};

/// The version whose answers carry ERR segments one can read by a machine.
const NAMES_PROBLEMS_SINCE: &str = "2.5";
const MOST_PROBLEMS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accepted {
    Taken,
    /// The message is wrong; sending the same again changes nothing.
    Wrong,
    /// The message may be right, but it cannot be taken now.
    NotNow,
}

/// The answer to a message. `now` is a time of the standard, `id` a name of the answer.
pub fn answer(
    message: &Message,
    accepted: Accepted,
    problems: &[Problem],
    now: &str,
    id: &str,
) -> Result<Message, Problem> {
    let asks_newer = !message.text("MSH-15").is_empty();
    let code = match (accepted, asks_newer) {
        (Accepted::Taken, false) => "AA",
        (Accepted::Wrong, false) => "AE",
        (Accepted::NotNow, false) => "AR",
        (Accepted::Taken, true) => "CA",
        (Accepted::Wrong, true) => "CE",
        (Accepted::NotNow, true) => "CR",
    };
    let version = message.text("MSH-12");
    let event = message.text("MSH-9.2");
    let kind = Kind {
        code: "ACK",
        event: &event,
        structure: "ACK",
    };
    let mut answer = Message::new(&version, kind, now, id)?;
    // The sender reads its own signs and letters for certain.
    let asked = &message.segments[0].fields;
    let raw = |field: usize| asked.get(field - 1).cloned().unwrap_or_default();
    answer.separators = message.separators;
    answer.letters = message.letters;
    let header = &mut answer.segments[0].fields;
    // Who sent it is who gets the answer.
    for (field, from) in [
        (1, 1),
        (2, 2),
        (3, 5),
        (4, 6),
        (5, 3),
        (6, 4),
        (11, 11),
        (18, 18),
    ] {
        header[field - 1] = raw(from);
    }
    header[8] = [kind.code, &event, kind.structure].join(&message.separators.component.to_string());
    answer.segments.push(Segment {
        name: "MSA".to_string(),
        fields: vec![code.to_string(), raw(10)],
    });
    describe(&mut answer, &version, problems)?;
    Ok(answer)
}

/// The answer to bytes that are no message this program can read.
pub fn refuse_unread(problem: &Problem, now: &str, id: &str) -> Result<Message, Problem> {
    let version = "2.5.1";
    let kind = Kind {
        code: "ACK",
        event: "",
        structure: "ACK",
    };
    let mut answer = Message::new(version, kind, now, id)?;
    answer.segments.push(Segment {
        name: "MSA".to_string(),
        fields: vec!["AR".to_string(), String::new()],
    });
    describe(&mut answer, version, std::slice::from_ref(problem))?;
    Ok(answer)
}

fn describe(answer: &mut Message, version: &str, problems: &[Problem]) -> Result<(), Problem> {
    if version < NAMES_PROBLEMS_SINCE {
        let Some(problem) = problems.first() else {
            return Ok(());
        };
        let text = super::text::escape(&problem.to_string(), &answer.separators)?;
        if let Some(segment) = answer.segments.last_mut() {
            segment.fields.push(text);
        }
        return Ok(());
    }
    for problem in problems.iter().take(MOST_PROBLEMS) {
        let separator = answer.separators.component.to_string();
        let (code, meaning) = problem.rule.hl7_code();
        let severity = if problem.rule.is_a_remark() { "W" } else { "E" };
        answer.segments.push(Segment {
            name: "ERR".to_string(),
            fields: vec![
                String::new(),
                location(&problem.place, &separator),
                [code, meaning, "HL70357"].join(&separator),
                severity.to_string(),
                String::new(),
                String::new(),
                String::new(),
                super::text::escape(problem.rule.says(), &answer.separators)?,
            ],
        });
    }
    Ok(())
}

/// A place the way ERR-2 says it, by parts.
fn location(place: &str, separator: &str) -> String {
    let parts = match place.parse::<Path>() {
        Ok(path) => vec![
            Some(path.segment),
            Some(path.occurrence.only().unwrap_or(1).to_string()),
            Some(path.field.to_string()),
            Some(path.repetition.only().unwrap_or(1).to_string()),
            path.component.map(|at| at.to_string()),
            path.subcomponent.map(|at| at.to_string()),
        ],
        // `OBX[2]`, a whole segment. A number alone names none.
        Err(_) if place.starts_with('#') || place.is_empty() => Vec::new(),
        Err(_) => {
            let (name, number) = place.split_once('[').unwrap_or((place, "1"));
            vec![
                Some(name.to_string()),
                Some(number.trim_end_matches(']').to_string()),
            ]
        }
    };
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    parts.join(separator)
}
