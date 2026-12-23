// ===== File: addon/process_forms.rs - `[[process_form]]`: the form of an application a BPMN process may steer =====
//
// The addon says what its form is made of: sections, fields, stages and buttons.
// It says nothing about people: who sees and fills in what is decided by the
// process an administrator binds to the form, and Core keeps the records
// (`processes/app_forms`), so an addon cannot step around those rules.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use tentaflow_protocol::processes::{
    ProcessFieldKind, ProcessFieldSpec, ProcessFormAction, ProcessFormSection, ProcessFormSpec,
    ProcessFormStage, ProcessFormTone,
};

const MAX_FORMS: usize = 16;
const MAX_SECTIONS: usize = 30;
const MAX_FIELDS: usize = 90;
const MAX_STAGES: usize = 20;
const MAX_ACTIONS: usize = 10;
const MAX_OPTIONS: usize = 200;
const MAX_NAME_CHARS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormVisibility {
    /// The author, their superiors and an administrator.
    #[default]
    Author,
    /// Everybody who may open the addon.
    Everyone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormStart {
    /// The case starts together with the record.
    #[default]
    Create,
    /// The author starts it with a button on the record.
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormFieldKind {
    Text,
    LongText,
    Number,
    Amount,
    Date,
    Choice,
    YesNo,
    People,
    Unit,
    Files,
}

impl FormFieldKind {
    pub fn wire(self) -> ProcessFieldKind {
        match self {
            Self::Text => ProcessFieldKind::Text,
            Self::LongText => ProcessFieldKind::LongText,
            Self::Number => ProcessFieldKind::Number,
            Self::Amount => ProcessFieldKind::Amount,
            Self::Date => ProcessFieldKind::Date,
            Self::Choice => ProcessFieldKind::Choice,
            Self::YesNo => ProcessFieldKind::YesNo,
            Self::People => ProcessFieldKind::People,
            Self::Unit => ProcessFieldKind::Unit,
            Self::Files => ProcessFieldKind::Files,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormField {
    pub id: String,
    pub name: String,
    pub kind: FormFieldKind,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub unit: Option<String>,
    /// `<package>.<tool>` of an addon whose answers suggest values.
    #[serde(default)]
    pub lookup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormSection {
    pub id: String,
    pub name: String,
    pub icon: String,
    /// The comments of the record are shown in this section.
    #[serde(default)]
    pub comments: bool,
    #[serde(default, rename = "field")]
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormStage {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tone: ProcessFormTone,
    #[serde(default)]
    pub closed: bool,
}

/// A button that ends the case in its own words ("Close without an offer").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormAction {
    pub id: String,
    pub name: String,
    pub icon: String,
    /// The closing stage a record ends in; without one it keeps the stage it had.
    #[serde(default)]
    pub stage: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessForm {
    pub id: String,
    pub name: String,
    pub plural: String,
    /// What the button that adds a record says ("New lead"); without it, the name.
    #[serde(default)]
    pub create_label: Option<String>,
    pub icon: String,
    pub title_field: String,
    #[serde(default)]
    pub subtitle_field: Option<String>,
    #[serde(default)]
    pub amount_field: Option<String>,
    #[serde(default)]
    pub visibility: FormVisibility,
    #[serde(default)]
    pub start: FormStart,
    #[serde(default)]
    pub columns: Vec<String>,
    pub create: Vec<String>,
    #[serde(default, rename = "section")]
    pub sections: Vec<FormSection>,
    #[serde(default, rename = "stage")]
    pub stages: Vec<FormStage>,
    #[serde(default, rename = "action")]
    pub actions: Vec<FormAction>,
}

/// Also a process variable and part of an expression (`vars.<id>`), so it is
/// narrower than other manifest ids.
fn valid_id(id: &str) -> bool {
    id.len() <= 48
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn check_name(at: &str, name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty()
            && name.chars().count() <= MAX_NAME_CHARS
            && !name.chars().any(char::is_control),
        "{at}: a name must have 1..={MAX_NAME_CHARS} characters"
    );
    Ok(())
}

fn check_ids<'a>(at: &str, ids: impl Iterator<Item = &'a str>) -> Result<HashSet<&'a str>> {
    let mut seen = HashSet::new();
    for id in ids {
        ensure!(valid_id(id), "{at}: id '{id}' must match [a-z][a-z0-9_]{{0,47}}");
        ensure!(seen.insert(id), "{at}: duplicate id '{id}'");
    }
    Ok(seen)
}

impl ProcessForm {
    pub fn fields(&self) -> impl Iterator<Item = (&FormSection, &FormField)> {
        self.sections.iter().flat_map(|section| section.fields.iter().map(move |f| (section, f)))
    }

    pub fn field(&self, id: &str) -> Option<&FormField> {
        self.fields().map(|(_, field)| field).find(|field| field.id == id)
    }

    fn validate(&self) -> Result<()> {
        let at = format!("process_form '{}'", self.id);
        for name in [&self.name, &self.plural].into_iter().chain(&self.create_label) {
            check_name(&at, name)?;
        }
        ensure!(
            (1..=MAX_SECTIONS).contains(&self.sections.len())
                && self.stages.len() <= MAX_STAGES
                && self.actions.len() <= MAX_ACTIONS
                && self.fields().count() <= MAX_FIELDS,
            "{at}: too many or no sections, fields, stages or actions"
        );
        check_ids(&at, self.sections.iter().map(|section| section.id.as_str()))?;
        check_ids(&at, self.stages.iter().map(|stage| stage.id.as_str()))?;
        check_ids(&at, self.actions.iter().map(|action| action.id.as_str()))?;
        for action in &self.actions {
            if let Some(id) = &action.stage {
                ensure!(
                    self.stages.iter().any(|stage| stage.id == *id && stage.closed),
                    "{at} action '{}': '{id}' is not a stage that ends a record",
                    action.id
                );
            }
        }
        let fields = check_ids(&at, self.fields().map(|(_, field)| field.id.as_str()))?;
        ensure!(
            self.sections.iter().filter(|section| section.comments).count() <= 1,
            "{at}: only one section may hold the comments"
        );
        for name in self
            .sections
            .iter()
            .map(|section| &section.name)
            .chain(self.stages.iter().map(|stage| &stage.name))
            .chain(self.actions.iter().map(|action| &action.name))
        {
            check_name(&at, name)?;
        }
        for (_, field) in self.fields() {
            let at = format!("{at} field '{}'", field.id);
            check_name(&at, &field.name)?;
            // These two ids are keys of a task's result.
            ensure!(!matches!(field.id.as_str(), "outcome" | "note"), "{at}: reserved id");
            let is_choice = field.kind == FormFieldKind::Choice;
            ensure!(
                is_choice != field.options.is_empty() && field.options.len() <= MAX_OPTIONS,
                "{at}: a choice needs options and no other kind takes them"
            );
            for option in &field.options {
                check_name(&at, option)?;
            }
            if let Some(lookup) = &field.lookup {
                ensure!(
                    field.kind == FormFieldKind::Text
                        && lookup.split_once('.').is_some_and(|(p, t)| !p.is_empty() && !t.is_empty()),
                    "{at}: lookup is '<package>.<tool>' on a text field"
                );
            }
        }
        for id in [Some(&self.title_field), self.subtitle_field.as_ref(), self.amount_field.as_ref()]
            .into_iter()
            .flatten()
            .chain(&self.columns)
            .chain(&self.create)
        {
            ensure!(fields.contains(id.as_str()), "{at}: unknown field '{id}'");
        }
        let kind = |id: &str| self.field(id).map(|field| field.kind);
        ensure!(
            kind(&self.title_field) == Some(FormFieldKind::Text)
                && self.create.contains(&self.title_field),
            "{at}: title_field must be a text field listed in create"
        );
        if let Some(amount) = &self.amount_field {
            ensure!(
                matches!(kind(amount), Some(FormFieldKind::Amount | FormFieldKind::Number)),
                "{at}: amount_field must be an amount or a number"
            );
        }
        Ok(())
    }

    /// The form in one language. `texts` is the translation table of the package;
    /// a text it lacks stays as the manifest wrote it.
    pub fn spec(
        &self,
        addon_id: &str,
        addon_name: &str,
        texts: &HashMap<String, String>,
    ) -> ProcessFormSpec {
        let text = |path: &str, own: &str| {
            texts
                .get(&format!("process_form.{}.{path}", self.id))
                .cloned()
                .unwrap_or_else(|| own.to_string())
        };
        let mut option_names = BTreeMap::new();
        for (_, field) in self.fields() {
            for (index, option) in field.options.iter().enumerate() {
                let shown = text(&format!("field.{}.{index}", field.id), option);
                if shown != *option {
                    option_names.insert(option.clone(), shown);
                }
            }
        }
        ProcessFormSpec {
            addon_id: addon_id.to_string(),
            addon_name: addon_name.to_string(),
            form_id: self.id.clone(),
            name: text("name", &self.name),
            plural: text("plural", &self.plural),
            create_label: text("create", self.create_label.as_deref().unwrap_or(&self.name)),
            icon: self.icon.clone(),
            title_field: self.title_field.clone(),
            subtitle_field: self.subtitle_field.clone(),
            amount_field: self.amount_field.clone(),
            starts_on_create: self.start == FormStart::Create,
            columns: self.columns.clone(),
            create: self.create.clone(),
            sections: self
                .sections
                .iter()
                .map(|section| ProcessFormSection {
                    id: section.id.clone(),
                    name: text(&format!("section.{}", section.id), &section.name),
                    icon: section.icon.clone(),
                    comments: section.comments,
                })
                .collect(),
            fields: self
                .fields()
                .map(|(section, field)| ProcessFieldSpec {
                    id: field.id.clone(),
                    name: text(&format!("field.{}", field.id), &field.name),
                    kind: field.kind.wire(),
                    options: field.options.clone(),
                    unit: field.unit.clone(),
                    group: None,
                    section: Some(section.id.clone()),
                })
                .collect(),
            lookups: self
                .fields()
                .filter(|(_, field)| field.lookup.is_some())
                .map(|(_, field)| field.id.clone())
                .collect(),
            stages: self
                .stages
                .iter()
                .map(|stage| ProcessFormStage {
                    id: stage.id.clone(),
                    name: text(&format!("stage.{}", stage.id), &stage.name),
                    tone: stage.tone,
                    closed: stage.closed,
                })
                .collect(),
            actions: self
                .actions
                .iter()
                .map(|action| ProcessFormAction {
                    id: action.id.clone(),
                    name: text(&format!("action.{}", action.id), &action.name),
                    icon: action.icon.clone(),
                })
                .collect(),
            option_names,
            bound: None,
            candidates: Vec::new(),
            can_create: false,
        }
    }
}

/// Parses and validates every `[[process_form]]` of a manifest.
pub fn parse_process_forms(value: Option<&toml::Value>) -> Result<Vec<ProcessForm>> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let forms: Vec<ProcessForm> =
        value.clone().try_into().map_err(|e| anyhow::anyhow!("process_form: {e}"))?;
    if forms.len() > MAX_FORMS {
        bail!("process_form: at most {MAX_FORMS} forms");
    }
    check_ids("process_form", forms.iter().map(|form| form.id.as_str()))?;
    for form in &forms {
        form.validate()?;
    }
    Ok(forms)
}

/// The forms of a stored manifest. Reads only this section: a list of forms goes
/// through every enabled addon.
pub fn forms_of_manifest(manifest: &str) -> Result<Vec<ProcessForm>> {
    if !manifest.contains("process_form") {
        return Ok(Vec::new());
    }
    let table: toml::Table = toml::from_str(manifest)?;
    parse_process_forms(table.get("process_form"))
}
