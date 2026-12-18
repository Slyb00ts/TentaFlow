// =============================================================================
// File: documents/fonts.rs - bundled and uploaded fonts of the document engine
// Purpose: the engine runs on phones without system fonts, so every font it
//          lays out with is either compiled into the binary (Source Sans 3 as
//          the default look, DejaVu Sans for glyph coverage) or an uploaded
//          brand font read from the document file store. Parsing the bundled
//          ones once keeps a render from re-reading 3 MB of font tables.
// =============================================================================

use std::sync::OnceLock;

use typst::foundations::Bytes;
use typst::text::{Font, FontStyle, FontWeight};

use super::RenderContext;

/// Family the default brand kit writes with. Bundled, so it is always there.
pub const DEFAULT_FAMILY: &str = "Source Sans 3";

/// Last resort of every font list: covers Latin, Greek and Cyrillic glyphs a
/// brand font may lack.
pub const FALLBACK_FAMILY: &str = "DejaVu Sans";

const BUNDLED: &[&[u8]] = &[
    include_bytes!("../../assets/fonts/source-sans-3/SourceSans3-Regular.ttf"),
    include_bytes!("../../assets/fonts/source-sans-3/SourceSans3-It.ttf"),
    include_bytes!("../../assets/fonts/source-sans-3/SourceSans3-Semibold.ttf"),
    include_bytes!("../../assets/fonts/source-sans-3/SourceSans3-Bold.ttf"),
    include_bytes!("../../assets/fonts/source-sans-3/SourceSans3-BoldIt.ttf"),
    include_bytes!("../../assets/fonts/dejavu/DejaVuSans.ttf"),
    include_bytes!("../../assets/fonts/dejavu/DejaVuSans-Bold.ttf"),
    include_bytes!("../../assets/fonts/dejavu/DejaVuSans-Oblique.ttf"),
    include_bytes!("../../assets/fonts/dejavu/DejaVuSans-BoldOblique.ttf"),
];

/// Raw bytes of the bundled default family in the four faces an office
/// file can embed.
fn bundled_default_files() -> [FaceFile<'static>; 4] {
    [
        FaceFile {
            bytes: BUNDLED[0],
            bold: false,
            italic: false,
        },
        FaceFile {
            bytes: BUNDLED[3],
            bold: true,
            italic: false,
        },
        FaceFile {
            bytes: BUNDLED[1],
            bold: false,
            italic: true,
        },
        FaceFile {
            bytes: BUNDLED[4],
            bold: true,
            italic: true,
        },
    ]
}

/// One face of a family an office file embeds.
#[derive(Clone, Copy)]
pub struct FaceFile<'a> {
    pub bytes: &'a [u8],
    pub bold: bool,
    pub italic: bool,
}

pub struct EmbedFamily<'a> {
    pub family: String,
    pub faces: Vec<FaceFile<'a>>,
}

impl EmbedFamily<'_> {
    pub fn face(&self, bold: bool, italic: bool) -> Option<&[u8]> {
        self.faces
            .iter()
            .find(|f| f.bold == bold && f.italic == italic)
            .map(|f| f.bytes)
    }
}

/// The font families a DOCX/PPTX carries inside, so it reads in the brand's
/// fonts on a machine without them. Uploaded fonts need the admin's license
/// confirmation; the bundled default family is free to embed, and is added
/// only where the file's look comes from the brand kit (`with_default`), not
/// from a client template with fonts of its own.
pub fn families_to_embed<'a>(ctx: &RenderContext<'a>, with_default: bool) -> Vec<EmbedFamily<'a>> {
    let brand = ctx.brand;
    let mut families: Vec<EmbedFamily<'a>> = Vec::new();
    if brand.fonts_license_confirmed {
        for f in &ctx.assets.font_files {
            let face = FaceFile {
                bytes: &f.bytes,
                bold: f.bold,
                italic: f.italic,
            };
            match families
                .iter_mut()
                .find(|e| e.family.eq_ignore_ascii_case(&f.family))
            {
                Some(e) => e.faces.push(face),
                None => families.push(EmbedFamily {
                    family: f.family.clone(),
                    faces: vec![face],
                }),
            }
        }
    }
    let default_used = brand.body_font.eq_ignore_ascii_case(DEFAULT_FAMILY)
        || brand.heading_font.eq_ignore_ascii_case(DEFAULT_FAMILY);
    if with_default
        && default_used
        && !families
            .iter()
            .any(|e| e.family.eq_ignore_ascii_case(DEFAULT_FAMILY))
    {
        families.push(EmbedFamily {
            family: DEFAULT_FAMILY.to_string(),
            faces: bundled_default_files().to_vec(),
        });
    }
    families
}

pub fn bundled() -> &'static [Font] {
    static FONTS: OnceLock<Vec<Font>> = OnceLock::new();
    FONTS.get_or_init(|| {
        BUNDLED
            .iter()
            .flat_map(|bytes| Font::iter(Bytes::new(*bytes)))
            .collect()
    })
}

pub fn is_bundled_family(family: &str) -> bool {
    bundled()
        .iter()
        .any(|f| f.info().family.eq_ignore_ascii_case(family))
}

/// What an uploaded font file says about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct FontFacts {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
}

/// Reads family, weight and style from a TTF/OTF file. `None` when the bytes
/// are not a font the engine can lay out with.
pub fn inspect(bytes: &[u8]) -> Option<FontFacts> {
    let font = Font::new(Bytes::new(bytes.to_vec()), 0)?;
    let info = font.info();
    Some(FontFacts {
        family: info.family.clone(),
        bold: info.variant.weight >= FontWeight::SEMIBOLD,
        italic: info.variant.style != FontStyle::Normal,
    })
}

/// Parses uploaded font files; a file that is no font is skipped (it was
/// checked at upload, so this only guards against a damaged store).
pub fn parse_uploaded(files: &[Vec<u8>]) -> Vec<Font> {
    files
        .iter()
        .flat_map(|bytes| Font::iter(Bytes::new(bytes.clone())))
        .collect()
}

// ---- Embedded OpenType -------------------------------------------------------

/// Wraps a TrueType font into an uncompressed Embedded OpenType file
/// (version 0x00020001, W3C EOT submission): the form PowerPoint reads from
/// a `.fntdata` part. `None` for a file that is not a TrueType-outline font
/// with the OS/2, head and name tables the header is filled from; PowerPoint
/// does not render CFF (`OTTO`) outlines from an embedded font.
pub fn eot(ttf: &[u8]) -> Option<Vec<u8>> {
    let tables = SfntTables::read(ttf)?;
    let os2 = tables.get(b"OS/2")?;
    let head = tables.get(b"head")?;
    let name = tables.get(b"name")?;
    if os2.len() < 86 || head.len() < 12 {
        return None;
    }
    let family = name_utf16le(name, 1)?;
    let style = name_utf16le(name, 2).unwrap_or_default();
    let version = name_utf16le(name, 5).unwrap_or_default();
    let full = name_utf16le(name, 4).unwrap_or_else(|| family.clone());

    let mut out = Vec::with_capacity(ttf.len() + 256);
    out.extend_from_slice(&[0; 4]); // EOTSize, set at the end
    out.extend_from_slice(&(ttf.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x0002_0001u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Flags: no subset, MTX or XOR
    out.extend_from_slice(&os2[32..42]); // PANOSE
    out.push(1); // DEFAULT_CHARSET
    out.push(u8::from(be16(os2, 62)? & 1 == 1)); // fsSelection ITALIC
    out.extend_from_slice(&u32::from(be16(os2, 4)?).to_le_bytes()); // usWeightClass
    out.extend_from_slice(&be16(os2, 8)?.to_le_bytes()); // fsType
    out.extend_from_slice(&0x504Cu16.to_le_bytes()); // magic
    for at in [42, 46, 50, 54, 78, 82] {
        out.extend_from_slice(&be32(os2, at)?.to_le_bytes()); // Unicode + code page ranges
    }
    out.extend_from_slice(&be32(head, 8)?.to_le_bytes()); // checkSumAdjustment
    out.extend_from_slice(&[0; 16]); // Reserved1-4
    for text in [&family, &style, &version, &full] {
        out.extend_from_slice(&[0; 2]); // padding
        out.extend_from_slice(&u16::try_from(text.len()).ok()?.to_le_bytes());
        out.extend_from_slice(text);
    }
    out.extend_from_slice(&[0; 2]); // Padding5
    out.extend_from_slice(&0u16.to_le_bytes()); // RootStringSize: no URL restriction
    out.extend_from_slice(ttf);
    let size = u32::try_from(out.len()).ok()?;
    out[..4].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

struct SfntTables<'a> {
    data: &'a [u8],
    records: Vec<([u8; 4], usize, usize)>,
}

impl<'a> SfntTables<'a> {
    fn read(data: &'a [u8]) -> Option<Self> {
        if be32(data, 0)? != 0x0001_0000 {
            return None;
        }
        let count = usize::from(be16(data, 4)?);
        let records = (0..count)
            .map(|i| {
                let at = 12 + i * 16;
                let tag: [u8; 4] = data.get(at..at + 4)?.try_into().ok()?;
                let offset = be32(data, at + 8)? as usize;
                let len = be32(data, at + 12)? as usize;
                Some((tag, offset, len))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { data, records })
    }

    fn get(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        let (_, offset, len) = self.records.iter().find(|(t, _, _)| t == tag)?;
        self.data.get(*offset..offset.checked_add(*len)?)
    }
}

/// A name record as UTF-16LE, from the Windows Unicode records (US English
/// first), which hold UTF-16BE.
fn name_utf16le(table: &[u8], name_id: u16) -> Option<Vec<u8>> {
    let count = usize::from(be16(table, 2)?);
    let strings = usize::from(be16(table, 4)?);
    let mut best: Option<(bool, usize, usize)> = None;
    for i in 0..count {
        let at = 6 + i * 12;
        let (platform, encoding, language, id) = (
            be16(table, at)?,
            be16(table, at + 2)?,
            be16(table, at + 4)?,
            be16(table, at + 6)?,
        );
        if platform != 3 || !matches!(encoding, 0 | 1 | 10) || id != name_id {
            continue;
        }
        let us = language == 0x0409;
        if best.is_none_or(|(b, _, _)| us && !b) {
            best = Some((
                us,
                usize::from(be16(table, at + 8)?),
                usize::from(be16(table, at + 10)?),
            ));
        }
    }
    let (_, len, offset) = best?;
    let start = strings.checked_add(offset)?;
    let raw = table.get(start..start.checked_add(len)?)?;
    Some(raw.chunks_exact(2).flat_map(|p| [p[1], p[0]]).collect())
}

fn be16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}
