// ===== File: fhir/schemas.rs - the published schemas, for systems that ask for them =====
//
// The program checks against the definitions, which say more. Other systems check with
// XML Schema, Schematron or JSON Schema, and a hospital without internet gets the files
// from here.

use std::io::{BufRead, BufReader};

use serde::Deserialize;

static R4: &[u8] = include_bytes!("../../data/fhir-r4-schemas.ndjson.zst");

#[derive(Debug, Deserialize)]
pub struct Schema {
    pub name: String,
    pub text: String,
}

/// All 300 files as HL7 published them, unpacked one at a time.
pub fn schemas() -> impl Iterator<Item = std::io::Result<Schema>> {
    let lines = zstd::Decoder::new(R4).map(|unpacked| BufReader::new(unpacked).lines());
    let (lines, wrong) = match lines {
        Ok(lines) => (Some(lines), None),
        Err(error) => (None, Some(Err(error))),
    };
    let read = |line: std::io::Result<String>| Ok(serde_json::from_str(&line?)?);
    wrong
        .into_iter()
        .chain(lines.into_iter().flatten().map(read))
}
