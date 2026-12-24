// ===== File: fhir/codes.rs - whether a code belongs to a dictionary =====
//
// Three answers: yes, no, and "not known here". The third one is for dictionaries that
// are not a part of the program (LOINC, SNOMED CT, units, time zones). It never turns
// into a yes: the person who reads the result is told what nobody checked.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

const MIME: &str = "urn:ietf:bcp:13";
const LANGUAGE: &str = "urn:ietf:bcp:47";
const CURRENCY: &str = "urn:iso:std:iso:4217";
/// Value sets name one another; none of the published ones goes deeper than three.
const DEEPEST: usize = 16;

/// The codes in use and those withdrawn since 1999, which old documents still have.
const CURRENCIES: &str = "AED AFN ALL AMD ANG AOA ARS AUD AWG AZN BAM BBD BDT BGN BHD BIF BMD BND \
BOB BOV BRL BSD BTN BWP BYN BYR BZD CAD CDF CHE CHF CHW CLF CLP CNY COP COU CRC CUC CUP CVE CZK \
DJF DKK DOP DZD EEK EGP ERN ETB EUR FJD FKP GBP GEL GHS GIP GMD GNF GTQ GYD HKD HNL HRK HTG HUF \
IDR ILS INR IQD IRR ISK JMD JOD JPY KES KGS KHR KMF KPW KRW KWD KYD KZT LAK LBP LKR LRD LSL LTL \
LVL LYD MAD MDL MGA MKD MMK MNT MOP MRO MRU MUR MVR MWK MXN MXV MYR MZN NAD NGN NIO NOK NPR NZD \
OMR PAB PEN PGK PHP PKR PLN PYG QAR RON RSD RUB RWF SAR SBD SCR SDG SEK SGD SHP SKK SLE SLL SOS \
SRD SSP STD STN SVC SYP SZL THB TJS TMT TND TOP TRY TTD TWD TZS UAH UGX USD USN UYI UYU UYW UZS \
VED VEF VES VND VUV WST XAF XAG XAU XBA XBB XBC XBD XCD XDR XOF XPD XPF XPT XSU XTS XUA XXX YER \
ZAR ZMK ZMW ZWL";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Known {
    Yes,
    No,
    NotHere,
}

impl Known {
    fn from(is_there: bool) -> Self {
        if is_there {
            Self::Yes
        } else {
            Self::No
        }
    }

    fn or(self, other: impl FnOnce() -> Self) -> Self {
        match self {
            Self::Yes => Self::Yes,
            Self::No => other(),
            Self::NotHere => match other() {
                Self::Yes => Self::Yes,
                _ => Self::NotHere,
            },
        }
    }
}

/// Dictionaries by their addresses: those of the standard, or those somebody loaded.
#[derive(Debug, Default)]
pub struct Codes {
    systems: HashMap<Box<str>, System>,
    sets: HashMap<Box<str>, ValueSet>,
}

#[derive(Debug, Default)]
struct System {
    is_complete: bool,
    /// The codes, each with the ones it is a kind of.
    codes: HashMap<Box<str>, Vec<Box<str>>>,
}

#[derive(Debug, Default)]
struct ValueSet {
    include: Vec<Part>,
    exclude: Vec<Part>,
}

#[derive(Debug, Default)]
struct Part {
    system: Option<Box<str>>,
    /// The codes named one by one; otherwise the whole system, as the filters say.
    codes: Option<HashSet<Box<str>>>,
    filters: Vec<RawFilter>,
    sets: Vec<Box<str>>,
    is_left_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotADictionary {
    #[error("the file is not one this program reads: FHIR CodeSystem or ValueSet (JSON), Loinc.csv, or a concept file of SNOMED CT")]
    Kind,
    #[error("the file has no codes")]
    Empty,
}

impl Codes {
    pub fn is_empty(&self) -> bool {
        self.systems.is_empty() && self.sets.is_empty()
    }

    /// Adds a dictionary from the text of a file and gives back its address and how
    /// many codes it has. Reads what publishers give out: a FHIR resource, the table of
    /// LOINC and the concept file of SNOMED CT.
    pub fn load(&mut self, file: &str) -> Result<Vec<(String, usize)>, NotADictionary> {
        let file = file.trim_start_matches('\u{feff}').trim_start();
        if file.starts_with('{') {
            let read: Value = serde_json::from_str(file).map_err(|_| NotADictionary::Kind)?;
            return self.load_resource(read);
        }
        let head = file.lines().next().unwrap_or_default();
        let (system, codes) = if head.contains("LOINC_NUM") {
            let first = |line: &str| {
                line.split(',')
                    .next()
                    .map(|code| code.trim_matches('"').into())
            };
            let codes = file.lines().skip(1).filter_map(first);
            // A cell with a line break inside goes on in a line that begins with no code.
            let is_a_code = |code: &Box<str>| {
                let (number, check) = code.split_once('-').unwrap_or_default();
                let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
                !number.is_empty() && check.len() == 1 && digits(number) && digits(check)
            };
            (
                "http://loinc.org",
                codes.filter(is_a_code).collect::<HashSet<_>>(),
            )
        } else if head.starts_with("id\teffectiveTime\tactive\t") {
            let active = |line: &str| {
                let mut cells = line.split('\t');
                let id: Box<str> = cells.next()?.into();
                (cells.nth(1)? == "1").then_some(id)
            };
            (
                "http://snomed.info/sct",
                file.lines().skip(1).filter_map(active).collect(),
            )
        } else {
            return Err(NotADictionary::Kind);
        };
        if codes.is_empty() {
            return Err(NotADictionary::Empty);
        }
        let count = codes.len();
        let system_of = System {
            is_complete: true,
            codes: codes.into_iter().map(|code| (code, Vec::new())).collect(),
        };
        self.systems.insert(system.into(), system_of);
        Ok(vec![(system.to_owned(), count)])
    }

    fn load_resource(&mut self, read: Value) -> Result<Vec<(String, usize)>, NotADictionary> {
        let kind = read
            .get("resourceType")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let wrong = |_| NotADictionary::Kind;
        match kind.as_deref() {
            Some("Bundle") => {
                let entries = read.get("entry").and_then(Value::as_array).cloned();
                let resources = entries
                    .into_iter()
                    .flatten()
                    .filter_map(|mut entry| entry.get_mut("resource").map(Value::take));
                let mut loaded = Vec::new();
                for resource in resources {
                    match self.load_resource(resource) {
                        Ok(more) => loaded.extend(more),
                        Err(NotADictionary::Empty) => {}
                        Err(wrong) => return Err(wrong),
                    }
                }
                let is_empty = loaded.is_empty();
                (!is_empty).then_some(loaded).ok_or(NotADictionary::Empty)
            }
            Some("CodeSystem") => {
                let raw: RawSystem = serde_json::from_value(read).map_err(wrong)?;
                let url = raw.url.clone();
                self.add_system(raw);
                let count = self
                    .systems
                    .get(&url)
                    .map_or(0, |system| system.codes.len());
                (count > 0)
                    .then(|| vec![(url.into(), count)])
                    .ok_or(NotADictionary::Empty)
            }
            Some("ValueSet") => {
                let raw: RawValueSet = serde_json::from_value(read).map_err(wrong)?;
                let url = raw.url.clone();
                let of = |part: &RawPart| part.concept.len();
                let count = raw
                    .compose
                    .iter()
                    .flat_map(|all| &all.include)
                    .map(of)
                    .sum();
                self.add_set(raw);
                Ok(vec![(url.into(), count)])
            }
            _ => Err(NotADictionary::Kind),
        }
    }

    pub(super) fn add_system(&mut self, raw: RawSystem) {
        fn add(concepts: Vec<RawConcept>, above: Option<&str>, all: &mut System) {
            for concept in concepts {
                for child in concept.property.iter().filter(|p| &*p.code == "child") {
                    let child: Box<str> = child.value.as_deref().unwrap_or_default().into();
                    all.codes
                        .entry(child)
                        .or_default()
                        .push(concept.code.clone());
                }
                let parents = all.codes.entry(concept.code.clone()).or_default();
                parents.extend(above.map(Box::from));
                add(concept.concept, Some(&concept.code), all);
            }
        }
        if &*raw.content == "supplement" {
            return;
        }
        let mut system = System {
            is_complete: &*raw.content == "complete",
            ..System::default()
        };
        add(raw.concept, None, &mut system);
        self.systems.insert(raw.url, system);
    }

    pub(super) fn add_set(&mut self, raw: RawValueSet) {
        let part = |raw: RawPart| Part {
            system: raw.system,
            codes: (!raw.concept.is_empty()).then(|| {
                raw.concept
                    .into_iter()
                    .map(|concept| concept.code)
                    .collect()
            }),
            filters: raw.filter,
            sets: raw.sets,
            is_left_out: raw
                .extension
                .iter()
                .any(|e| e.code.as_deref() == Some("masked")),
        };
        let compose = raw.compose.unwrap_or_default();
        let set = ValueSet {
            include: compose.include.into_iter().map(part).collect(),
            exclude: compose.exclude.into_iter().map(part).collect(),
        };
        self.sets.insert(raw.url, set);
    }
}

/// The dictionaries of the standard together with those loaded from files; a loaded one
/// goes first, so it can fill what the program leaves out.
#[derive(Clone, Copy)]
pub struct Dictionaries<'a> {
    pub loaded: &'a Codes,
    pub standard: &'a Codes,
}

impl Dictionaries<'_> {
    /// Whether a code is in a value set. A plain `code` comes without its system.
    pub fn in_set(&self, set: &str, system: Option<&str>, code: &str) -> Known {
        self.in_set_at(set, system, code, 0)
    }

    fn in_set_at(&self, set: &str, system: Option<&str>, code: &str, depth: usize) -> Known {
        let set = set.split('|').next().unwrap_or(set);
        let found = [self.loaded, self.standard]
            .into_iter()
            .find_map(|all| all.sets.get(set));
        let Some(found) = found.filter(|_| depth < DEEPEST) else {
            return Known::NotHere;
        };
        let any = |parts: &[Part]| {
            parts.iter().fold(Known::No, |so_far, part| {
                so_far.or(|| self.in_part(part, system, code, depth))
            })
        };
        match any(&found.include) {
            Known::No => Known::No,
            is_in => match any(&found.exclude) {
                Known::Yes => Known::No,
                Known::No => is_in,
                Known::NotHere => Known::NotHere,
            },
        }
    }

    fn in_part(&self, part: &Part, system: Option<&str>, code: &str, depth: usize) -> Known {
        let of_sets = part
            .sets
            .iter()
            .map(|set| self.in_set_at(set, system, code, depth + 1));
        let in_sets = of_sets.fold(Known::Yes, |all, one| match (all, one) {
            (Known::No, _) | (_, Known::No) => Known::No,
            (Known::NotHere, _) | (_, Known::NotHere) => Known::NotHere,
            _ => Known::Yes,
        });
        let Some(of) = part.system.as_deref() else {
            return in_sets;
        };
        if in_sets == Known::No || system.is_some_and(|system| system != of) {
            return Known::No;
        }
        let in_system = match &part.codes {
            Some(codes) => Known::from(codes.contains(code)),
            None if part.is_left_out => match self.in_system(of, code) {
                Known::No => Known::No,
                _ => Known::NotHere,
            },
            None => {
                part.filters
                    .iter()
                    .fold(self.in_system(of, code), |so_far, filter| match so_far {
                        Known::Yes => self.passes(of, code, filter),
                        other => other,
                    })
            }
        };
        match (in_sets, in_system) {
            (Known::Yes, answer) => answer,
            (_, Known::No) => Known::No,
            _ => Known::NotHere,
        }
    }

    /// Whether a code exists in its system.
    pub fn in_system(&self, system: &str, code: &str) -> Known {
        let of = |all: &Codes| {
            let system = all.systems.get(system)?;
            match system.codes.contains_key(code) {
                true => Some(Known::Yes),
                false => system.is_complete.then_some(Known::No),
            }
        };
        if let Some(answer) = of(self.loaded).or_else(|| of(self.standard)) {
            return answer;
        }
        match system {
            MIME => Known::from(is_a_mime_type(code)),
            LANGUAGE => Known::from(is_a_language(code)),
            CURRENCY => Known::from(CURRENCIES.split(' ').any(|known| known == code)),
            _ => Known::NotHere,
        }
    }

    fn passes(&self, system: &str, code: &str, filter: &RawFilter) -> Known {
        let is_below = || {
            let all = [self.loaded, self.standard];
            let Some(of) = all.into_iter().find_map(|all| all.systems.get(system)) else {
                return Known::NotHere;
            };
            let (mut seen, mut next) = (HashSet::new(), vec![code]);
            while let Some(code) = next.pop() {
                for above in of.codes.get(code).into_iter().flatten() {
                    if *above == filter.value {
                        return Known::Yes;
                    }
                    if seen.insert(&**above) {
                        next.push(above);
                    }
                }
            }
            Known::No
        };
        match (&*filter.property, &*filter.op) {
            ("concept", "is-a") if code == &*filter.value => Known::Yes,
            ("concept", "is-a" | "descendent-of") => is_below(),
            ("concept", "is-not-a") if code == &*filter.value => Known::No,
            ("concept", "is-not-a") => match is_below() {
                Known::Yes => Known::No,
                Known::No => Known::Yes,
                Known::NotHere => Known::NotHere,
            },
            _ => Known::NotHere,
        }
    }
}

/// Also the three words the standard itself has for the forms of a resource.
fn is_a_mime_type(code: &str) -> bool {
    if matches!(code, "json" | "xml" | "ttl") {
        return true;
    }
    let is_name = |name: &str| {
        let is_in = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$&-^_.+*".contains(&byte);
        !name.is_empty() && name.bytes().all(is_in)
    };
    let kind = code.split(';').next().unwrap_or_default().trim_end();
    kind.split_once('/')
        .is_some_and(|(kind, name)| is_name(kind) && is_name(name))
}

fn is_a_language(code: &str) -> bool {
    let mut parts = code.split('-');
    let is_part = |part: &str, least: usize, letters_only: bool| {
        let is_in = |byte: u8| byte.is_ascii_alphabetic() || !letters_only && byte.is_ascii_digit();
        (least..=8).contains(&part.len()) && part.bytes().all(is_in)
    };
    let first = parts.next().unwrap_or_default();
    let is_private = matches!(first, "x" | "i");
    (is_private || is_part(first, 2, true)) && parts.all(|part| is_part(part, 1, false))
}

#[derive(Deserialize)]
pub(super) struct RawSystem {
    url: Box<str>,
    #[serde(default)]
    content: Box<str>,
    #[serde(default)]
    concept: Vec<RawConcept>,
}

#[derive(Deserialize)]
struct RawConcept {
    code: Box<str>,
    #[serde(default)]
    property: Vec<RawProperty>,
    #[serde(default)]
    concept: Vec<RawConcept>,
}

#[derive(Deserialize)]
struct RawProperty {
    code: Box<str>,
    #[serde(rename = "valueCode")]
    value: Option<Box<str>>,
}

#[derive(Deserialize)]
pub(super) struct RawValueSet {
    url: Box<str>,
    compose: Option<RawCompose>,
}

#[derive(Default, Deserialize)]
struct RawCompose {
    #[serde(default)]
    include: Vec<RawPart>,
    #[serde(default)]
    exclude: Vec<RawPart>,
}

#[derive(Deserialize)]
struct RawPart {
    system: Option<Box<str>>,
    #[serde(default)]
    concept: Vec<RawConcept>,
    #[serde(default)]
    filter: Vec<RawFilter>,
    #[serde(rename = "valueSet", default)]
    sets: Vec<Box<str>>,
    #[serde(default)]
    extension: Vec<RawExtension>,
}

#[derive(Debug, Deserialize)]
struct RawFilter {
    property: Box<str>,
    op: Box<str>,
    value: Box<str>,
}

#[derive(Deserialize)]
struct RawExtension {
    #[serde(rename = "valueCode")]
    code: Option<Box<str>>,
}
