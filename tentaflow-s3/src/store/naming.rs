//! How the files of a bucket are named: folders with agreed values and the
//! file's own name at the end, `onko-2026/MR/head/scan-0012.dcm`. A name that
//! does not follow is refused with one that would do.
//!
//! Only a file that comes to the bucket is looked at. What is there already
//! stays, whatever it is called, and may be described, tagged and read.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

const MAX_PARTS: usize = 8;
const MAX_VALUES: usize = 200;
/// Of a value and of a part's name, in bytes.
const MAX_LEN: usize = 100;

/// One folder of the name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamePart {
    /// What people call it: "Project", "Kind of examination".
    pub label: String,
    /// What it may be; empty = anything.
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameRules {
    /// Rules that are off keep their parts for the day they are on again.
    pub enabled: bool,
    pub parts: Vec<NamePart>,
}

/// A name that was refused, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadName {
    pub name: String,
    /// The part that is wrong or missing, and what it may be.
    pub part: NamePart,
    /// `<Project>/<Kind of examination>/`
    pub folders: String,
    /// The same file under a name that would be taken.
    pub example: String,
}

impl NamePart {
    fn fits(&self, folder: &str) -> bool {
        if self.values.is_empty() {
            !folder.trim().is_empty()
        } else {
            self.values.iter().any(|v| v == folder)
        }
    }

    /// Something that fits: the value meant, when only the case is wrong.
    fn example(&self, folder: Option<&str>) -> String {
        let meant = folder.map(str::to_lowercase);
        let near = self
            .values
            .iter()
            .find(|v| meant.as_ref() == Some(&v.to_lowercase()));
        match near.or(self.values.first()) {
            Some(v) => v.clone(),
            None => self
                .label
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join("-"),
        }
    }
}

impl NameRules {
    pub fn check(&self, key: &str) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let (folders, file) = match key.rsplit_once('/') {
            Some((folders, file)) => (folders.split('/').collect(), file),
            None => (Vec::new(), key),
        };
        let wrong = self.parts.iter().enumerate().find(|(i, part)| {
            match folders.get(*i) {
                Some(folder) => !part.fits(folder),
                // Programs keep a folder as an empty file named `a/b/`: the
                // beginning of a good name.
                None => !file.is_empty(),
            }
        });
        let Some((_, part)) = wrong else {
            return Ok(());
        };
        let mut good: Vec<String> = Vec::new();
        for (i, part) in self.parts.iter().enumerate() {
            let folder = folders.get(i).copied();
            good.push(match folder {
                Some(folder) if part.fits(folder) => folder.to_string(),
                _ => part.example(folder),
            });
        }
        good.push(file.to_string());
        Err(Error::NameRefused(Box::new(BadName {
            name: key.to_string(),
            part: part.clone(),
            folders: self
                .parts
                .iter()
                .map(|p| format!("<{}>/", p.label))
                .collect(),
            example: good.join("/"),
        })))
    }

    /// Refuses rules nobody could follow.
    pub fn validate(&self) -> Result<()> {
        let refuse = |what: String| Err(Error::InvalidArgument(what));
        let word = |s: &str| {
            s.trim() == s && !s.is_empty() && s.len() <= MAX_LEN && !s.chars().any(char::is_control)
        };
        if self.enabled && self.parts.is_empty() {
            return refuse("the names of files need at least one part".into());
        }
        if self.parts.len() > MAX_PARTS {
            return refuse(format!("a name has at most {MAX_PARTS} parts"));
        }
        for (i, p) in self.parts.iter().enumerate() {
            if !word(&p.label) || !p.label.chars().any(char::is_alphanumeric) {
                return refuse(format!(
                    "a part of a name is called with 1 to {MAX_LEN} bytes: {:?}",
                    p.label
                ));
            }
            if self.parts[..i].iter().any(|q| q.label == p.label) {
                return refuse(format!("the part {:?} is there twice", p.label));
            }
            if p.values.len() > MAX_VALUES {
                return refuse(format!("a part has at most {MAX_VALUES} values"));
            }
            for (j, v) in p.values.iter().enumerate() {
                if !word(v) || v.contains('/') || v == "." || v == ".." {
                    return refuse(format!("{v:?} cannot be a folder in a name"));
                }
                if p.values[..j].contains(v) {
                    return refuse(format!("the value {v:?} is there twice"));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(label: &str, values: &[&str]) -> NamePart {
        NamePart {
            label: label.into(),
            values: values.iter().map(|v| v.to_string()).collect(),
        }
    }

    fn rules() -> NameRules {
        NameRules {
            enabled: true,
            parts: vec![
                part("Projekt naukowy", &[]),
                part("Rodzaj badania", &["TK", "MR"]),
                part("Okolica", &["glowa", "klatka"]),
            ],
        }
    }

    #[test]
    fn a_wrong_name_is_answered_with_a_good_one() {
        let r = rules();
        for good in [
            "onko/MR/glowa/a.dcm",
            "onko/MR/glowa/seria 1/a.dcm",
            // A folder on its way to a good name.
            "onko/",
            "onko/TK/",
            "onko/TK/klatka/seria/",
        ] {
            r.check(good).unwrap();
        }
        for (bad, wrong, example) in [
            ("a.dcm", "Projekt naukowy", "projekt-naukowy/TK/glowa/a.dcm"),
            ("onko/a.dcm", "Rodzaj badania", "onko/TK/glowa/a.dcm"),
            (
                "onko/mr/glowa/a.dcm",
                "Rodzaj badania",
                "onko/MR/glowa/a.dcm",
            ),
            ("onko/MR/noga/a.dcm", "Okolica", "onko/MR/glowa/a.dcm"),
            (
                "/MR/glowa/a.dcm",
                "Projekt naukowy",
                "projekt-naukowy/MR/glowa/a.dcm",
            ),
            ("onko/CT/", "Rodzaj badania", "onko/TK/glowa/"),
        ] {
            let Err(Error::NameRefused(b)) = r.check(bad) else {
                panic!("{bad} was taken");
            };
            assert_eq!(
                (b.part.label.as_str(), b.example.as_str()),
                (wrong, example)
            );
            r.check(&b.example).unwrap();
        }
        let off = NameRules {
            enabled: false,
            ..r
        };
        off.check("a.dcm").unwrap();
    }

    #[test]
    fn rules_nobody_could_follow_are_refused() {
        rules().validate().unwrap();
        NameRules::default().validate().unwrap();
        let with = |parts: Vec<NamePart>| NameRules {
            enabled: true,
            parts,
        };
        for bad in [
            with(vec![]),
            with(vec![part("", &["a"])]),
            with(vec![part("--", &[])]),
            with(vec![part("A", &["a/b"])]),
            with(vec![part("A", &["a", "a"])]),
            with(vec![part("A", &[".."])]),
            with(vec![part("A", &[" a"])]),
            with(vec![part("A", &[]), part("A", &[])]),
            with((0..9).map(|i| part(&format!("p{i}"), &[])).collect()),
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }
}
