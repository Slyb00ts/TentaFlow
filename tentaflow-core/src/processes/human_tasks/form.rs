// ============ File: human_tasks/form.rs - what one person may send back from a task, and the one result out of several answers ============

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tentaflow_protocol::processes::{
    ProcessFieldKind, ProcessFieldSpec, ProcessTaskAgree, ProcessTaskFieldMode,
    ProcessFileRef, ProcessTaskFormField, ProcessTaskOutcome, ProcessTaskTone, ProcessTaskWork,
};

use super::refusal::TaskRefusal;
use super::resolve::people_of;

pub(super) const MAX_TEXT_CHARS: usize = 1_000;
pub(super) const MAX_LONG_TEXT_CHARS: usize = 20_000;
pub(super) const MAX_NOTE_CHARS: usize = 4_000;
pub(super) const MAX_FIELD_PEOPLE: usize = 50;
const MAX_FIELD_FILES: usize = 20;
/// Every answer of a task together. Half of what a process may hold, so the
/// last person of a team is not refused for what the others wrote.
const MAX_ANSWERS_BYTES: usize = 128 * 1024;

/// Keys of the result that are not fields.
pub(crate) const OUTCOME_KEY: &str = "outcome";
pub(crate) const NOTE_KEY: &str = "note";

/// Who and what exists in the organization. A private simulation has no
/// organization, so it checks only the shape of such a value.
pub(crate) trait Directory {
    fn is_member(&self, user_id: &str) -> bool;
    fn is_unit(&self, unit_id: &str) -> bool;
    /// A stored file the person may name, as it was uploaded.
    fn file(&self, id: &str) -> Option<ProcessFileRef>;
    /// Whether a file can be attached at all; a trial keeps none.
    fn keeps_files(&self) -> bool {
        true
    }
}

pub(crate) struct NoDirectory;

impl Directory for NoDirectory {
    fn is_member(&self, _: &str) -> bool {
        true
    }
    fn is_unit(&self, _: &str) -> bool {
        true
    }
    fn file(&self, id: &str) -> Option<ProcessFileRef> {
        Some(ProcessFileRef { id: id.to_string(), name: id.to_string(), size: 0 })
    }
    fn keeps_files(&self) -> bool {
        false
    }
}

/// One person's checked answer. `values` holds only what they sent; an explicit
/// null is a cleared field, an absent key a field they left as it was.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Answer {
    pub values: Map<String, Value>,
    pub outcome: String,
    pub note: String,
}

impl Answer {
    /// The answer in the shape of a task result.
    pub fn outputs(&self) -> Value {
        let mut outputs = self.values.clone();
        outputs.insert(OUTCOME_KEY.into(), Value::from(self.outcome.as_str()));
        outputs.insert(NOTE_KEY.into(), Value::from(self.note.as_str()));
        Value::Object(outputs)
    }
}

pub(super) fn field<'a>(fields: &'a [ProcessFieldSpec], id: &str) -> Option<&'a ProcessFieldSpec> {
    fields.iter().find(|field| field.id == id)
}

fn is_filled(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(list) => !list.is_empty(),
        _ => true,
    }
}

/// The value as a condition compares it: the text the form shows for it.
fn as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if float.fract() == 0.0 && float.abs() < 1e15 => (float as i64).to_string(),
            _ => number.to_string(),
        },
        Value::Array(list) => list.iter().map(as_text).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

/// The one comparison every condition on a field uses. An empty field meets
/// neither the condition nor its opposite.
pub(crate) fn compares(value: Option<&Value>, equals: &str, negate: bool) -> bool {
    value.is_some_and(|value| is_filled(value) && (as_text(value) == equals) != negate)
}

/// Whether a conditional field is asked for, judged on what the person sends
/// and, for what they do not, on the case.
fn is_asked(entry: &ProcessTaskFormField, sent: &Map<String, Value>, variables: &Value) -> bool {
    let Some(when) = &entry.when else { return true };
    let value = sent.get(&when.field_id).or_else(|| variables.get(&when.field_id));
    compares(value, &when.equals, when.negate)
}

fn about(refusal: TaskRefusal, spec: &ProcessFieldSpec) -> TaskRefusal {
    refusal.with("field_id", spec.id.clone()).with("field", spec.name.clone())
}

/// Checks one answer against the task's form.
pub(crate) fn check_answer(
    work: &ProcessTaskWork,
    fields: &[ProcessFieldSpec],
    variables: &Value,
    sent: &Value,
    directory: &dyn Directory,
) -> Result<Answer, TaskRefusal> {
    let sent = sent.as_object().ok_or(TaskRefusal::invalid("task_answer_shape"))?;
    let outcome_id = sent
        .get(OUTCOME_KEY)
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(TaskRefusal::invalid("task_outcome_missing"))?;
    let outcome = work
        .outcomes
        .iter()
        .find(|outcome| outcome.id == outcome_id)
        .ok_or_else(|| TaskRefusal::invalid("task_outcome_unknown").with("outcome", outcome_id))?;
    let note = match sent.get(NOTE_KEY) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(note)) => note.trim().to_string(),
        Some(_) => return Err(TaskRefusal::invalid("task_answer_shape")),
    };
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(TaskRefusal::invalid("task_note_too_long")
            .with("limit", MAX_NOTE_CHARS.to_string()));
    }
    if outcome.requires_note && note.is_empty() {
        return Err(TaskRefusal::invalid("task_note_missing").with("outcome", outcome.label.clone()));
    }

    for key in sent.keys().filter(|key| *key != OUTCOME_KEY && *key != NOTE_KEY) {
        let entry = work.form.iter().find(|entry| entry.field_id == *key);
        match (entry, field(fields, key)) {
            (Some(entry), Some(spec)) if entry.mode == ProcessTaskFieldMode::ReadOnly => {
                return Err(about(TaskRefusal::invalid("task_field_read_only"), spec));
            }
            (Some(_), Some(_)) => {}
            _ => {
                return Err(TaskRefusal::invalid("task_field_not_in_form")
                    .with("field_id", key.chars().take(128).collect::<String>()));
            }
        }
    }

    let mut values = Map::new();
    for entry in work.form.iter().filter(|entry| entry.mode != ProcessTaskFieldMode::ReadOnly) {
        let spec = field(fields, &entry.field_id).ok_or_else(|| {
            TaskRefusal::invalid("task_field_not_in_form").with("field_id", entry.field_id.clone())
        })?;
        let given = sent.get(&entry.field_id);
        let asked = is_asked(entry, sent, variables);
        if let Some(value) = given {
            if is_filled(value) && !asked {
                return Err(about(TaskRefusal::invalid("task_field_not_asked"), spec));
            }
            values.insert(entry.field_id.clone(), check_field(spec, value, directory)?);
        }
        let required = match entry.mode {
            ProcessTaskFieldMode::Required => true,
            ProcessTaskFieldMode::RequiredWhen => asked,
            ProcessTaskFieldMode::Optional | ProcessTaskFieldMode::ReadOnly => false,
        };
        // Sending a case back or refusing it needs a reason, not the finished form.
        if required
            && (spec.kind != ProcessFieldKind::Files || directory.keeps_files())
            && outcome.tone == ProcessTaskTone::Ok
            && !values
                .get(&entry.field_id)
                .or_else(|| variables.get(&entry.field_id))
                .is_some_and(is_filled)
        {
            return Err(about(TaskRefusal::invalid("task_field_missing"), spec));
        }
    }
    Ok(Answer { values, outcome: outcome.id.clone(), note })
}

/// The value as it is stored; an empty one clears the field.
pub(crate) fn check_field(
    spec: &ProcessFieldSpec,
    value: &Value,
    directory: &dyn Directory,
) -> Result<Value, TaskRefusal> {
    if is_filled(value) {
        check_value(spec, value, directory)
    } else {
        Ok(Value::Null)
    }
}

fn check_value(
    spec: &ProcessFieldSpec,
    value: &Value,
    directory: &dyn Directory,
) -> Result<Value, TaskRefusal> {
    let wrong_type = || about(TaskRefusal::invalid("task_field_type"), spec);
    let text = |limit: usize| -> Result<&str, TaskRefusal> {
        let text = value.as_str().ok_or_else(wrong_type)?;
        if text.chars().count() > limit {
            return Err(about(TaskRefusal::invalid("task_field_too_long"), spec)
                .with("limit", limit.to_string()));
        }
        Ok(text)
    };
    match spec.kind {
        ProcessFieldKind::Text => {
            if text(MAX_TEXT_CHARS)?.chars().any(char::is_control) {
                return Err(wrong_type());
            }
        }
        ProcessFieldKind::LongText => {
            text(MAX_LONG_TEXT_CHARS)?;
        }
        ProcessFieldKind::Number | ProcessFieldKind::Amount => {
            if !value.as_f64().is_some_and(f64::is_finite) {
                return Err(wrong_type());
            }
        }
        ProcessFieldKind::Date => {
            date(text(10)?).ok_or_else(wrong_type)?;
        }
        ProcessFieldKind::Choice => {
            let choice = value.as_str().ok_or_else(wrong_type)?;
            if !spec.options.iter().any(|option| option == choice) {
                return Err(about(TaskRefusal::invalid("task_field_option"), spec));
            }
        }
        ProcessFieldKind::YesNo => {
            value.as_bool().ok_or_else(wrong_type)?;
        }
        ProcessFieldKind::People => {
            let list = value.as_array().ok_or_else(wrong_type)?;
            if list.iter().any(|person| !person.is_string()) {
                return Err(wrong_type());
            }
            let people = people_of(Some(value));
            if people.len() > MAX_FIELD_PEOPLE {
                return Err(about(TaskRefusal::invalid("task_field_too_long"), spec)
                    .with("limit", MAX_FIELD_PEOPLE.to_string()));
            }
            if !people.iter().all(|person| directory.is_member(person)) {
                return Err(about(TaskRefusal::invalid("task_field_person"), spec));
            }
            return Ok(Value::from(people));
        }
        ProcessFieldKind::Unit => {
            if !directory.is_unit(value.as_str().ok_or_else(wrong_type)?) {
                return Err(about(TaskRefusal::invalid("task_field_unit"), spec));
            }
        }
        ProcessFieldKind::Files => {
            let list = value.as_array().ok_or_else(wrong_type)?;
            if list.len() > MAX_FIELD_FILES {
                return Err(about(TaskRefusal::invalid("task_field_too_long"), spec)
                    .with("limit", MAX_FIELD_FILES.to_string()));
            }
            // The name and the size are the store's, not the sender's.
            let mut seen = HashSet::new();
            let mut files = Vec::new();
            for file in list {
                let id = file.get("id").and_then(Value::as_str).ok_or_else(wrong_type)?;
                let stored = directory
                    .file(id)
                    .ok_or_else(|| about(TaskRefusal::invalid("task_field_file"), spec))?;
                if seen.insert(stored.id.clone()) {
                    files.push(serde_json::json!({
                        "id": stored.id, "name": stored.name, "size": stored.size
                    }));
                }
            }
            return Ok(files.into());
        }
    }
    Ok(value.clone())
}

/// `YYYY-MM-DD` and nothing else, so dates compare as text.
pub(super) fn date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .filter(|date| date.format("%Y-%m-%d").to_string() == text)
}

/// A checked answer with the person who gave it.
#[derive(Debug, Clone)]
pub(crate) struct Given {
    pub user_id: String,
    pub name: String,
    pub answer: Answer,
}

/// Refuses an answer that would make the task's answers together too large to
/// store as one result.
pub(super) fn check_size(answers: &[Given]) -> Result<(), TaskRefusal> {
    let bytes: usize = answers
        .iter()
        .map(|given| given.name.len() + given.answer.outputs().to_string().len())
        .sum();
    if bytes > MAX_ANSWERS_BYTES {
        return Err(TaskRefusal::invalid("task_answer_too_large")
            .with("limit", MAX_ANSWERS_BYTES.to_string()));
    }
    Ok(())
}

/// The one result of a task. The answers are put in the order of the people
/// first, so the order in which they came in never shows in the result.
pub(crate) fn merge(
    work: &ProcessTaskWork,
    fields: &[ProcessFieldSpec],
    variables: &Value,
    answers: &[Given],
) -> Value {
    let mut answers: Vec<&Given> = answers.iter().collect();
    answers.sort_by(|a, b| (&a.name, &a.user_id).cmp(&(&b.name, &b.user_id)));
    let mut outputs = Map::new();
    for entry in work.form.iter().filter(|entry| entry.mode != ProcessTaskFieldMode::ReadOnly) {
        let sent: Vec<(&Given, &Value)> = answers
            .iter()
            .filter_map(|given| Some((*given, given.answer.values.get(&entry.field_id)?)))
            .collect();
        let value = if sent.is_empty() {
            variables.get(&entry.field_id).cloned().unwrap_or(Value::Null)
        } else {
            let filled: Vec<_> =
                sent.into_iter().filter(|(_, value)| is_filled(value)).collect();
            match (filled.as_slice(), field(fields, &entry.field_id)) {
                ([], _) | (_, None) => Value::Null,
                // A text of a team names its author even when only one person wrote it.
                ([(_, value)], Some(spec)) if answers.len() == 1 || !is_text(spec) => {
                    (*value).clone()
                }
                (filled, Some(spec)) => merge_field(spec, filled),
            }
        };
        outputs.insert(entry.field_id.clone(), value);
    }
    let notes: Vec<(&Given, &str)> = answers
        .iter()
        .map(|given| (*given, given.answer.note.as_str()))
        .filter(|(_, note)| !note.is_empty())
        .collect();
    let note = match notes.as_slice() {
        [(_, note)] if answers.len() == 1 => (*note).to_string(),
        notes => signed(notes),
    };
    let votes: Vec<&str> = answers.iter().map(|given| given.answer.outcome.as_str()).collect();
    outputs.insert(OUTCOME_KEY.into(), verdict(&work.outcomes, work.who.agree, &votes).into());
    outputs.insert(NOTE_KEY.into(), note.into());
    Value::Object(outputs)
}

fn is_text(spec: &ProcessFieldSpec) -> bool {
    matches!(spec.kind, ProcessFieldKind::Text | ProcessFieldKind::LongText)
}

fn signed(texts: &[(&Given, &str)]) -> String {
    texts
        .iter()
        .map(|(given, text)| format!("{}: {}", given.name, text))
        .collect::<Vec<_>>()
        .join("\n")
}

fn merge_field(spec: &ProcessFieldSpec, values: &[(&Given, &Value)]) -> Value {
    let texts = || values.iter().filter_map(|(_, value)| value.as_str());
    match spec.kind {
        ProcessFieldKind::Text | ProcessFieldKind::LongText => {
            let texts: Vec<_> = values
                .iter()
                .filter_map(|(given, value)| Some((*given, value.as_str()?)))
                .collect();
            signed(&texts).into()
        }
        ProcessFieldKind::Number | ProcessFieldKind::Amount => sum(values),
        ProcessFieldKind::Choice => texts()
            .max_by_key(|choice| spec.options.iter().position(|option| option == choice))
            .into(),
        // Canonical dates order as text. Two people naming different units have
        // no order at all; the last id is at least the same for every order.
        ProcessFieldKind::Date | ProcessFieldKind::Unit => texts().max().into(),
        ProcessFieldKind::YesNo => {
            values.iter().any(|(_, value)| value.as_bool() == Some(true)).into()
        }
        ProcessFieldKind::People => {
            let mut seen = HashSet::new();
            values
                .iter()
                .flat_map(|(_, value)| people_of(Some(value)))
                .filter(|person| seen.insert(person.clone()))
                .collect::<Vec<_>>()
                .into()
        }
        ProcessFieldKind::Files => {
            let mut seen = HashSet::new();
            values
                .iter()
                .flat_map(|(_, value)| value.as_array().into_iter().flatten())
                .filter(|file| file.get("id").and_then(Value::as_str).is_some_and(|id| seen.insert(id)))
                .cloned()
                .collect::<Vec<_>>()
                .into()
        }
    }
}

fn sum(values: &[(&Given, &Value)]) -> Value {
    let whole = values
        .iter()
        .map(|(_, value)| value.as_i64())
        .try_fold(0i64, |sum, value| sum.checked_add(value?));
    if let Some(whole) = whole {
        return whole.into();
    }
    // Adding from the smallest makes the rounding the same for every order; the
    // last step drops the binary tail of decimal amounts (0.1 + 0.2).
    let mut parts: Vec<f64> = values.iter().filter_map(|(_, value)| value.as_f64()).collect();
    parts.sort_by(f64::total_cmp);
    let sum: f64 = parts.into_iter().sum();
    let rounded = (sum * 1e6).round() / 1e6;
    serde_json::Number::from_f64(if rounded.is_finite() { rounded } else { sum })
        .map_or(Value::Null, Value::Number)
}

/// How sharp an outcome is: the tone first, then the place on the list.
fn sharpness(outcomes: &[ProcessTaskOutcome], id: &str) -> (u8, usize) {
    outcomes.iter().enumerate().find(|(_, outcome)| outcome.id == id).map_or((0, 0), |(index, o)| {
        let tone = match o.tone {
            ProcessTaskTone::Ok => 0,
            ProcessTaskTone::Warn => 1,
            ProcessTaskTone::Bad => 2,
        };
        (tone, index)
    })
}

fn verdict(outcomes: &[ProcessTaskOutcome], agree: ProcessTaskAgree, votes: &[&str]) -> String {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for vote in votes {
        *counts.entry(vote).or_default() += 1;
    }
    let ranked: BTreeMap<_, &str> = counts
        .iter()
        .map(|(id, count)| {
            let votes = match agree {
                ProcessTaskAgree::StrictestWins => 0,
                ProcessTaskAgree::Majority => *count,
            };
            (Reverse((votes, sharpness(outcomes, id))), *id)
        })
        .collect();
    ranked.into_values().next().unwrap_or_default().to_string()
}
