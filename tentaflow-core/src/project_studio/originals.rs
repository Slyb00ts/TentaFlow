// ============ File: project_studio/originals.rs - a project file as it was added: its bytes and its drawn pages ============

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use image::ImageDecoder;
use sha2::{Digest, Sha256};

use super::media::{self, FileIdentity};
use super::models::SourceFileRecord;
use super::{ingest, repository};
use crate::db::DbPool;
use crate::services::document::extract::{classify_source, SourceKind};
use crate::services::document::rasterize::{rasterize_pdf_page, RasterizeError};
use crate::services::document::MAX_PDF_INPUT_BYTES;

/// Fine print stays legible at this resolution, and a page of A4 fits in [`VIEW_PIXELS`].
const VIEW_DPI: f32 = 200.0;
const VIEW_PIXELS: u64 = 4_000_000;

/// How many pages are drawn at once: each holds its whole file and the decoded page in memory.
pub static DRAWING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Stored contents that were compared with their digest, as they were then. A file is handed out
/// in ranges, and reading it whole for each of them would take the square of its size.
static COMPARED: LazyLock<Mutex<HashMap<PathBuf, FileIdentity>>> = LazyLock::new(Mutex::default);
const COMPARED_FILES: usize = 256;

fn compared() -> MutexGuard<'static, HashMap<PathBuf, FileIdentity>> {
    COMPARED.lock().unwrap_or_else(|error| error.into_inner())
}

/// Why the original of a file is not handed out.
#[derive(Debug, thiserror::Error)]
pub enum OriginalError {
    #[error("file not found")]
    Missing,
    #[error("this file has no stored content")]
    NotStored,
    #[error("the file was replaced by another version")]
    Changed,
    #[error("the stored content of the file is missing or damaged")]
    Damaged,
    #[error("the pages of this file cannot be drawn")]
    NotDrawn,
    #[error("another document is being read; try again in a moment")]
    Busy,
    #[error("the file has no such page or range")]
    OutOfRange,
    #[error(transparent)]
    Failed(#[from] anyhow::Error),
}

/// A range of the stored bytes of `file`.
#[derive(Debug)]
pub struct OriginalRange {
    pub bytes: Vec<u8>,
    pub eof: bool,
    pub file: SourceFileRecord,
}

/// One page as a JPEG.
#[derive(Debug)]
pub struct OriginalPage {
    pub image: Vec<u8>,
    pub pages: u32,
    pub file: SourceFileRecord,
}

/// The row of a file whose content the project stores, when it still is the content `revision`
/// names. An empty `revision` stands for whatever is stored now.
fn stored(pool: &DbPool, file_id: &str, revision: &str) -> Result<SourceFileRecord, OriginalError> {
    let file = repository::get_source_file(pool, file_id)?.ok_or(OriginalError::Missing)?;
    if !media::is_sha256(&file.sha256) {
        return Err(OriginalError::NotStored);
    }
    if !revision.is_empty() && revision != file.sha256 {
        return Err(OriginalError::Changed);
    }
    Ok(file)
}

fn content_path(dir: &Path, file: &SourceFileRecord) -> Result<PathBuf, OriginalError> {
    let files = media::safe_directory(dir, "files").map_err(|_| OriginalError::Damaged)?;
    Ok(files.join(&file.sha256))
}

/// Reads up to `max_bytes` of a file from `offset` on; 0 reads nothing and only tells whether
/// `revision` is still there. The caller has checked who may read the project's knowledge, and
/// `allowed` checks it again while a long file is compared with its digest.
pub fn range(
    pool: &DbPool,
    dir: &Path,
    file_id: &str,
    revision: &str,
    offset: u64,
    max_bytes: u32,
    allowed: &dyn Fn() -> anyhow::Result<()>,
) -> Result<OriginalRange, OriginalError> {
    let file = stored(pool, file_id, revision)?;
    if max_bytes == 0 {
        return Ok(OriginalRange {
            bytes: Vec::new(),
            eof: false,
            file,
        });
    }
    if max_bytes as usize > ingest::MAX_UPLOAD_CHUNK_BYTES || offset > file.size_bytes {
        return Err(OriginalError::OutOfRange);
    }
    let path = content_path(dir, &file)?;
    let read = || -> anyhow::Result<Option<(Vec<u8>, bool)>> {
        let before = media::file_identity(&path)?;
        let known = compared().get(&path) == Some(&before);
        if !known && media::hash_file(&path, allowed)? != file.sha256 {
            return Ok(None);
        }
        let (bytes, size, eof) = media::read_range(&path, offset, max_bytes)?;
        if size != file.size_bytes || media::file_identity(&path)? != before {
            return Ok(None);
        }
        let mut files = compared();
        if files.len() >= COMPARED_FILES {
            files.clear();
        }
        files.insert(path.clone(), before);
        Ok(Some((bytes, eof)))
    };
    let (bytes, eof) = read()
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "the stored content of a project file was not read");
            None
        })
        .ok_or(OriginalError::Damaged)?;
    let file = stored(pool, file_id, &file.sha256)?;
    Ok(OriginalRange { bytes, eof, file })
}

/// Draws the page numbered `index` of a PDF, or a picture as its only page. The file is decoded
/// here and only pixels leave, so nothing in it can act in the browser of the reader.
pub fn page(
    pool: &DbPool,
    dir: &Path,
    file_id: &str,
    revision: &str,
    index: u32,
) -> Result<OriginalPage, OriginalError> {
    let file = stored(pool, file_id, revision)?;
    let limit = MAX_PDF_INPUT_BYTES as u64;
    if file.size_bytes > limit {
        return Err(OriginalError::NotDrawn);
    }
    let path = content_path(dir, &file)?;
    let mut bytes = Vec::new();
    media::open_regular(&path)
        .and_then(|content| Ok(content.take(limit + 1).read_to_end(&mut bytes)?))
        .map_err(|_| OriginalError::Damaged)?;
    if hex::encode(Sha256::digest(&bytes)) != file.sha256 {
        return Err(OriginalError::Damaged);
    }

    let (picture, pages) = match classify_source(&file.mime, &bytes) {
        SourceKind::Pdf => rasterize_pdf_page(&bytes, VIEW_DPI, VIEW_PIXELS, index).map_err(
            |error| match error {
                RasterizeError::Busy => OriginalError::Busy,
                error => {
                    tracing::warn!(%error, "a page of a project file was not drawn");
                    OriginalError::NotDrawn
                }
            },
        )?,
        SourceKind::Image | SourceKind::Unknown if image::guess_format(&bytes).is_ok() => {
            ((index == 0).then(|| picture(&bytes)).transpose()?, 1)
        }
        _ => return Err(OriginalError::NotDrawn),
    };
    drop(bytes);
    let picture = picture.ok_or(OriginalError::OutOfRange)?;
    let mut image = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut image, 85)
        .encode_image(&picture)
        .map_err(|_| OriginalError::NotDrawn)?;
    let file = stored(pool, file_id, &file.sha256)?;
    Ok(OriginalPage { image, pages, file })
}

/// Decodes a picture the way its reader is meant to see it: turned as the camera noted, on white
/// where it is transparent, and no larger than a screen needs.
fn picture(bytes: &[u8]) -> Result<image::RgbImage, OriginalError> {
    let decode = || -> image::ImageResult<image::DynamicImage> {
        let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16_384);
        limits.max_image_height = Some(16_384);
        limits.max_alloc = Some(192 * 1024 * 1024);
        reader.limits(limits.clone());
        let mut decoder = reader.into_decoder()?;
        limits.reserve(decoder.total_bytes())?;
        let turned = decoder.orientation()?;
        let mut image = image::DynamicImage::from_decoder(decoder)?;
        let pixels = u64::from(image.width()) * u64::from(image.height());
        if pixels > VIEW_PIXELS {
            let scale = (VIEW_PIXELS as f64 / pixels as f64).sqrt();
            let side = |length: u32| (f64::from(length) * scale).max(1.0) as u32;
            image = image.thumbnail(side(image.width()), side(image.height()));
        }
        image.apply_orientation(turned);
        Ok(image)
    };
    let image = decode().map_err(|_| OriginalError::NotDrawn)?;
    if !image.color().has_alpha() {
        return Ok(image.to_rgb8());
    }
    let white = image::Rgba([255; 4]);
    let mut paper = image::RgbaImage::from_pixel(image.width(), image.height(), white);
    image::imageops::overlay(&mut paper, &image.to_rgba8(), 0, 0);
    Ok(image::DynamicImage::from(paper).to_rgb8())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project that stores `content` as the file `f`.
    fn project(content: &[u8], mime: &str) -> (tempfile::TempDir, DbPool, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (pool, _) = super::super::project_db::open_pool_at(dir.path()).unwrap();
        let sha = hex::encode(Sha256::digest(content));
        pool.write()
            .unwrap()
            .execute(
                "INSERT INTO source_files(file_id,source_id,path,sha256,size_bytes,mime,status)
                 VALUES('f','s','in/scan',?1,?2,?3,'error')",
                rusqlite::params![sha, content.len() as i64, mime],
            )
            .unwrap();
        std::fs::create_dir_all(dir.path().join("files")).unwrap();
        let path = dir.path().join("files").join(sha);
        std::fs::write(&path, content).unwrap();
        (dir, pool, path)
    }

    /// The ranges of a download have to join into the file that was added, whatever happens to
    /// the stored bytes or to the row between two of them.
    #[test]
    fn ranges_are_the_whole_original_of_one_version_or_an_error() {
        let content: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        let (dir, pool, path) = project(&content, "application/pdf");
        let read = |revision: &str, offset, length| {
            range(&pool, dir.path(), "f", revision, offset, length, &|| Ok(()))
        };
        let first = read("", 0, 600).unwrap();
        let revision = first.file.sha256.clone();
        let rest = read(&revision, 600, 600).unwrap();
        assert_eq!([first.bytes, rest.bytes].concat(), content);
        assert!(!first.eof && rest.eof);
        assert!(matches!(
            read(&revision, 1001, 1),
            Err(OriginalError::OutOfRange)
        ));

        let mut damaged = content.clone();
        damaged[700] ^= 1;
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, &damaged).unwrap();
        assert!(matches!(
            read(&revision, 0, 600),
            Err(OriginalError::Damaged)
        ));
        assert!(matches!(
            page(&pool, dir.path(), "f", "", 0),
            Err(OriginalError::Damaged)
        ));

        let set = |sha: &str| {
            pool.write()
                .unwrap()
                .execute("UPDATE source_files SET sha256=?1", [sha])
                .unwrap();
        };
        set(&"a".repeat(64));
        assert!(matches!(
            read(&revision, 600, 600),
            Err(OriginalError::Changed)
        ));
        set("");
        assert!(matches!(read("", 0, 0), Err(OriginalError::NotStored)));
    }

    /// What the browser gets is a picture drawn here, never the file: an SVG or an HTML page
    /// named as an image is not handed over.
    #[test]
    fn a_picture_is_drawn_anew_and_active_content_never_is() {
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 4, image::Rgba([0, 0, 0, 0]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let (dir, pool, _) = project(png.get_ref(), "image/png");
        let drawn = page(&pool, dir.path(), "f", "", 0).unwrap();
        let shown = image::load_from_memory_with_format(&drawn.image, image::ImageFormat::Jpeg);
        let shown = shown.unwrap().to_rgb8();
        assert_eq!((drawn.pages, shown.dimensions()), (1, (8, 4)));
        assert!(
            shown.pixels().all(|pixel| pixel.0.iter().all(|c| *c > 250)),
            "print on a transparent sheet has to stay legible"
        );
        assert!(matches!(
            page(&pool, dir.path(), "f", "", 1),
            Err(OriginalError::OutOfRange)
        ));

        for active in [
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
            "<html><script>alert(1)</script></html>",
        ] {
            let (dir, pool, _) = project(active.as_bytes(), "image/png");
            assert!(matches!(
                page(&pool, dir.path(), "f", "", 0),
                Err(OriginalError::NotDrawn)
            ));
        }
    }
}
