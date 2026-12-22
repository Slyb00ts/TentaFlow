// ============ File: discovery.rs - Attach privacy decisions to the exact content revision a reader inspected. ============

mod datasets;
mod lanes;
mod projects;
mod readers;
pub(crate) use lanes::{Intake, Work};
pub(crate) use projects::IngestFile;

static CHANGES: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub(crate) fn changed() {
    CHANGES.notify_one()
}

pub(crate) fn start(db: DbPool, node: String) {
    lanes::start(&db, &node);
    tokio::spawn(projects::monitor(db, node));
}

use super::{
    catalog, commit, id,
    jobs::{Lineage, Trace},
    now, Error, Result,
};
use crate::compliance::privacy::{inspection::inspect, installed_detector};
use crate::db::DbPool;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
use crate::services::document::extract::SourceKind;
use lanes::Lane;
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use std::cell::OnceCell;
use std::collections::BTreeSet;
use tentaflow_protocol::compliance::{AssetAssessment, TaskInput};

pub(crate) const MAX_SOURCE_BYTES: usize = 50 * 1024 * 1024;
// `Inspection` takes 32 MiB in one go; in a text this long the overlaps add at most a tenth.
pub(crate) const MAX_TEXT: usize = 28 * 1024 * 1024;
const READER: &str = "document/2";
const OCR_PENDING: &str = "ocr_pending";

// One scan holds its whole text in memory, so a document of many megabytes is read in parts.
const WINDOW: usize = 32 * 1024;
const OVERLAP: usize = 2 * 1024;

/// Outcomes that say nothing about the document, only that something it needed
/// did not answer. Everything else repeats itself for the same bytes, detector
/// and OCR engine, so reading again would only add another identical record.
const TRANSIENT: [&str; 4] = [
    "source_unavailable",
    "version_mismatch",
    "classifier_unavailable",
    "ocr_unavailable",
];

/// Versions a person sent to ingest again although they could not be read.
/// Kept in memory: after a restart the person asks once more.
static REQUESTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn request(db: &DbPool, org: &str, input: &TaskInput, since: &str) -> Result<()> {
    // A first ingest starts moments after its files are read; that is not a second request.
    let unread: bool = db.read().map_err(|_| Error::Unavailable)?.query_row(
        "SELECT EXISTS(SELECT 1 FROM data_assessments WHERE org_id=?1 AND assessment_id=?2
           AND status IN ('unreadable','failed') AND julianday(created_at)<julianday(?3,'-2 minutes'))",
        params![org, input.assessment_id, since],
        |r| r.get(0),
    )?;
    if unread {
        REQUESTED.lock().insert(input.version_id.clone());
        changed();
    }
    Ok(())
}

/// The local programs a reading depends on. An automatic assessment names them:
/// new detection rules, another OCR engine or another way of preparing a picture for it
/// change the outcome as much as new weights.
struct Engines {
    detector: Option<String>,
    ocr: OnceCell<std::result::Result<readers::Engine, &'static str>>,
}

impl Engines {
    fn installed() -> Self {
        Self {
            detector: installed_detector().map(|model| format!("{model}/{READER}")),
            ocr: OnceCell::new(),
        }
    }

    // Found only once a picture asks for it: a node with text documents never loads an OCR engine.
    fn ocr(&self) -> std::result::Result<&readers::Engine, &'static str> {
        self.ocr
            .get_or_init(readers::Engine::installed)
            .as_ref()
            .map_err(|reason| *reason)
    }

    fn ocr_name(&self) -> String {
        match self.ocr() {
            Ok(engine) => format!("{}@{}/{}", engine.model, engine.version, readers::PICTURE),
            Err(reason) => reason.to_owned(),
        }
    }

    fn assessor(&self, images: bool) -> Option<String> {
        let detector = self.detector.as_ref()?;
        Some(if images {
            format!("{detector}+ocr:{}", self.ocr_name())
        } else {
            detector.clone()
        })
    }

    fn produced(&self, assessor: Option<&str>) -> bool {
        let rest = self
            .detector
            .as_deref()
            .and_then(|detector| assessor?.strip_prefix(detector));
        match rest {
            Some("") => true,
            Some(rest) => rest.strip_prefix("+ocr:") == Some(self.ocr_name().as_str()),
            None => false,
        }
    }
}

pub(crate) struct Document<'a> {
    pub db: &'a DbPool,
    pub node: &'a str,
    pub org: &'a str,
    pub origin: FlowOrigin,
    pub actor: &'a FlowActor,
    pub input: &'a TaskInput,
    pub mime: &'a str,
    /// A person asked for this version to be read again.
    pub retry: bool,
}

/// The assessment a version stands at.
struct Standing {
    status: String,
    reason: String,
    categories: String,
    assessor: Option<String>,
    minutes: f64,
    repeated: i32,
    /// A person has decided about the version, whatever counts for it now.
    ruled: bool,
}

enum Step {
    /// The content belongs to another lane; nothing has been decided.
    Move(Lane),
    Decided {
        decision: Decision,
        images: bool,
        next: Option<Lane>,
    },
}

struct Decision {
    status: &'static str,
    reason: &'static str,
    categories: BTreeSet<String>,
}

impl Decision {
    fn review(status: &'static str, reason: &'static str) -> Self {
        Self {
            status,
            reason,
            categories: BTreeSet::new(),
        }
    }
}

/// Cuts a text into the pieces the classifier reads. Neighbours share at least
/// `OVERLAP` bytes, so whatever a cut divides - a name, an address, an account
/// number - stands whole and with its surroundings in one of them. Cuts fall on
/// white space where there is any: half a number can pass for another identifier.
pub(crate) fn windows(text: &str) -> impl Iterator<Item = &str> {
    let cut = move |at: usize| {
        let at = text.floor_char_boundary(at);
        let from = text.floor_char_boundary(at.saturating_sub(512));
        text[from..at]
            .rfind(char::is_whitespace)
            .map_or(at, |space| from + space)
    };
    let mut rest = Some(0);
    std::iter::from_fn(move || {
        let start = rest?;
        if text.len() - start <= WINDOW {
            rest = None;
            return Some(&text[start..]);
        }
        let end = cut(start + WINDOW);
        rest = Some(cut(end - OVERLAP));
        Some(&text[start..end])
    })
}

impl Document<'_> {
    fn standing(&self) -> Result<Option<Standing>> {
        let Some(assessment) = self.input.assessment_id.as_deref() else {
            return Ok(None);
        };
        let conn = self.db.read().map_err(|_| Error::Unavailable)?;
        let ruled = catalog::ruling(&conn, self.org, self.input)?.is_some();
        conn.query_row(
            "SELECT status,reason,categories,detector,(julianday('now')-julianday(created_at))*1440,
               (SELECT count(*) FROM data_assessments r WHERE r.org_id=a.org_id AND r.asset_id=a.asset_id
                  AND r.version_id=a.version_id AND r.reason=a.reason AND r.detector IS a.detector)
             FROM data_assessments a WHERE org_id=?1 AND asset_id=?2 AND version_id=?3 AND assessment_id=?4",
            params![self.org, self.input.asset_id, self.input.version_id, assessment],
            |r| {
                Ok(Standing {
                    status: r.get(0)?,
                    reason: r.get(1)?,
                    categories: r.get(2)?,
                    assessor: r.get(3)?,
                    minutes: r.get(4)?,
                    repeated: r.get(5)?,
                    ruled,
                })
            },
        )
        .optional()?
        .ok_or(Error::Missing)
        .map(Some)
    }

    fn due(&self, engines: &Engines) -> Result<bool> {
        let Some(now) = self.standing()? else {
            return Ok(true);
        };
        // Also where a finding outweighs an exclusion: that question waits for a person, and
        // reading the same bytes again would not answer it.
        if now.ruled || engines.detector.is_none() {
            return Ok(false);
        }
        if self.retry || now.reason == OCR_PENDING || !engines.produced(now.assessor.as_deref()) {
            return Ok(true);
        }
        // An engine that is not installed is waited for by its name above, not by the clock.
        if now.reason == "ocr_unavailable" && engines.ocr().is_err() {
            return Ok(false);
        }
        // 2 minutes, 8, 32 and so on up to three months: a passing fault heals
        // soon, and a lasting one does not fill the register with copies of itself.
        Ok(TRANSIENT.contains(&now.reason.as_str())
            && now.minutes >= 2.0 * 4f64.powi((now.repeated - 1).clamp(0, 8)))
    }

    /// Has the document read and recorded before it returns: on the calling thread or,
    /// where a lane of this node reads the same version already, by that lane. Only for
    /// text the caller already holds, as anything that can carry a picture goes to the
    /// lanes, and never under a database connection, because it may wait.
    pub(crate) fn classify(&self, load: impl FnOnce() -> Result<Vec<u8>>) -> Result<()> {
        let _claim = lanes::Claim::wait(&self.input.version_id, Lane::Long);
        let input = {
            let conn = self.db.read().map_err(|_| Error::Unavailable)?;
            let TaskInput {
                asset_id,
                version_id,
                selection,
                ..
            } = self.input;
            catalog::input(&conn, self.org, asset_id, version_id, selection)?
        };
        let document = Document {
            input: &input,
            ..*self
        };
        let engines = Engines::installed();
        if document.due(&engines)? {
            document.examine(Lane::Long, &engines, load)?;
        }
        Ok(())
    }

    /// Does the part of the work that belongs to `lane`; the answer names the lane that continues.
    fn examine(
        &self,
        lane: Lane,
        engines: &Engines,
        load: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<Option<Lane>> {
        let line = Lineage {
            inputs: vec![self.input.clone()],
            ..Default::default()
        };
        let trace = Trace::resolve(
            self.db,
            self.node,
            Some(self.org),
            self.actor,
            self.origin,
            &line,
        )?;
        let mut executed = false;
        let mut images = lane == Lane::Ocr;
        let mut next = None;
        let mut decision = if engines.detector.is_none() {
            Decision::review("pending", "detector_unavailable")
        } else {
            match load().and_then(|bytes| self.read(lane, engines, &trace, &bytes, &mut executed)) {
                Ok(Step::Move(lane)) => return Ok(Some(lane)),
                Ok(Step::Decided {
                    decision,
                    images: found,
                    next: follow,
                }) => {
                    images = found;
                    next = follow;
                    decision
                }
                Err(Error::Review(reason)) => Decision::review("unreadable", reason),
                Err(Error::Io(_)) => Decision::review("unreadable", "source_unavailable"),
                Err(Error::Unavailable) => Decision::review("failed", "classifier_unavailable"),
                Err(e) => return Err(e),
            }
        };
        // A source or an engine that did not answer takes back nothing already found in these bytes.
        if decision.categories.is_empty() && TRANSIENT.contains(&decision.reason) {
            if let Some(known) = self.standing()?.filter(|now| now.status == "detected") {
                decision.status = "detected";
                decision.categories = serde_json::from_str(&known.categories)?;
            }
        }
        let row = AssetAssessment {
            assessment_id: id(),
            version_id: self.input.version_id.clone(),
            status: decision.status.into(),
            categories: decision.categories.into_iter().collect(),
            reason: decision.reason.into(),
            detector: engines.assessor(images),
            task_id: executed.then_some(trace.task_id),
            actor_id: trace.actor_id,
            created_at: now(),
        };
        commit(self.db, |tx| {
            if !self.is_current(tx)? {
                return Err(Error::Conflict);
            }
            let TaskInput {
                asset_id,
                version_id,
                ..
            } = self.input;
            let now = catalog::input(tx, self.org, asset_id, version_id, "")?;
            // Nobody reads a version again once a person has decided about it. If one did so during
            // this reading, what it found is weighed against that decision and not dropped.
            let ruled = catalog::ruling(tx, self.org, &now)?.is_some();
            catalog::assess(
                tx,
                self.org,
                if ruled { &now } else { self.input },
                row,
                trace.actor_user_id.as_deref(),
            )
        })?;
        Ok(next)
    }

    fn is_current(&self, conn: &Connection) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM data_assets
            WHERE org_id=?1 AND asset_id=?2 AND current_version=?3 AND removed_at IS NULL)",
            params![self.org, self.input.asset_id, self.input.version_id],
            |r| r.get(0),
        )?)
    }

    fn read(
        &self,
        lane: Lane,
        engines: &Engines,
        trace: &Trace,
        bytes: &[u8],
        executed: &mut bool,
    ) -> Result<Step> {
        if bytes.len() > MAX_SOURCE_BYTES {
            return Err(Error::Review("file_size_limit"));
        }
        let expected: String = self.db.read().map_err(|_| Error::Unavailable)?.query_row(
            "SELECT digest FROM data_versions WHERE org_id=?1 AND asset_id=?2 AND version_id=?3",
            params![self.org, self.input.asset_id, self.input.version_id],
            |r| r.get(0),
        )?;
        if !expected.eq_ignore_ascii_case(&super::digest(bytes)) {
            return Err(Error::Review("version_mismatch"));
        }
        // The content decides the lane, never the declared type or size.
        let kind = readers::kind(self.mime, bytes);
        if lane == Lane::Quick {
            if kind == SourceKind::Pdf {
                return Ok(Step::Move(Lane::Pdf));
            }
            if bytes.len() > lanes::QUICK_BYTES && kind != SourceKind::Image {
                return Ok(Step::Move(Lane::Long));
            }
        }
        let ocr = (lane == Lane::Ocr).then(|| engines.ocr());
        let mut text = readers::read(self, trace, kind, bytes, ocr, executed)?;
        if lane == Lane::Quick && text.body.len() > lanes::QUICK_BYTES {
            return Ok(Step::Move(Lane::Long));
        }
        let images = text.images;
        let mut next = None;
        if images && lane != Lane::Ocr {
            match engines.ocr() {
                Err(reason) => text.warn(reason),
                Ok(_) => next = Some(Lane::Ocr),
            }
        }
        if next.is_some() {
            // The words of this version are assessed already; only its pictures are missing.
            let known = self.standing()?.and_then(|now| now.assessor);
            if known.is_some() && known == engines.assessor(true) {
                return Ok(Step::Move(Lane::Ocr));
            }
            if text.body.trim().is_empty() {
                return Ok(Step::Decided {
                    decision: Decision::review("pending", OCR_PENDING),
                    images,
                    next,
                });
            }
            text.warn(OCR_PENDING);
        }
        let mut decision = if text.body.trim().is_empty() {
            Decision::review("unreadable", text.reason.unwrap_or("empty_document"))
        } else {
            self.detect(trace, &text, executed)?
        };
        if next.is_some() {
            decision.reason = OCR_PENDING;
        }
        Ok(Step::Decided {
            decision,
            images,
            next,
        })
    }

    fn detect(&self, trace: &Trace, text: &readers::Text, executed: &mut bool) -> Result<Decision> {
        let (reason, categories) = inspect(
            self.db,
            trace,
            None,
            "document_classification",
            std::slice::from_ref(self.input),
            |inspection| {
                *executed = true;
                inspection.review = text.reason;
                for window in windows(&text.body) {
                    inspection.scan(window)?;
                }
                Ok(inspection.review)
            },
        )?;
        let status = if !categories.is_empty() {
            "detected"
        } else if text.reason.is_some() {
            "partial"
        } else if reason.is_some() {
            "uncertain"
        } else {
            "not_detected"
        };
        Ok(Decision {
            status,
            reason: reason.unwrap_or("full_text"),
            categories,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Personal data on a cut would go unseen if neither window held all of it.
    #[test]
    fn every_value_stands_whole_in_one_window() {
        let filler = "Zażółć gęślą jaźń, umowa nr 7.\n".repeat(3 * WINDOW / 32);
        let value = format!("[{}]", "ą".repeat(OVERLAP / 2 - 1));
        for at in (WINDOW - 3 * OVERLAP..WINDOW + OVERLAP).step_by(97) {
            let at = filler.floor_char_boundary(at);
            let text = format!("{}{value}{}", &filler[..at], &filler[at..]);
            let parts: Vec<_> = windows(&text).collect();
            assert!(
                parts.iter().any(|part| part.contains(&value)),
                "cut at {at}"
            );
            assert!(parts.iter().all(|part| part.len() <= WINDOW));
            assert!(text.ends_with(parts[parts.len() - 1]) && text.starts_with(parts[0]));
        }
        assert_eq!(windows("krótki").collect::<Vec<_>>(), ["krótki"]);
        // Text without a single space still moves forward.
        assert!(windows(&"x".repeat(5 * WINDOW)).count() < 8);
    }
}
