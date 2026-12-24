//! The files of one description: the WSDL and every WSDL and XSD file it
//! refers to, directly or through another one.
//!
//! `Files` only says what is still missing (`wanted`); who fetches it decides
//! where a connection may go. Files that came together in a ZIP refer to each
//! other by path and are never fetched.

use std::collections::{HashSet, VecDeque};
use std::io::{Cursor, Read};

use roxmltree::Node;
use url::Url;

use crate::read::{self, ReadError, DESCRIPTION};

pub const MAX_FILES: usize = 50;
pub const MAX_TOTAL_BYTES: usize = 8 << 20;
/// Different places one file may refer to, and the length of each.
const MAX_REFERENCES: usize = 200;
const MAX_REFERENCE_BYTES: usize = 2_000;

pub const WSDL: &str = "http://schemas.xmlsoap.org/wsdl/";
pub const WSDL2: &str = "http://www.w3.org/ns/wsdl";
pub const XSD: &str = "http://www.w3.org/2001/XMLSchema";

/// Root of the files that came in one upload.
const UPLOAD: &str = "upload:///";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DescriptionError {
    #[error("{file}: {error}")]
    Read { file: String, error: ReadError },
    #[error("this is not a WSDL description")]
    NotWsdl,
    #[error("this is a WSDL 2.0 description; only WSDL 1.1 is read")]
    Wsdl2,
    #[error("the archive cannot be read")]
    Archive,
    #[error("the archive describes more than one service: {}", .0.join(", "))]
    ManyServices(Vec<String>),
    /// Files the description refers to and nobody can give.
    #[error("the description refers to files that are not there: {}", .0.join(", "))]
    Missing(Vec<String>),
    #[error("the description has more than {MAX_FILES} files, more than 8 MB or too much in them")]
    TooLarge,
    #[error("the description has no operation that can be called with SOAP over HTTP")]
    NoSoap,
    #[error("the description contradicts itself: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub location: Url,
    pub text: String,
}

/// The first file is the one the description starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    list: Vec<File>,
    wanted: VecDeque<Url>,
    missing: Vec<String>,
}

impl Files {
    /// A description published at `location`.
    pub fn at(
        location: Url,
        bytes: &[u8],
        charset: Option<&str>,
    ) -> Result<Files, DescriptionError> {
        let mut files = Files {
            list: Vec::new(),
            wanted: VecDeque::new(),
            missing: Vec::new(),
        };
        files.add(location, bytes, charset)?;
        files.check_start()?;
        Ok(files)
    }

    /// A description somebody has as one file or as a ZIP of files.
    pub fn uploaded(name: &str, bytes: &[u8]) -> Result<Files, DescriptionError> {
        let mut parts = if bytes.starts_with(b"PK\x03\x04") {
            unpack(bytes)?
        } else {
            vec![(name.to_string(), bytes.to_vec())]
        };
        parts.retain(|(name, _)| is_description(name));
        if parts.is_empty() {
            return Err(DescriptionError::NotWsdl);
        }
        let mut list = Vec::with_capacity(parts.len());
        for (name, bytes) in &parts {
            let mut location = Url::parse(UPLOAD).expect("a constant address");
            location.set_path(name);
            list.push(File {
                location,
                text: read::decode(bytes, None, &DESCRIPTION).map_err(broken(name))?,
            });
        }
        let start = start_of(&list)?;
        list.swap(0, start);
        let mut files = Files {
            list,
            wanted: VecDeque::new(),
            missing: Vec::new(),
        };
        files.check_size()?;
        for index in 0..files.list.len() {
            files.look_for_references(index)?;
        }
        Ok(files)
    }

    /// The same files, read before.
    pub fn restored(list: Vec<File>) -> Files {
        Files {
            list,
            wanted: VecDeque::new(),
            missing: Vec::new(),
        }
    }

    /// The next file to fetch. It is asked for once: give it to `add`, or say
    /// that it is not to be had with `give_up`.
    pub fn wanted(&mut self) -> Option<Url> {
        self.wanted.pop_front()
    }

    pub fn give_up(&mut self, location: &Url) {
        self.missing.push(location.to_string());
    }

    pub fn add(
        &mut self,
        location: Url,
        bytes: &[u8],
        charset: Option<&str>,
    ) -> Result<(), DescriptionError> {
        let text = read::decode(bytes, charset, &DESCRIPTION).map_err(broken(location.as_str()))?;
        self.list.push(File { location, text });
        self.check_size()?;
        self.look_for_references(self.list.len() - 1)
    }

    /// Every file, once nothing is missing.
    pub fn complete(&self) -> Result<&[File], DescriptionError> {
        let mut missing = self.missing.clone();
        missing.extend(self.wanted.iter().map(Url::to_string));
        if missing.is_empty() {
            Ok(&self.list)
        } else {
            missing.sort();
            missing.dedup();
            Err(DescriptionError::Missing(missing))
        }
    }

    fn is_missing(&self, name: &str) -> bool {
        self.missing.iter().any(|missing| missing == name)
    }

    fn check_start(&self) -> Result<(), DescriptionError> {
        start_of(&self.list).map(|_| ())
    }

    fn check_size(&self) -> Result<(), DescriptionError> {
        let bytes: usize = self.list.iter().map(|file| file.text.len()).sum();
        let files = self.list.len() + self.wanted.len() + self.missing.len();
        if files > MAX_FILES || bytes > MAX_TOTAL_BYTES {
            return Err(DescriptionError::TooLarge);
        }
        Ok(())
    }

    fn look_for_references(&mut self, index: usize) -> Result<(), DescriptionError> {
        let file = &self.list[index];
        let document = parse(file)?;
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        let references = references(document.root_element());
        let references: Vec<_> = references.filter(|place| seen.insert(*place)).collect();
        let long = |place: &&str| place.len() > MAX_REFERENCE_BYTES;
        if references.len() > MAX_REFERENCES || references.iter().any(long) {
            return Err(DescriptionError::TooLarge);
        }
        for reference in references {
            if find(&self.list, &file.location, reference).is_some() {
                continue;
            }
            match file.location.join(reference) {
                Ok(url) if matches!(url.scheme(), "http" | "https") => found.push(Ok(url)),
                _ => found.push(Err(reference.to_string())),
            }
        }
        for reference in found {
            match reference {
                Ok(url) if self.wanted.contains(&url) || self.is_missing(url.as_str()) => {}
                Ok(url) => self.wanted.push_back(url),
                Err(name) if self.is_missing(&name) => {}
                Err(name) => self.missing.push(name),
            }
        }
        self.check_size()
    }
}

fn broken(file: &str) -> impl Fn(ReadError) -> DescriptionError + '_ {
    move |error| DescriptionError::Read {
        file: file.to_string(),
        error,
    }
}

pub(crate) fn parse(file: &File) -> Result<roxmltree::Document<'_>, DescriptionError> {
    read::parse(&file.text, &DESCRIPTION).map_err(broken(shown(&file.location)))
}

/// A file of an upload by its path, any other by its address.
fn shown(location: &Url) -> &str {
    let whole = location.as_str();
    whole.strip_prefix(UPLOAD).unwrap_or(whole)
}

/// The file `reference` means when it stands in the file at `from`. An address
/// in an uploaded file also means the file of that name in the same upload:
/// a description saved from a server keeps the addresses it had there.
pub(crate) fn find(files: &[File], from: &Url, reference: &str) -> Option<usize> {
    let url = from.join(reference).ok()?;
    if let Some(index) = files.iter().position(|file| file.location == url) {
        return Some(index);
    }
    if !from.as_str().starts_with(UPLOAD) {
        return None;
    }
    let name = url.path_segments()?.next_back()?.to_string();
    let same_name = |file: &File| {
        let last = file
            .location
            .path_segments()
            .and_then(|mut parts| parts.next_back());
        last == Some(name.as_str())
    };
    let mut named = files.iter().enumerate().filter(|(_, file)| same_name(file));
    match (named.next(), named.next()) {
        (Some((index, _)), None) if !name.is_empty() => Some(index),
        _ => None,
    }
}

/// Where the elements of a WSDL or an XSD file say another file lies.
fn references<'a>(root: Node<'a, 'a>) -> impl Iterator<Item = &'a str> {
    root.descendants()
        .filter_map(reference)
        .filter(|place| !place.is_empty())
}

pub(crate) fn reference<'a>(node: Node<'a, 'a>) -> Option<&'a str> {
    let name = node.tag_name();
    match (name.namespace(), name.name()) {
        (Some(WSDL), "import") => node.attribute("location"),
        (Some(XSD), "import" | "include" | "redefine") => node.attribute("schemaLocation"),
        _ => None,
    }
    .map(str::trim)
}

/// Which file the description starts from: the one with the service, which no
/// other one refers to.
fn start_of(files: &[File]) -> Result<usize, DescriptionError> {
    let mut starts = Vec::new();
    let mut second_version = false;
    for (index, file) in files.iter().enumerate() {
        let document = parse(file)?;
        let root = document.root_element();
        second_version |= root.has_tag_name((WSDL2, "description"));
        if root.has_tag_name((WSDL, "definitions")) {
            let serves = root
                .children()
                .any(|node| node.has_tag_name((WSDL, "service")));
            starts.push((index, serves));
        }
    }
    if starts.len() > 1 {
        starts.retain(|(_, serves)| *serves);
    }
    match starts.as_slice() {
        [(index, _)] => Ok(*index),
        [] if second_version => Err(DescriptionError::Wsdl2),
        [] => Err(DescriptionError::NotWsdl),
        many => Err(DescriptionError::ManyServices(
            many.iter()
                .map(|(index, _)| shown(&files[*index].location).to_string())
                .collect(),
        )),
    }
}

fn is_description(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".wsdl", ".xsd", ".xml"]
        .iter()
        .any(|end| name.ends_with(end))
}

/// The files of a ZIP. What the archive says about their size is not believed.
fn unpack(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, DescriptionError> {
    let bad = |_| DescriptionError::Archive;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(bad)?;
    let names: Vec<String> = archive.file_names().map(str::to_string).collect();
    let mut left = MAX_TOTAL_BYTES as u64;
    let mut files = Vec::new();
    for name in names.into_iter().filter(|name| is_description(name)) {
        if files.len() == MAX_FILES {
            return Err(DescriptionError::TooLarge);
        }
        let mut content = Vec::new();
        archive
            .by_name(&name)
            .map_err(bad)?
            .take(left + 1)
            .read_to_end(&mut content)
            .map_err(|_| DescriptionError::Archive)?;
        left = left
            .checked_sub(content.len() as u64)
            .ok_or(DescriptionError::TooLarge)?;
        files.push((name, content));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    const START: &str = r#"<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:x="http://www.w3.org/2001/XMLSchema">
        <import namespace="urn:a" location="czesci/a.wsdl"/>
        <types><x:schema><x:include schemaLocation="../typy.xsd"/><x:import namespace="urn:known"/></x:schema></types>
        <service name="S"/></definitions>"#;
    const PART: &str = r#"<definitions xmlns="http://schemas.xmlsoap.org/wsdl/"/>"#;
    const TYPES: &str = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"><include schemaLocation="typy.xsd"/></schema>"#;

    fn zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            archive
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(text.as_bytes()).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    #[test]
    fn a_published_description_asks_for_each_file_once() {
        let at = Url::parse("https://a.example/uslugi/opis.wsdl?v=1").unwrap();
        let mut files = Files::at(at, START.as_bytes(), None).unwrap();
        let part = files.wanted().unwrap();
        assert_eq!(part.as_str(), "https://a.example/uslugi/czesci/a.wsdl");
        files.add(part, PART.as_bytes(), None).unwrap();
        let types = files.wanted().unwrap();
        assert_eq!(types.as_str(), "https://a.example/typy.xsd");
        assert_eq!(files.wanted(), None);
        files.add(types.clone(), TYPES.as_bytes(), None).unwrap();
        assert_eq!(
            files.wanted(),
            None,
            "a file that includes itself is not asked for again"
        );
        assert_eq!(files.complete().unwrap().len(), 3);
        files.give_up(&types);
        assert_eq!(
            files.complete(),
            Err(DescriptionError::Missing(vec![types.to_string()]))
        );
    }

    #[test]
    fn the_files_of_an_archive_find_each_other() {
        let full = zip(&[
            ("opis/czesci/a.wsdl", PART),
            ("opis/glowny.wsdl", START),
            ("typy.xsd", TYPES),
            ("czytaj.txt", "<!DOCTYPE a>"),
        ]);
        let files = Files::uploaded("paczka.zip", &full).unwrap();
        let list = files.complete().unwrap();
        assert_eq!(list.len(), 3);
        assert!(list[0].location.path().ends_with("glowny.wsdl"));

        let part = zip(&[("opis/glowny.wsdl", START), ("typy.xsd", TYPES)]);
        let files = Files::uploaded("paczka.zip", &part).unwrap();
        assert_eq!(
            files.complete(),
            Err(DescriptionError::Missing(vec!["czesci/a.wsdl".into()]))
        );
    }

    #[test]
    fn a_saved_description_with_addresses_uses_the_files_beside_it() {
        let start = START
            .replace("czesci/a.wsdl", "http://10.0.0.1/s?wsdl")
            .replace("../typy.xsd", "https://a.example/x/typy.xsd");
        let mut files =
            Files::uploaded("x.zip", &zip(&[("g.wsdl", &start), ("typy.xsd", TYPES)])).unwrap();
        assert_eq!(files.wanted().unwrap().as_str(), "http://10.0.0.1/s?wsdl");
        assert_eq!(files.wanted(), None);
    }

    #[test]
    fn a_reference_never_leads_to_the_disk_of_the_server() {
        let start = START
            .replace("czesci/a.wsdl", "file:///etc/passwd")
            .replace("../typy.xsd", "ftp://a.example/typy.xsd");
        let at = Url::parse("https://a.example/s?wsdl").unwrap();
        let mut files = Files::at(at, start.as_bytes(), None).unwrap();
        assert_eq!(files.wanted(), None);
        assert_eq!(
            files.complete(),
            Err(DescriptionError::Missing(vec![
                "file:///etc/passwd".into(),
                "ftp://a.example/typy.xsd".into()
            ]))
        );
    }

    #[test]
    fn what_is_no_description_says_what_it_is() {
        let upload = |text: &str| Files::uploaded("a.wsdl", text.as_bytes()).unwrap_err();
        assert_eq!(upload("<html/>"), DescriptionError::NotWsdl);
        assert_eq!(
            upload(r#"<description xmlns="http://www.w3.org/ns/wsdl"/>"#),
            DescriptionError::Wsdl2
        );
        assert_eq!(
            upload("{}"),
            DescriptionError::Read {
                file: "a.wsdl".into(),
                error: ReadError::Malformed
            }
        );
        let two = zip(&[("a.wsdl", START), ("b.wsdl", START)]);
        assert!(matches!(
            Files::uploaded("x.zip", &two),
            Err(DescriptionError::ManyServices(names)) if names.len() == 2
        ));
        assert_eq!(
            Files::uploaded("x.zip", b"PK\x03\x04broken").unwrap_err(),
            DescriptionError::Archive
        );
    }

    #[test]
    fn an_archive_cannot_grow_past_the_limit() {
        let bomb = zip(&[
            ("a.wsdl", START),
            ("b.xsd", &" ".repeat(MAX_TOTAL_BYTES + 1)),
        ]);
        assert!(bomb.len() < 100_000);
        assert_eq!(
            Files::uploaded("x.zip", &bomb).unwrap_err(),
            DescriptionError::TooLarge
        );
        let many: Vec<(String, &str)> = (0..=MAX_FILES)
            .map(|n| (format!("{n}.xsd"), TYPES))
            .collect();
        let many: Vec<(&str, &str)> = many.iter().map(|(n, t)| (n.as_str(), *t)).collect();
        assert_eq!(
            Files::uploaded("x.zip", &zip(&many)).unwrap_err(),
            DescriptionError::TooLarge
        );
    }
}
