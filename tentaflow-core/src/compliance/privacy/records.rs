// ============ File: records.rs - Enforce field boundaries on raw JSON and text before publishing a protected result. ============

mod hl7;

use super::inspection::{Inspection, Vault};
use crate::compliance::governance::{Error, Result};
use std::collections::BTreeSet;
use tentaflow_privacy::{
    structured::{edit_csv, edit_json, xml::edit_xml, Cell},
    Mode, MASK,
};

#[derive(Clone, Default)]
pub(crate) struct Fields {
    pub private: BTreeSet<String>,
    pub public: BTreeSet<String>,
}

impl Fields {
    pub(crate) fn new(private: &[String], public: &[String]) -> Result<Self> {
        let fields = Self {
            private: private.iter().cloned().collect(),
            public: public.iter().cloned().collect(),
        };
        if !fields.private.is_disjoint(&fields.public)
            || fields.private.len() != private.len()
            || fields.public.len() != public.len()
            || private.len() + public.len() > 512
        {
            return Err(Error::Invalid("field rules"));
        }
        for path in private.iter().chain(public) {
            if path.len() > 1024
                || !path.starts_with('/')
                || path.chars().any(char::is_control)
                || path
                    .split('/')
                    .skip(1)
                    .any(|s| s.is_empty() || (s.contains('*') && s != "*"))
            {
                return Err(Error::Invalid("JSON pointer"));
            }
        }
        Ok(fields)
    }

    pub(crate) fn apply(
        &self,
        batch: &mut Inspection<'_>,
        raw: &str,
        mode: Mode,
        mut vault: Option<&mut Vault>,
        schema: Option<&str>,
    ) -> Result<String> {
        let scoped = mode == Mode::Pseudonymize && vault.is_some() && schema.is_none();
        if !scoped && raw.contains("[[TF_") {
            return Err(Error::Review("unexpected_marker"));
        }
        let mut matched = BTreeSet::new();
        let closed = schema.is_some();
        let mut handle = |path: &str,
                          kind: Cell,
                          value: &str|
         -> anyhow::Result<Vec<tentaflow_privacy::Replacement>> {
            let private = self.private.contains(path);
            let public = self.public.contains(path);
            let known = private || public;
            let name = path.rsplit('/').find(|s| *s != "*").unwrap_or("");
            if kind == Cell::Key {
                let allowed = known
                    || self.private.iter().chain(&self.public).any(|candidate| {
                        candidate
                            .strip_prefix(path)
                            .is_some_and(|s| s.starts_with('/'))
                    });
                if !closed
                    && matches!(
                        value.to_lowercase().replace(['_', '-', ' '], "").as_str(),
                        "secret"
                            | "token"
                            | "authorization"
                            | "apikey"
                            | "password"
                            | "hasło"
                            | "accesskey"
                            | "accesstoken"
                            | "base64"
                            | "filedata"
                            | "imageurl"
                            | "audiourl"
                            | "datauri"
                            | "binary"
                            | "pickuptoken"
                    )
                {
                    anyhow::bail!("unsafe field");
                }
                if (closed && !allowed)
                    || !value
                        .chars()
                        .all(|c| c.is_alphanumeric() || "_-.".contains(c))
                {
                    anyhow::bail!("unexpected object key");
                }
                return Ok(vec![]);
            }
            if closed && !known {
                anyhow::bail!("field outside release policy");
            }
            if known {
                matched.insert(path.to_owned());
            }
            let tag = match (schema, name) {
                (Some("hl7v2"), "PID-5" | "PID-6" | "PID-9" | "NK1-2") => Some("PERSON_NAME"),
                (Some("hl7v2"), "PID-2" | "PID-3" | "PID-4" | "PID-18" | "PID-19" | "PID-20") => {
                    Some("PERSON_IDENTIFIER")
                }
                (Some("hl7v2"), "PID-7") => Some("DATE_OF_BIRTH"),
                (Some("hl7v2"), "PID-11" | "NK1-4") => Some("POSTAL_ADDRESS"),
                (Some("hl7v2"), "PID-13" | "PID-14" | "NK1-5" | "NK1-6") => Some("PHONE_NUMBER"),
                (Some("xml"), field) => field_tag(field.trim_start_matches('@')),
                _ => field_tag(name),
            };
            if public && tag.is_some() {
                anyhow::bail!("identifier declared public")
            }
            if kind == Cell::Scalar {
                if value == "null" {
                    return Ok(vec![]);
                }
                if private
                    || tag.is_some()
                    || (!public && value.chars().filter(char::is_ascii_digit).count() >= 7)
                {
                    anyhow::bail!("unmaskable scalar")
                }
                return Ok(vec![]);
            }
            if !scoped && value.contains("[[TF_") {
                anyhow::bail!("untrusted marker")
            }
            if value == MASK || value.is_empty() {
                return Ok(vec![]);
            }
            let category = tag.or_else(|| private.then_some("PERSON_IDENTIFIER"));
            let protected = batch.segmented(value, mode, category, vault.as_deref_mut())?;
            if public && !protected.replacements.is_empty() {
                // The profile fits and the content is at fault, so whoever sent it can fix it.
                return Err(Error::Review("personal_data_in_public_field").into());
            }
            Ok(protected.replacements)
        };
        let result = match schema {
            Some("xml") => edit_xml(raw, &mut handle),
            Some("hl7v2") => hl7::edit_hl7(raw, &mut handle),
            Some("csv") => edit_csv(raw, &mut handle),
            _ => edit_json(raw, &mut handle),
        }
        .map_err(|error| match error.downcast::<Error>() {
            Ok(cause) => cause,
            Err(_) => Error::Review("schema_mismatch"),
        })?;
        if !self.private.is_subset(&matched) {
            return Err(Error::Review("missing_private_field"));
        }
        Ok(result)
    }
}

pub(crate) fn field_tag(key: &str) -> Option<&'static str> {
    match key.to_lowercase().replace(['_', '-', ' '], "").as_str() {
        "firstname" | "lastname" | "fullname" | "surname" | "nazwisko" | "imię" | "imie"
        | "imieinazwisko" | "imięinazwisko" | "patientname" | "employeename" | "givenname"
        | "familyname" => Some("PERSON_NAME"),
        "pesel" | "patientid" | "idnumber" | "employeeid" | "passport" | "nrpaszportu"
        | "nrdowodu" | "ssn" | "nrpracownika" | "nrpacjenta" | "personalnumber" => {
            Some("PERSON_IDENTIFIER")
        }
        "telefon" | "phone" | "phonenumber" | "mobile" | "nrtelefonu" => Some("PHONE_NUMBER"),
        "address" | "adres" | "streetaddress" => Some("POSTAL_ADDRESS"),
        "email" | "emailaddress" => Some("EMAIL_ADDRESS"),
        "iban" | "bankaccount" | "accountnumber" => Some("BANK_ACCOUNT_IDENTIFIER"),
        "birthdate" | "dateofbirth" | "dataurodzenia" => Some("DATE_OF_BIRTH"),
        _ => None,
    }
}

pub(crate) fn release(
    batch: &mut Inspection<'_>,
    profile: &tentaflow_protocol::compliance::ReleaseProfile,
    raw: &str,
) -> Result<String> {
    if !profile.enabled || profile.risk_assessment.trim().is_empty() {
        return Err(Error::Denied);
    }
    let fields = Fields::new(&profile.private_fields, &profile.public_fields)?;
    let process = |inspection: &mut Inspection<'_>, source: &str| -> Result<String> {
        match profile.format.as_str() {
            "json" | "csv" | "xml" | "hl7v2" => fields.apply(
                inspection,
                source,
                Mode::Anonymize,
                None,
                Some(profile.format.as_str()),
            ),
            "jsonl" => {
                let mut out = String::with_capacity(source.len());
                let mut records = 0;
                for line in source.split_inclusive('\n') {
                    if line.trim().is_empty() {
                        out.push_str(line);
                        continue;
                    }
                    if !line.trim_start().starts_with('{') {
                        return Err(Error::Review("expected_object"));
                    }
                    out.push_str(&fields.apply(
                        inspection,
                        line,
                        Mode::Anonymize,
                        None,
                        Some("json"),
                    )?);
                    records += 1;
                }
                if records == 0 {
                    return Err(Error::Review("missing_records"));
                }
                Ok(out)
            }
            "text" => {
                let mut value = source.to_owned();
                inspection.text(&mut value, Mode::Anonymize, None)?;
                Ok(value)
            }
            _ => Err(Error::Review("unsupported_format")),
        }
    };
    let output = process(batch, raw)?;
    if process(batch, &output)? != output {
        return Err(Error::Review("residual_data"));
    }
    Ok(output)
}
