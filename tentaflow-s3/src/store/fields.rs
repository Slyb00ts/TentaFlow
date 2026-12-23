//! What a bucket's files are described with: the analysis they come from,
//! the material, the machine, the operator, and whatever else the
//! administrator adds. A value is the `x-amz-meta-*` header of the same name,
//! so a program sets it as it always did and reads it back with the file.
//!
//! The fields say what the console asks for and accepts. A write over S3 is
//! never refused for a value that does not fit: the sender could not know,
//! and the file is worth more than its description.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

const MAX_FIELDS: usize = 50;
const MAX_NAME: usize = 64;
const MAX_LABEL: usize = 100;
const MAX_OPTIONS: usize = 200;
/// Longest value, in bytes.
pub const MAX_VALUE: usize = 1024;
/// All `x-amz-meta-*` of a file together, in bytes: more does not fit the
/// headers of common clients.
pub const MAX_META: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Holds {
    Text,
    /// One of the field's options.
    List,
    Number,
    /// `YYYY-MM-DD`.
    Date,
}

impl Holds {
    pub fn as_str(self) -> &'static str {
        match self {
            Holds::Text => "text",
            Holds::List => "list",
            Holds::Number => "number",
            Holds::Date => "date",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Text, Self::List, Self::Number, Self::Date]
            .into_iter()
            .find(|h| h.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    /// Header name after `x-amz-meta-`.
    pub name: String,
    /// What people read; `None` = the host has words for this name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub holds: Holds,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

/// One change of a file's description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    pub time_ms: i64,
    /// Owner id of the caller.
    pub actor: Option<String>,
    /// The version it was made in.
    pub version_id: Option<String>,
    pub name: String,
    pub old: Option<String>,
    /// The version `old` was in; `None`: the one the change was made in.
    pub old_version: Option<String>,
    pub new: Option<String>,
}

/// The fields of a bucket nobody has set any for.
pub fn standard() -> Vec<Field> {
    ["analysis-type", "material-source", "platform", "operator"]
        .map(|name| Field {
            name: name.into(),
            label: None,
            holds: Holds::Text,
            options: Vec::new(),
        })
        .to_vec()
}

/// The fields of several buckets, each once. Of two of the same name the first
/// one's words are taken; lists offer the values of both.
pub fn together(all: impl IntoIterator<Item = Field>) -> Vec<Field> {
    let mut out: Vec<Field> = Vec::new();
    for f in all {
        let Some(known) = out.iter_mut().find(|k| k.name == f.name) else {
            out.push(f);
            continue;
        };
        known.label = known.label.take().or(f.label);
        if known.holds != f.holds {
            known.holds = Holds::Text;
            known.options.clear();
        } else {
            for o in f.options {
                if !known.options.contains(&o) {
                    known.options.push(o);
                }
            }
        }
    }
    out
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn is_value(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= MAX_VALUE && !value.chars().any(char::is_control)
}

/// A day written `YYYY-MM-DD`.
pub(crate) fn day(value: &str) -> Option<time::Date> {
    let parts: Vec<&str> = value.split('-').collect();
    let [y, m, d] = parts[..] else {
        return None;
    };
    let shaped = [(y, 4), (m, 2), (d, 2)]
        .iter()
        .all(|(p, n)| p.len() == *n && p.bytes().all(|b| b.is_ascii_digit()));
    if !shaped {
        return None;
    }
    let month = time::Month::try_from(m.parse::<u8>().ok()?).ok()?;
    time::Date::from_calendar_date(y.parse().ok()?, month, d.parse().ok()?).ok()
}

/// The number a value stands for, when it is one.
fn number(value: &str) -> Option<f64> {
    value.trim().parse().ok().filter(|n: &f64| n.is_finite())
}

impl Field {
    pub fn fits(&self, value: &str) -> bool {
        is_value(value)
            && match self.holds {
                Holds::Text => true,
                Holds::List => self.options.iter().any(|o| o == value),
                Holds::Number => number(value).is_some(),
                Holds::Date => day(value).is_some(),
            }
    }
}

/// Refuses fields that could not be filled in or told apart.
pub fn validate(fields: &[Field]) -> Result<()> {
    let refuse = |what: String| Err(Error::InvalidArgument(what));
    if fields.len() > MAX_FIELDS {
        return refuse(format!("a bucket has at most {MAX_FIELDS} fields"));
    }
    for (i, f) in fields.iter().enumerate() {
        let name = &f.name;
        if !is_name(name) {
            return refuse(format!(
                "a field name has 1 to {MAX_NAME} characters a-z, 0-9, - and _: {name:?}"
            ));
        }
        if *name == super::keeping::KEEP_DAYS {
            return refuse(format!("{name} says how long a file stays"));
        }
        if fields[..i].iter().any(|g| g.name == *name) {
            return refuse(format!("the field {name} is there twice"));
        }
        if let Some(label) = &f.label {
            if !is_value(label) || label.chars().count() > MAX_LABEL {
                return refuse(format!("the label of the field {name} is not usable"));
            }
        }
        let list = f.holds == Holds::List;
        if list != !f.options.is_empty() || f.options.len() > MAX_OPTIONS {
            return refuse(format!(
                "a list, and only a list, has 1 to {MAX_OPTIONS} values to choose from: {name}"
            ));
        }
        for (i, o) in f.options.iter().enumerate() {
            if !is_value(o) || f.options[..i].contains(o) {
                return refuse(format!("the field {name} cannot offer the value {o:?}"));
            }
        }
    }
    Ok(())
}

/// The description after `set` (a value, or `None` to take the field away),
/// checked against the bucket's fields. The other metadata stays as it is.
pub fn describe(
    fields: &[Field],
    meta: &[(String, String)],
    set: &[(String, Option<String>)],
) -> Result<Vec<(String, String)>> {
    let mut out = meta.to_vec();
    for (name, value) in set {
        let field = fields.iter().find(|f| f.name == *name);
        let field = field.ok_or_else(|| {
            Error::InvalidArgument(format!("the bucket has no field of the name {name:?}"))
        })?;
        out.retain(|(n, _)| n != name);
        if let Some(v) = value {
            if !field.fits(v) {
                return Err(Error::InvalidArgument(format!(
                    "the value does not fit the field {name}"
                )));
            }
            out.push((name.clone(), v.clone()));
        }
    }
    out.sort();
    if out.iter().map(|(n, v)| n.len() + v.len()).sum::<usize>() > MAX_META {
        return Err(Error::InvalidArgument(format!(
            "the description of a file has at most {MAX_META} bytes"
        )));
    }
    Ok(out)
}

/// `(name, old, new)` of the fields whose value differs.
pub(super) fn changed(
    fields: &[Field],
    old: &[(String, String)],
    new: &[(String, String)],
) -> Vec<(String, Option<String>, Option<String>)> {
    let of = |meta: &[(String, String)], name: &str| {
        meta.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    };
    fields
        .iter()
        .map(|f| (f.name.clone(), of(old, &f.name), of(new, &f.name)))
        .filter(|(_, old, new)| old != new)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(name: &str, holds: Holds, options: &[&str]) -> Field {
        Field {
            name: name.into(),
            label: None,
            holds,
            options: options.iter().map(|o| o.to_string()).collect(),
        }
    }

    #[test]
    fn a_value_fits_what_the_field_holds() {
        let day = field("d", Holds::Date, &[]);
        assert!(day.fits("2026-02-28"));
        for bad in [
            "2026-02-30",
            "28.02.2026",
            "2026-2-28",
            "2026-02-28T10:00",
            "",
        ] {
            assert!(!day.fits(bad), "{bad}");
        }
        let number = field("n", Holds::Number, &[]);
        assert!(number.fits("-12.5"));
        for bad in ["12,5", "NaN", "inf", "dwa"] {
            assert!(!number.fits(bad), "{bad}");
        }
        let list = field("l", Holds::List, &["WES", "WGS"]);
        assert!(list.fits("WGS") && !list.fits("wgs"));
        let text = field("t", Holds::Text, &[]);
        assert!(text.fits("krew żylna") && !text.fits("a\nb") && !text.fits(" "));
        assert!(!text.fits(&"x".repeat(MAX_VALUE + 1)));
    }

    #[test]
    fn a_field_two_buckets_know_differently_takes_any_value() {
        let one = [
            field("a", Holds::List, &["x"]),
            field("b", Holds::Date, &[]),
        ];
        let two = [
            field("a", Holds::List, &["y", "x"]),
            field("b", Holds::Number, &[]),
            field("c", Holds::Text, &[]),
        ];
        let both = together(one.into_iter().chain(two));
        assert_eq!(
            both,
            [
                field("a", Holds::List, &["x", "y"]),
                field("b", Holds::Text, &[]),
                field("c", Holds::Text, &[]),
            ]
        );
    }

    #[test]
    fn fields_that_cannot_be_told_apart_or_filled_in_are_refused() {
        validate(&standard()).unwrap();
        validate(&[
            field("a", Holds::List, &["x"]),
            field("b_1", Holds::Date, &[]),
        ])
        .unwrap();
        for bad in [
            vec![field("Duże", Holds::Text, &[])],
            vec![field("", Holds::Text, &[])],
            vec![field("a", Holds::Text, &[]), field("a", Holds::Date, &[])],
            vec![field("a", Holds::List, &[])],
            vec![field("a", Holds::Text, &["x"])],
            vec![field("a", Holds::List, &["x", "x"])],
        ] {
            assert!(validate(&bad).is_err(), "{bad:?}");
        }
    }
}
