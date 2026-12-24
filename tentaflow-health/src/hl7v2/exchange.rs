// ===== File: hl7v2/exchange.rs - a message, its answer, and what the two mean =====
//
// What the two ends of a connection decide about one message, without the connection:
// a receiver whether it can take it and what it answers, a sender what the answer says.

use super::answer::{answer, refuse_unread, Accepted};
use super::letters::Letters;
use super::problem::{Problem, Rule};
use super::{check, Message};

/// Where a header says which answers its sender wants, and in what cases.
const ANSWERS: &str = "MSH-15";
/// The reasons of table 0357 that sending the same again cannot change: a kind, a
/// processing mark or a version the receiver does not know.
const NEVER_TAKEN: [&str; 4] = ["200", "201", "202", "203"];
const MOST_REASONS: usize = 5;

/// A message a receiver may take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrived {
    pub message: Message,
    /// The bytes to keep: as they came, or with the character set named in MSH-18.
    pub payload: Vec<u8>,
}

/// A message a receiver cannot take, with everything wrong with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// The message, or as much of it as the answer needs.
    message: Option<Message>,
    pub problems: Vec<Problem>,
}

/// Reads what a connection brought. `letters` names the set of a message that says none
/// and holds more than ASCII. `is_checked`: a message that breaks the standard is refused.
pub fn arrived(
    message: &[u8],
    letters: Option<&str>,
    is_checked: bool,
) -> Result<Arrived, Refused> {
    let otherwise = letters.and_then(Letters::named);
    let mut read = Message::read(message, otherwise).map_err(|problem| Refused {
        message: header_of(message),
        problems: vec![problem],
    })?;
    let mut problems = Vec::new();
    if is_checked {
        problems = check(&read);
        problems.retain(|problem| !problem.rule.is_a_remark());
    }
    // Without its number a message sent again could not be told from a new one. The
    // check may have found the same.
    if read.text("MSH-10").is_empty() && !problems.iter().any(|found| found.place == "MSH-10") {
        problems.push(Problem::new("MSH-10", Rule::ValueMissing));
    }
    if !problems.is_empty() {
        return Err(Refused {
            message: Some(read),
            problems,
        });
    }
    let mut payload = message.to_vec();
    if read.text("MSH-18").is_empty() && read.letters() != Letters::Ascii {
        let is_unicode = read.letters() == Letters::In(encoding_rs::UTF_8);
        let name = letters.filter(|_| !is_unicode).unwrap_or("UNICODE UTF-8");
        let named = read
            .put(18, None, name)
            .and_then(|()| read.encode())
            .map_err(|problem| Refused {
                message: Some(read.clone()),
                problems: vec![problem],
            })?;
        payload = named;
    }
    Ok(Arrived {
        message: read,
        payload,
    })
}

/// The header alone: a message that cannot be read often still says who sent it and
/// under what number.
fn header_of(message: &[u8]) -> Option<Message> {
    let message = message.trim_ascii_start();
    let header = message.split(|byte| matches!(byte, b'\r' | b'\n')).next()?;
    Message::read(header, None).ok()
}

impl Arrived {
    /// Who sent it: the program and the place of MSH-3 and MSH-4.
    pub fn sender(&self) -> String {
        [self.message.text("MSH-3.1"), self.message.text("MSH-4.1")].join("|")
    }

    /// The same for a message and every repeat of it. A sender that got no answer may
    /// write a new time into the message it sends again; one that began its numbers anew
    /// uses an old number for another message, and that one is not a repeat.
    pub fn identity(&self) -> String {
        let mut message = self.message.clone();
        for field in [7, 18] {
            // A header always has room for these two, and an empty value fits any set.
            let _ = message.put(field, None, "");
        }
        message.write()
    }

    pub fn reply(&self, accepted: Accepted, now: &str, id: &str) -> Option<Vec<u8>> {
        let problems = match accepted {
            Accepted::Taken => Vec::new(),
            Accepted::Wrong => vec![Problem::new("", Rule::OwnRules)],
            Accepted::NotNow => vec![Problem::new("", Rule::NotNow)],
        };
        reply(&self.message, accepted, &problems, now, id)
    }
}

impl Refused {
    /// Nothing of the message could be read.
    pub fn whole(rule: Rule) -> Self {
        Self {
            message: None,
            problems: vec![Problem::new("", rule)],
        }
    }

    pub fn reply(&self, now: &str, id: &str) -> Option<Vec<u8>> {
        if let Some(message) = &self.message {
            return reply(message, Accepted::Wrong, &self.problems, now, id);
        }
        let answer = refuse_unread(self.problems.first()?, now, id);
        answer.and_then(|answer| answer.encode()).ok()
    }
}

/// `None` when the sender wants no answer in this case.
fn reply(
    message: &Message,
    accepted: Accepted,
    problems: &[Problem],
    now: &str,
    id: &str,
) -> Option<Vec<u8>> {
    if !is_answered(message, accepted) {
        return None;
    }
    let answer = answer(message, accepted, problems, now, id);
    answer.and_then(|answer| answer.encode()).ok()
}

fn is_answered(message: &Message, accepted: Accepted) -> bool {
    match message.text(ANSWERS).as_str() {
        "NE" => false,
        "ER" => accepted != Accepted::Taken,
        "SU" => accepted == Accepted::Taken,
        _ => true,
    }
}

/// Why a message cannot be sent over a connection that waits for an answer to each.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unsendable {
    #[error("{0}")]
    Wrong(Problem),
    #[error(
        "the message asks for no answer in some cases (MSH-15), so nobody would know it arrived"
    )]
    Unanswered,
}

/// The number the answer to a message will name it by.
pub fn number_to_send(message: &[u8]) -> Result<String, Unsendable> {
    let message = Message::read(message, None).map_err(Unsendable::Wrong)?;
    let number = message.text("MSH-10");
    if number.is_empty() {
        let missing = Problem::new("MSH-10", Rule::ValueMissing);
        return Err(Unsendable::Wrong(missing));
    }
    let is_always_answered = [Accepted::Taken, Accepted::Wrong]
        .into_iter()
        .all(|accepted| is_answered(&message, accepted));
    if !is_always_answered {
        return Err(Unsendable::Unanswered);
    }
    Ok(number)
}

/// What an answer says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Taken,
    /// Sending the same again changes nothing.
    Wrong(String),
    /// The receiver may take the message later.
    NotNow(String),
}

/// What `answer` says about the message `number`; `None` when it is no answer to it. The
/// reasons are codes and places: the words of a receiver may quote the patient.
pub fn verdict(answer: &[u8], number: &str) -> Option<Verdict> {
    let answer = Message::read(answer, None).ok()?;
    let code = answer.text("MSA-1");
    let named = answer.text("MSA-2");
    let is_taken = match code.as_str() {
        "AA" | "CA" => true,
        "AE" | "CE" | "AR" | "CR" => false,
        _ => return None,
    };
    // A receiver that could not read a message cannot say its number.
    if named != number && (is_taken || !named.is_empty()) {
        return None;
    }
    if is_taken {
        return Some(Verdict::Taken);
    }
    let reasons = reasons(&answer);
    let is_final = code.ends_with('E')
        || reasons
            .iter()
            .any(|(code, _)| NEVER_TAKEN.contains(&code.as_str()));
    let mut said = code;
    for (reason, place) in reasons {
        said.push_str(", ");
        said.push_str(&reason);
        if !place.is_empty() {
            said.push_str(" at ");
            said.push_str(&place);
        }
    }
    Some(if is_final {
        Verdict::Wrong(said)
    } else {
        Verdict::NotNow(said)
    })
}

/// Codes with places. Before version 2.5 the code stood in MSA-6 or ERR-1.
fn reasons(answer: &Message) -> Vec<(String, String)> {
    let mut reasons = Vec::new();
    for at in 1..=answer.count("ERR").min(MOST_REASONS) {
        let part = |place: &str| answer.text(&format!("ERR[{at}]-{place}"));
        let code = [part("3.1"), part("1.4.1")].into_iter().find(is_a_code);
        let Some(code) = code else {
            continue;
        };
        let numbers = [part("2.2"), part("2.3")];
        let is_a_place = super::path::is_segment_name(&part("2.1"))
            && numbers.iter().all(|number| number.parse::<u16>().is_ok());
        let place = match numbers {
            [at, field] if is_a_place => format!("{}[{at}]-{field}", part("2.1")),
            _ => String::new(),
        };
        reasons.push((code, place));
    }
    let old = answer.text("MSA-6.1");
    if reasons.is_empty() && is_a_code(&old) {
        reasons.push((old, String::new()));
    }
    reasons
}

/// Codes of table 0357 are numbers; anything else could be a word of the message.
fn is_a_code(text: &String) -> bool {
    (1..=5).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}
