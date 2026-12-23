//! What a stored file is, told from its content: the first and the last
//! [`END`] bytes, never the name and never the whole file. The name only
//! says what the file claims to be, so that one claiming to be something
//! else is found out.
//!
//! A file is always stored, whatever is said here. One that is cut short,
//! damaged or no known kind gets a [`Doubt`] with the reason instead of a
//! kind. Damage in the middle of a large file is outside what its ends show.

use std::io::{ErrorKind, Read};

use bytes::Bytes;
use flate2::read::MultiGzDecoder;
use serde::{Deserialize, Serialize};

/// Bytes looked at on each end of a file, and the most a packed beginning is
/// inflated to. A BGZF block is never longer, so the last one is seen whole.
pub const END: usize = 64 << 10;

/// The kinds a file is recognised as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Fastq,
    Bam,
    Cram,
    Vcf,
    Bcf,
    Dicom,
    Png,
    Jpeg,
    Gif,
    Tiff,
    Webp,
    Bmp,
    Jp2,
    Heic,
}

/// Stored instead of a kind for a file with a [`Doubt`].
pub const UNRECOGNISED: &str = "unrecognised";

impl Kind {
    pub const ALL: [Kind; 14] = [
        Kind::Fastq,
        Kind::Bam,
        Kind::Cram,
        Kind::Vcf,
        Kind::Bcf,
        Kind::Dicom,
        Kind::Png,
        Kind::Jpeg,
        Kind::Gif,
        Kind::Tiff,
        Kind::Webp,
        Kind::Bmp,
        Kind::Jp2,
        Kind::Heic,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Fastq => "fastq",
            Kind::Bam => "bam",
            Kind::Cram => "cram",
            Kind::Vcf => "vcf",
            Kind::Bcf => "bcf",
            Kind::Dicom => "dicom",
            Kind::Png => "png",
            Kind::Jpeg => "jpeg",
            Kind::Gif => "gif",
            Kind::Tiff => "tiff",
            Kind::Webp => "webp",
            Kind::Bmp => "bmp",
            Kind::Jp2 => "jp2",
            Kind::Heic => "heic",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// What the name of a file claims it is.
    fn named(name: &str) -> Option<Self> {
        let name = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
        let bare = [".gz", ".bgz", ".bgzf"]
            .iter()
            .find_map(|p| name.strip_suffix(p))
            .unwrap_or(&name);
        Some(match bare.rsplit_once('.')?.1 {
            "fastq" | "fq" => Kind::Fastq,
            "bam" => Kind::Bam,
            "cram" => Kind::Cram,
            "vcf" | "gvcf" => Kind::Vcf,
            "bcf" => Kind::Bcf,
            "dcm" | "dicom" => Kind::Dicom,
            "png" => Kind::Png,
            "jpg" | "jpeg" => Kind::Jpeg,
            "gif" => Kind::Gif,
            "tif" | "tiff" => Kind::Tiff,
            "webp" => Kind::Webp,
            "bmp" => Kind::Bmp,
            "jp2" | "j2k" => Kind::Jp2,
            "heic" | "heif" => Kind::Heic,
            _ => return None,
        })
    }
}

/// How the content is packed on the outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Packing {
    Gzip,
    /// BGZF: gzip in blocks, as `bgzip` and the BAM format write it.
    Bgzip,
}

impl Packing {
    pub fn as_str(self) -> &'static str {
        match self {
            Packing::Gzip => "gzip",
            Packing::Bgzip => "bgzip",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "gzip" => Some(Packing::Gzip),
            "bgzip" => Some(Packing::Bgzip),
            _ => None,
        }
    }
}

/// Why a file has no kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    Empty,
    /// None of the known kinds, and the name claims none.
    Unknown,
    /// The name claims a kind; the content is none of the known ones.
    NotWhatNamed,
    /// The name claims one kind, the content is another.
    AnotherKind,
    /// Begins as a file of its kind and does not end like one.
    Truncated,
    /// Begins as a file of its kind and goes on in a way none does.
    Damaged,
    /// Stored earlier under the client's own key: nobody here can read it.
    CustomerKey,
}

impl Why {
    pub fn as_str(self) -> &'static str {
        match self {
            Why::Empty => "empty",
            Why::Unknown => "unknown",
            Why::NotWhatNamed => "not_what_named",
            Why::AnotherKind => "another_kind",
            Why::Truncated => "truncated",
            Why::Damaged => "damaged",
            Why::CustomerKey => "customer_key",
        }
    }
}

/// Why a file is not recognised, with what its content and its name say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Doubt {
    pub why: Why,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looks: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named: Option<Kind>,
}

/// What a file is: a kind, or a doubt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Class {
    pub kind: Result<Kind, Doubt>,
    pub packing: Option<Packing>,
}

impl Class {
    /// Of a file stored under a key only its client has.
    pub fn unreadable(name: &str) -> Self {
        Self {
            kind: Err(Doubt {
                why: Why::CustomerKey,
                looks: None,
                named: Kind::named(name),
            }),
            packing: None,
        }
    }

    /// The kind's name, or [`UNRECOGNISED`].
    pub fn kind_str(&self) -> &'static str {
        match &self.kind {
            Ok(k) => k.as_str(),
            Err(_) => UNRECOGNISED,
        }
    }
}

/// The two ends of a file, taken while it is written.
#[derive(Default)]
pub struct Ends {
    head: Vec<u8>,
    tail: Vec<u8>,
    size: u64,
}

impl Ends {
    pub fn new(head: Vec<u8>, tail: Vec<u8>, size: u64) -> Self {
        Self { head, tail, size }
    }

    /// The next piece of the file. Only its last [`END`] bytes are copied, so
    /// pieces of a megabyte cost next to nothing.
    pub fn feed(&mut self, parts: &[Bytes]) {
        let len: usize = parts.iter().map(Bytes::len).sum();
        self.size += len as u64;
        for p in parts {
            let room = END - self.head.len();
            if room == 0 {
                break;
            }
            self.head.extend_from_slice(&p[..p.len().min(room)]);
        }
        let over = (self.tail.len() + len).saturating_sub(END);
        self.tail.drain(..over.min(self.tail.len()));
        let mut skip = len.saturating_sub(END);
        for p in parts {
            let from = skip.min(p.len());
            skip -= from;
            self.tail.extend_from_slice(&p[from..]);
        }
    }

    /// What the file is; `name` is its key.
    pub fn classify(&self, name: &str) -> Class {
        let named = Kind::named(name);
        let mut packing = None;
        let kind = if self.size == 0 {
            Err((Why::Empty, None))
        } else if self.head.starts_with(&GZIP) {
            let bgzip = bgzf_block(&self.head).is_some();
            packing = Some(if bgzip { Packing::Bgzip } else { Packing::Gzip });
            self.packed(named, bgzip)
        } else {
            let whole = self.size <= END as u64;
            judge(
                &Content {
                    head: &self.head,
                    whole,
                    tail: Some(&self.tail),
                    size: Some(self.size),
                },
                named,
            )
        };
        let kind = match (kind, named) {
            (Ok(k) | Err((_, Some(k))), Some(n)) if k != n => Err((Why::AnotherKind, Some(k))),
            (Err((Why::Unknown, None)), Some(_)) => Err((Why::NotWhatNamed, None)),
            (k, _) => k,
        };
        Class {
            kind: kind.map_err(|(why, looks)| Doubt { why, looks, named }),
            packing,
        }
    }

    fn packed(&self, named: Option<Kind>, bgzip: bool) -> Verdict {
        let all = self.size <= END as u64;
        let Inflated { bytes, end } = inflate(&self.head, all);
        let whole = end == InflateEnd::Done;
        let kind = judge(
            &Content {
                head: &bytes,
                whole,
                tail: whole.then_some(bytes.as_slice()),
                size: whole.then_some(bytes.len() as u64),
            },
            named,
        );
        let cut_here = end == InflateEnd::OutOfInput && all;
        match kind {
            // Broken before anything could be told: the packing is what is
            // known to be damaged.
            Err((Why::Unknown, None)) if end == InflateEnd::Broken => Err((Why::Damaged, None)),
            Err((Why::Unknown, None)) if cut_here => Err((Why::Truncated, None)),
            Err(e) => Err(e),
            Ok(k) if end == InflateEnd::Broken => Err((Why::Damaged, Some(k))),
            Ok(k) if cut_here => Err((Why::Truncated, Some(k))),
            Ok(k) if bgzip => match bgzf_end(&self.tail) {
                BgzfEnd::Marked => Ok(k),
                // Sequencers write FASTQ in such blocks without the marker;
                // for the others its absence means a file cut between blocks.
                BgzfEnd::BetweenBlocks if k == Kind::Fastq => Ok(k),
                BgzfEnd::BetweenBlocks | BgzfEnd::Inside => Err((Why::Truncated, Some(k))),
            },
            Ok(k) => Ok(k),
        }
    }
}

/// The kind, or why there is none and what the content looks like.
type Verdict = Result<Kind, (Why, Option<Kind>)>;

const GZIP: [u8; 3] = [0x1f, 0x8b, 0x08];

/// The empty block `bgzip` and every BAM writer end a file with.
const BGZF_EOF: [u8; 28] = [
    0x1f, 0x8b, 0x08, 0x04, 0, 0, 0, 0, 0, 0xff, 0x06, 0, 0x42, 0x43, 0x02, 0, 0x1b, 0, 0x03, 0, 0,
    0, 0, 0, 0, 0, 0, 0,
];

/// The container that ends a CRAM 3 file, and a CRAM 2.1 one.
const CRAM3_EOF: [u8; 38] = [
    0x0f, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0x0f, 0xe0, 0x45, 0x4f, 0x46, 0, 0, 0, 0, 0x01, 0, 0x05,
    0xbd, 0xd9, 0x4f, 0, 0x01, 0, 0x06, 0x06, 0x01, 0, 0x01, 0, 0x01, 0, 0xee, 0x63, 0x01, 0x4b,
];
const CRAM21_EOF: [u8; 30] = [
    0x0b, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0x0f, 0xe0, 0x45, 0x4f, 0x46, 0, 0, 0, 0, 0x01, 0, 0,
    0x01, 0, 0x06, 0x06, 0x01, 0, 0x01, 0, 0x01, 0,
];

/// Length of the BGZF block `b` begins with.
fn bgzf_block(b: &[u8]) -> Option<usize> {
    let h = b.get(..18)?;
    let fits = h.starts_with(&GZIP) && h[3] & 4 != 0 && h[12..16] == [b'B', b'C', 2, 0];
    fits.then(|| u16::from_le_bytes([h[16], h[17]]) as usize + 1)
}

#[derive(PartialEq, Eq)]
enum BgzfEnd {
    Marked,
    BetweenBlocks,
    Inside,
}

fn bgzf_end(tail: &[u8]) -> BgzfEnd {
    if tail.ends_with(&BGZF_EOF) {
        return BgzfEnd::Marked;
    }
    let closes = (0..tail.len())
        .filter(|&i| tail[i] == GZIP[0])
        .any(|i| bgzf_block(&tail[i..]).is_some_and(|len| i + len == tail.len()));
    if closes {
        BgzfEnd::BetweenBlocks
    } else {
        BgzfEnd::Inside
    }
}

#[derive(PartialEq, Eq)]
enum InflateEnd {
    /// The whole content is here.
    Done,
    /// There is more than [`END`] bytes of it.
    Full,
    OutOfInput,
    Broken,
}

struct Inflated {
    bytes: Vec<u8>,
    end: InflateEnd,
}

/// Most a small packed file is inflated to, to learn whether it ends well.
const FOLLOWED: usize = 4 << 20;

/// `all`: `packed` is the whole file.
fn inflate(packed: &[u8], all: bool) -> Inflated {
    let mut from = MultiGzDecoder::new(packed);
    let mut bytes = vec![0u8; END];
    let (mut n, mut end) = fill(&mut from, &mut bytes);
    bytes.truncate(n);
    if all && end == InflateEnd::Full {
        let mut more = vec![0u8; END];
        while n < FOLLOWED && end == InflateEnd::Full {
            let (got, now) = fill(&mut from, &mut more);
            n += got;
            end = now;
        }
        // What is at hand is not all of the content, only its end is good.
        if end == InflateEnd::Done {
            end = InflateEnd::Full;
        }
    }
    Inflated { bytes, end }
}

fn fill(from: &mut impl Read, bytes: &mut [u8]) -> (usize, InflateEnd) {
    let mut n = 0;
    while n < bytes.len() {
        match from.read(&mut bytes[n..]) {
            Ok(0) => return (n, InflateEnd::Done),
            Ok(more) => n += more,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return (n, InflateEnd::OutOfInput),
            Err(_) => return (n, InflateEnd::Broken),
        }
    }
    (n, InflateEnd::Full)
}

/// The unpacked content as far as it is known.
struct Content<'a> {
    head: &'a [u8],
    /// `head` is all of it.
    whole: bool,
    tail: Option<&'a [u8]>,
    size: Option<u64>,
}

impl Content<'_> {
    /// Whether the end is known not to be what `ends` asks for.
    fn cut(&self, ends: impl Fn(&[u8]) -> bool) -> bool {
        self.tail.is_some_and(|t| !ends(t))
    }

    fn has_at(&self, at: usize, what: &[u8]) -> bool {
        self.head.get(at..at + what.len()) == Some(what)
    }

    fn u32_at(&self, at: usize) -> Option<u32> {
        let b = self.head.get(at..at + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Whether the content is shorter than `len`.
    fn shorter(&self, len: u64) -> bool {
        self.size.is_some_and(|s| s < len)
    }
}

fn judge(c: &Content<'_>, named: Option<Kind>) -> Verdict {
    let (kind, (truncated, damaged)) = if c.has_at(0, b"BAM\x01") {
        (Kind::Bam, bam(c))
    } else if c.has_at(0, b"BCF\x02") {
        (Kind::Bcf, bcf(c))
    } else if c.has_at(0, b"CRAM") {
        (Kind::Cram, cram(c))
    } else if c.has_at(0, VCF) {
        (Kind::Vcf, vcf(c))
    } else if c.has_at(128, b"DICM") {
        // The group of the file's own description comes right after.
        let damaged = c.head.len() >= 134 && !c.has_at(132, &[2, 0]);
        (Kind::Dicom, (c.shorter(140), damaged))
    } else if let Some(found) = image(c) {
        found
    } else if let Some(state) = fastq(c, named) {
        (Kind::Fastq, state)
    } else {
        return Err((Why::Unknown, None));
    };
    if damaged {
        Err((Why::Damaged, Some(kind)))
    } else if truncated {
        Err((Why::Truncated, Some(kind)))
    } else {
        Ok(kind)
    }
}

/// How a VCF begins, also the one in the header of a BCF.
const VCF: &[u8] = b"##fileformat=VCF";

/// (cut short, damaged).
type State = (bool, bool);

fn bam(c: &Content<'_>) -> State {
    let Some(text) = c.u32_at(4) else {
        return (c.whole, false);
    };
    let text_ok = text == 0 || c.head.get(8).is_none_or(|b| *b == b'@');
    let refs_at = 8 + text as usize;
    let refs_ok = c.u32_at(refs_at).is_none_or(|n| n <= i32::MAX as u32);
    let damaged = text > i32::MAX as u32 || !text_ok || !refs_ok;
    (c.shorter(refs_at as u64 + 4), damaged)
}

fn bcf(c: &Content<'_>) -> State {
    let Some(text) = c.u32_at(5) else {
        return (c.whole, false);
    };
    let seen = &c.head[9..];
    let n = seen.len().min(VCF.len());
    (c.shorter(9 + text as u64), seen[..n] != VCF[..n])
}

fn cram(c: &Content<'_>) -> State {
    let version = (c.head.get(4).copied(), c.head.get(5).copied());
    let cut = match version {
        (Some(3), _) => c.cut(|t| {
            t.len() >= CRAM3_EOF.len() && {
                let mut end = t[t.len() - CRAM3_EOF.len()..].to_vec();
                // Early Java writers set the upper half of this byte.
                end[8] &= 0x0f;
                end == CRAM3_EOF
            }
        }),
        (Some(2), Some(1)) => c.cut(|t| {
            t.len() >= CRAM21_EOF.len() && {
                let mut end = t[t.len() - CRAM21_EOF.len()..].to_vec();
                end[8] &= 0x0f;
                end == CRAM21_EOF
            }
        }),
        // CRAM 1 and 2.0 have no end marker.
        _ => c.shorter(26),
    };
    (cut, version.0.is_some_and(|v| !(1..=4).contains(&v)))
}

/// The columns a VCF line has at least: up to INFO.
const VCF_COLUMNS: usize = 8;

fn vcf(c: &Content<'_>) -> State {
    let mut header = false;
    let mut rest = c.head;
    while !rest.is_empty() {
        let (line, more) = match rest.iter().position(|b| *b == b'\n') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None if !c.whole => return (false, false),
            None => {
                let columns = line_columns(rest);
                let meta = rest.starts_with(b"##");
                return (meta || columns < VCF_COLUMNS, false);
            }
        };
        rest = more;
        if line.starts_with(b"##") || line.is_empty() || line == b"\r" {
            continue;
        }
        // One line names the columns, before all the others.
        if line_columns(line) < VCF_COLUMNS || header == line.starts_with(b"#CHROM") {
            return (false, true);
        }
        header = true;
    }
    (c.whole && !header, false)
}

fn line_columns(line: &[u8]) -> usize {
    line.iter().filter(|b| **b == b'\t').count() + 1
}

enum Record<'a> {
    /// A record, and what follows it.
    Whole(&'a [u8]),
    /// The content ends inside the record; what is there is as it should be.
    Open {
        bases: usize,
        plus: bool,
    },
    Bad,
}

/// `None`: no FASTQ at all.
fn fastq(c: &Content<'_>, named: Option<Kind>) -> Option<State> {
    let mut rest = c.head;
    let mut first = true;
    loop {
        if rest.iter().all(u8::is_ascii_whitespace) {
            return (!first).then_some((false, false));
        }
        match fastq_record(rest) {
            Record::Whole(more) => rest = more,
            Record::Bad if first => return None,
            Record::Bad => return Some((false, true)),
            Record::Open { bases, plus } => {
                // One read of a long-read sequencer fills all that is seen.
                let sure = plus || bases >= 200 || named == Some(Kind::Fastq);
                return (!first || (bases > 0 && sure)).then_some((c.whole, false));
            }
        }
        first = false;
    }
}

fn fastq_record(text: &[u8]) -> Record<'_> {
    fn line(t: &[u8]) -> (&[u8], Option<&[u8]>) {
        let (l, more) = match t.iter().position(|b| *b == b'\n') {
            Some(i) => (&t[..i], Some(&t[i + 1..])),
            None => (t, None),
        };
        (l.strip_suffix(b"\r").unwrap_or(l), more)
    }
    let base = |b: &u8| b.is_ascii_alphabetic() || b"*.-~0123".contains(b);
    let (mut bases, mut quality) = (0usize, 0usize);
    if text.first() != Some(&b'@') {
        return Record::Bad;
    }
    let (_, Some(mut rest)) = line(text) else {
        return Record::Open { bases, plus: false };
    };
    while rest.first() != Some(&b'+') {
        let (l, more) = line(rest);
        if !l.iter().all(base) {
            return Record::Bad;
        }
        bases += l.len();
        match more {
            Some(m) => rest = m,
            None => return Record::Open { bases, plus: false },
        }
    }
    let (_, Some(mut rest)) = line(rest) else {
        return Record::Open { bases, plus: true };
    };
    loop {
        let (l, more) = line(rest);
        quality += l.len();
        if quality > bases || !l.iter().all(|b| (b'!'..=b'~').contains(b)) {
            return Record::Bad;
        }
        match more {
            _ if quality == bases => return Record::Whole(more.unwrap_or_default()),
            Some(m) => rest = m,
            None => return Record::Open { bases, plus: true },
        }
    }
}

fn image(c: &Content<'_>) -> Option<(Kind, State)> {
    let holds = |t: &[u8], what: &[u8]| t.windows(what.len()).any(|w| w == what);
    let jpeg_end = |t: &[u8]| holds(t, &[0xff, 0xd9]);
    Some(if c.has_at(0, b"\x89PNG\r\n\x1a\n") {
        let damaged = c.head.len() >= 16 && !c.has_at(12, b"IHDR");
        let cut = c.cut(|t| holds(t, b"IEND\xae\x42\x60\x82"));
        (Kind::Png, (cut, damaged))
    } else if c.has_at(0, &[0xff, 0xd8, 0xff]) {
        (Kind::Jpeg, (c.cut(jpeg_end), false))
    } else if c.has_at(0, b"GIF87a") || c.has_at(0, b"GIF89a") {
        let closes = |t: &[u8]| t.iter().rfind(|b| **b != 0) == Some(&b';');
        (Kind::Gif, (c.cut(closes), false))
    } else if c.has_at(0, b"RIFF") && c.has_at(8, b"WEBP") {
        (Kind::Webp, (c.shorter(c.u32_at(4)? as u64 + 8), false))
    } else if c.has_at(0, b"BM") && c.u32_at(6) == Some(0) && bmp_header(c) {
        (Kind::Bmp, (c.shorter(c.u32_at(2)? as u64), false))
    } else if c.has_at(0, b"\0\0\0\x0cjP  \r\n\x87\n") {
        (Kind::Jp2, (false, false))
    } else if c.has_at(0, &[0xff, 0x4f, 0xff, 0x51]) {
        (Kind::Jp2, (c.cut(jpeg_end), false))
    } else if c.has_at(4, b"ftyp") && HEIC_BRANDS.iter().any(|b| c.has_at(8, *b)) {
        (Kind::Heic, (false, false))
    } else {
        (Kind::Tiff, tiff(c)?)
    })
}

const HEIC_BRANDS: [&[u8; 4]; 8] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1",
];

/// The sizes the picture header of a BMP comes in.
fn bmp_header(c: &Content<'_>) -> bool {
    matches!(c.u32_at(14), Some(12 | 16 | 40 | 52 | 56 | 64 | 108 | 124))
}

/// TIFF and BigTIFF, whole-slide scans among them: the directory the header
/// points to must lie inside the file.
fn tiff(c: &Content<'_>) -> Option<State> {
    let h = c.head;
    let little = c.has_at(0, b"II");
    if !little && !c.has_at(0, b"MM") {
        return None;
    }
    let number = |at: usize, len: usize| -> Option<u64> {
        let b = h.get(at..at + len)?;
        let add = |n: u64, b: &u8| (n << 8) | *b as u64;
        Some(if little {
            b.iter().rev().fold(0, add)
        } else {
            b.iter().fold(0, add)
        })
    };
    let (at, header) = match number(2, 2)? {
        42 => (number(4, 4), 8),
        43 => (number(8, 8), 16),
        _ => return None,
    };
    let Some(at) = at else {
        return Some((c.whole, false));
    };
    Some((c.shorter(at.saturating_add(2)), at < header))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use flate2::write::{DeflateEncoder, GzEncoder};
    use flate2::Compression;

    use super::*;

    pub fn gzip(b: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::fast());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }

    /// `b` in BGZF blocks of at most `block` bytes, without the end marker.
    pub fn bgzf_blocks(b: &[u8], block: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for piece in b.chunks(block) {
            let mut e = DeflateEncoder::new(Vec::new(), Compression::fast());
            e.write_all(piece).unwrap();
            let body = e.finish().unwrap();
            let mut crc = flate2::Crc::new();
            crc.update(piece);
            out.extend_from_slice(&BGZF_EOF[..16]);
            out.extend_from_slice(&((18 + body.len() + 8 - 1) as u16).to_le_bytes());
            out.extend_from_slice(&body);
            out.extend_from_slice(&crc.sum().to_le_bytes());
            out.extend_from_slice(&(piece.len() as u32).to_le_bytes());
        }
        out
    }

    pub fn bgzip(b: &[u8]) -> Vec<u8> {
        let mut out = bgzf_blocks(b, 60_000);
        out.extend_from_slice(&BGZF_EOF);
        out
    }

    /// Bytes that do not pack, the same ones every time.
    pub fn noise(n: usize) -> Vec<u8> {
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            out.push((x >> 24) as u8);
        }
        out
    }

    pub fn fastq_text(reads: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, n) in noise(reads * 100).chunks(100).enumerate() {
            let bases: Vec<u8> = n.iter().map(|b| b"ACGT"[*b as usize % 4]).collect();
            let quality: Vec<u8> = n.iter().map(|b| b'!' + b % 40).collect();
            out.extend_from_slice(format!("@run:{i} 1:N:0\n").as_bytes());
            out.extend_from_slice(&bases);
            out.extend_from_slice(b"\n+\n");
            out.extend_from_slice(&quality);
            out.push(b'\n');
        }
        out
    }

    pub fn vcf_text(rows: usize) -> Vec<u8> {
        let mut out = b"##fileformat=VCFv4.3\n##contig=<ID=1>\n\
            #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            .to_vec();
        for i in 0..rows {
            out.extend_from_slice(format!("1\t{}\t.\tA\tG\t50\tPASS\tDP=30\n", i + 1).as_bytes());
        }
        out
    }

    fn bam_content(body: usize) -> Vec<u8> {
        let text = b"@HD\tVN:1.6\n@SQ\tSN:1\tLN:1000\n";
        let mut out = b"BAM\x01".to_vec();
        out.extend_from_slice(&(text.len() as u32).to_le_bytes());
        out.extend_from_slice(text);
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(b"1\0");
        out.extend_from_slice(&1000u32.to_le_bytes());
        out.extend(noise(body));
        out
    }

    pub fn bam_file(body: usize) -> Vec<u8> {
        bgzip(&bam_content(body))
    }

    pub fn cram_file(body: usize) -> Vec<u8> {
        let mut out = b"CRAM\x03\x00sample".to_vec();
        out.resize(26, 0);
        out.extend(noise(body));
        out.extend_from_slice(&CRAM3_EOF);
        out
    }

    fn bcf_content(body: usize) -> Vec<u8> {
        let text = vcf_text(0);
        let mut out = b"BCF\x02\x02".to_vec();
        out.extend_from_slice(&(text.len() as u32 + 1).to_le_bytes());
        out.extend_from_slice(&text);
        out.push(0);
        out.extend(noise(body));
        out
    }

    pub fn png_file(body: usize) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        out.extend(noise(17));
        out.extend(noise(body));
        out.extend_from_slice(b"\0\0\0\0IEND\xae\x42\x60\x82");
        out
    }

    fn dicom_file(body: usize) -> Vec<u8> {
        let mut out = vec![0; 128];
        out.extend_from_slice(b"DICM\x02\0\0\0UL\x04\0\x40\0\0\0");
        out.extend(noise(body));
        out
    }

    /// The ends of `b` as an upload gives them: in batches of a megabyte
    /// made of uneven pieces.
    fn ends(b: &[u8]) -> Ends {
        let b = Bytes::copy_from_slice(b);
        let mut e = Ends::default();
        for batch in 0..b.len().div_ceil(1 << 20) {
            let batch = b.slice(batch << 20..((batch + 1) << 20).min(b.len()));
            let pieces: Vec<Bytes> = (0..batch.len().div_ceil(16_000))
                .map(|i| batch.slice(i * 16_000..((i + 1) * 16_000).min(batch.len())))
                .collect();
            e.feed(&pieces);
        }
        e
    }

    fn class(name: &str, b: &[u8]) -> Class {
        ends(b).classify(name)
    }

    fn doubt(name: &str, b: &[u8]) -> Doubt {
        class(name, b).kind.expect_err(name)
    }

    #[test]
    fn the_ends_of_an_upload_are_its_first_and_last_bytes() {
        for len in [0, 1, 1000, END, END + 1, (1 << 20) + 7, (3 << 20) + 90_000] {
            let b = noise(len);
            let e = ends(&b);
            assert_eq!(e.size, len as u64);
            assert_eq!(e.head, b[..len.min(END)], "head of {len}");
            assert_eq!(e.tail, b[len - len.min(END)..], "tail of {len}");
        }
    }

    /// GEN 16: each format is told by its content, packed or not, small
    /// enough to be seen whole or not, whatever the file is called.
    #[test]
    fn sequence_files_are_recognised_by_their_content() {
        use Packing::{Bgzip, Gzip};
        for big in [false, true] {
            let (reads, rows, body) = if big {
                (20_000, 100_000, 3_000_000)
            } else {
                (3, 3, 100)
            };
            let fastq = fastq_text(reads);
            let vcf = vcf_text(rows);
            let bcf = bgzip(&bcf_content(body));
            let cases: [(&[u8], Kind, Option<Packing>); 10] = [
                (&fastq, Kind::Fastq, None),
                (&gzip(&fastq), Kind::Fastq, Some(Gzip)),
                (&bgzip(&fastq), Kind::Fastq, Some(Bgzip)),
                (&bgzf_blocks(&fastq, 60_000), Kind::Fastq, Some(Bgzip)),
                (&bam_file(body), Kind::Bam, Some(Bgzip)),
                (&cram_file(body), Kind::Cram, None),
                (&vcf, Kind::Vcf, None),
                (&gzip(&vcf), Kind::Vcf, Some(Gzip)),
                (&bgzip(&vcf), Kind::Vcf, Some(Bgzip)),
                (&bcf, Kind::Bcf, Some(Bgzip)),
            ];
            for (b, kind, packing) in cases {
                let want = Class {
                    kind: Ok(kind),
                    packing,
                };
                assert_eq!(class("wynik-001", b), want, "{kind:?} {packing:?} {big}");
                assert_eq!(class("notes.txt", b), want, "{kind:?} {packing:?} {big}");
            }
        }
    }

    /// A read of a long-read sequencer is longer than all that is looked at.
    #[test]
    fn a_fastq_of_one_long_read_is_recognised() {
        let mut b = b"@read1\n".to_vec();
        b.extend(std::iter::repeat_n(b'G', 200_000));
        b.extend_from_slice(b"\n+\n");
        b.extend(std::iter::repeat_n(b'I', 200_000));
        b.push(b'\n');
        assert_eq!(class("r", &b).kind, Ok(Kind::Fastq));
        assert_eq!(class("r", &gzip(&b)).kind, Ok(Kind::Fastq));
    }

    #[test]
    fn pictures_and_dicom_are_recognised() {
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe0];
        jpeg.extend(vec![0; 200_000]);
        jpeg.extend_from_slice(&[0xff, 0xd9]);
        let mut tiff = b"II\x2a\0\x40\0\0\0".to_vec();
        tiff.extend(noise(200));
        let mut big_tiff = b"MM\0\x2b\0\x08\0\0\0\0\0\0\0\0\0\x20".to_vec();
        big_tiff.extend(noise(200));
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&104u32.to_le_bytes());
        webp.extend_from_slice(b"WEBP");
        webp.extend(noise(100));
        let mut bmp = b"BM".to_vec();
        bmp.extend_from_slice(&154u32.to_le_bytes());
        bmp.extend_from_slice(&[0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
        bmp.resize(154, 7);
        for (b, kind) in [
            (png_file(100), Kind::Png),
            (png_file(300_000), Kind::Png),
            (jpeg, Kind::Jpeg),
            (b"GIF89a\x01\0\x01\0\0\0\0;".to_vec(), Kind::Gif),
            (tiff, Kind::Tiff),
            (big_tiff, Kind::Tiff),
            (webp, Kind::Webp),
            (bmp, Kind::Bmp),
            (b"\0\0\0\x18ftypheic\0\0\0\0".to_vec(), Kind::Heic),
            (dicom_file(100), Kind::Dicom),
            (dicom_file(500_000), Kind::Dicom),
        ] {
            assert_eq!(class("IM-0001", &b).kind, Ok(kind), "{kind:?}");
        }
    }

    /// A file cut on its way is stored, but not taken for a good one.
    #[test]
    fn a_file_cut_short_is_not_recognised_and_says_so() {
        for body in [2_000, 3_000_000] {
            let bcf = bgzip(&bcf_content(body));
            let vcf = bgzip(&vcf_text(body / 10));
            let fastq = bgzip(&fastq_text(body / 100));
            for (name, b, kind) in [
                ("a.bam", bam_file(body), Kind::Bam),
                ("a.cram", cram_file(body), Kind::Cram),
                ("a.bcf", bcf, Kind::Bcf),
                ("a.vcf.gz", vcf, Kind::Vcf),
                ("a.fastq.gz", fastq, Kind::Fastq),
                ("a.png", png_file(body), Kind::Png),
            ] {
                assert_eq!(class(name, &b).kind, Ok(kind), "{name} {body}");
                let cut = doubt(name, &b[..b.len() * 9 / 10]);
                assert_eq!(cut.why, Why::Truncated, "{name} {body}");
                assert_eq!(cut.looks, Some(kind), "{name} {body}");
            }
        }
        // Between two blocks nothing is torn, only the end marker is missing.
        let blocks = bgzf_blocks(&bam_content(200_000), 60_000);
        assert_eq!(doubt("a.bam", &blocks).why, Why::Truncated);
        let small = fastq_text(3);
        assert_eq!(
            doubt("a.fq", &small[..small.len() - 40]).why,
            Why::Truncated
        );
        // Also when the small file unpacks to more than is looked at.
        for reads in [3, 320] {
            let packed = gzip(&fastq_text(reads));
            assert!(packed.len() < END);
            let cut = doubt("a.fq.gz", &packed[..packed.len() - 60]);
            assert_eq!(cut.why, Why::Truncated, "{reads}");
        }
        let headers = b"##fileformat=VCFv4.3\n##contig=<ID=1>\n";
        assert_eq!(doubt("a.vcf", headers).why, Why::Truncated);
    }

    #[test]
    fn a_file_that_goes_wrong_is_damaged() {
        let mut bam = b"BAM\x01".to_vec();
        bam.extend(noise(500));
        assert_eq!(doubt("a.bam", &bgzip(&bam)).why, Why::Damaged);
        let mut vcf = vcf_text(2);
        vcf.extend_from_slice(b"to nie jest wiersz\n");
        assert_eq!(doubt("a.vcf", &vcf).why, Why::Damaged);
        let mut fastq = fastq_text(2);
        fastq.extend_from_slice(b"to nie jest odczyt\n");
        assert_eq!(doubt("a.fastq", &fastq).why, Why::Damaged);
        // Packed data overwritten at the very beginning.
        let mut packed = gzip(&fastq_text(50));
        for b in &mut packed[12..80] {
            *b = 0xff;
        }
        let broken = doubt("a.fastq.gz", &packed);
        assert_eq!(
            (broken.why, broken.named),
            (Why::Damaged, Some(Kind::Fastq))
        );
    }

    /// The name says one thing, the content another: no kind, and the doubt
    /// names both.
    #[test]
    fn a_file_pretending_to_be_another_is_not_recognised() {
        assert_eq!(
            doubt("probki/a.bam", &png_file(10)),
            Doubt {
                why: Why::AnotherKind,
                looks: Some(Kind::Png),
                named: Some(Kind::Bam),
            }
        );
        assert_eq!(
            doubt("a.VCF.GZ", &bgzip(&fastq_text(5))).why,
            Why::AnotherKind
        );
        for b in [b"zwykly tekst".as_slice(), &noise(300_000), &gzip(b"tekst")] {
            assert_eq!(
                doubt("a.cram", b),
                Doubt {
                    why: Why::NotWhatNamed,
                    looks: None,
                    named: Some(Kind::Cram),
                }
            );
            assert_eq!(doubt("a.txt", b).why, Why::Unknown);
        }
        assert_eq!(doubt("a.bam", b"").why, Why::Empty);
        // Text that begins like a FASTQ and is none.
        let sam = b"@HD\tVN:1.6\n@SQ\tSN:1\tLN:1000\nr1\t0\t1\t1\n";
        assert_eq!(doubt("a.sam", sam).why, Why::Unknown);
    }

    /// Whatever the ends hold, they are read without a panic.
    #[test]
    fn any_bytes_get_an_answer() {
        let starts: [&[u8]; 14] = [
            b"BAM\x01",
            b"BCF\x02\x02",
            b"CRAM\x03",
            b"CRAM",
            b"##fileformat=VCF",
            b"\x89PNG\r\n\x1a\n",
            b"RIFF\0\0\0\0WEBP",
            b"BM",
            b"II\x2a\0",
            b"MM\0\x2b",
            b"\0\0\0\x18ftyp",
            b"\x1f\x8b\x08",
            &BGZF_EOF[..17],
            b"@",
        ];
        for start in starts {
            for more in [0, 1, 3, 10, 200] {
                let mut b = start.to_vec();
                b.extend(noise(more));
                class("a.bam", &b);
                class("a.bam", &gzip(&b));
                class("a.bam", &bgzip(&b));
            }
        }
    }
}
