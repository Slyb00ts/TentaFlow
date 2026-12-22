// =============================================================================
// Plik: meeting/mod.rs
// Opis: Moduł Meeting Bot - orkiestracja per-spotkanie. Każde wywołanie
//       `MeetingManager::start_session` spawnuje osobny kontener teams-bot
//       z dynamicznie zaalokowanymi portami (QUIC UDP, VNC TCP, noVNC TCP),
//       zapisuje sesję w DB, zwraca identyfikator sesji + porty do klienta.
//       `leave_session` zatrzymuje kontener, zwalnia porty, oznacza sesję
//       jako ended. Summary jest generowane on-demand przez LLM.
// =============================================================================

pub mod container;
pub mod flow_turn;
pub(crate) mod hearing;
pub mod manager;
pub mod native;
pub(crate) mod notes;
pub mod port_pool;

pub use manager::{MeetingManager, SessionDescriptor, StartSessionRequest};

use crate::db::DbPool;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
use crate::services::runtime::context::ExecutionContext;
use anyhow::{Context, Result};
use rusqlite::OptionalExtension;

/// Whose meeting it is: the person who sent the bot and the organization they did it in. Both are
/// stored when the meeting starts. The person may belong to other organizations too, so what the
/// meeting asks of a model always names this one.
pub(crate) struct Identity {
    pub owner: String,
    pub org: String,
}

impl Identity {
    /// Fails for a meeting that lacks either: nobody would answer for what its models do.
    pub(crate) fn of(db: &DbPool, meeting_key: &str) -> Result<Self> {
        db.read()?
            .query_row(
                "SELECT s.owner_user_id,e.org_id FROM meeting_sessions s
                 JOIN meeting_note_exports e ON e.session_id=s.id
                 WHERE s.meeting_key=?1 AND s.owner_user_id IS NOT NULL",
                [meeting_key],
                |r| {
                    Ok(Self {
                        owner: r.get(0)?,
                        org: r.get(1)?,
                    })
                },
            )
            .optional()?
            .context("the meeting has no owner or no organization")
    }

    /// A call that Core makes to a model for the meeting.
    pub(crate) fn context(&self, meeting_key: &str) -> ExecutionContext {
        let owner = FlowActor::user(self.owner.clone());
        let mut ctx = ExecutionContext::new(None, FlowOrigin::Meeting, owner);
        ctx.org_id = Some(self.org.clone());
        ctx.lineage.session = Some(meeting_key.to_owned());
        ctx
    }
}

/// Longest participant name kept.
const MAX_NAME_CHARS: usize = 128;

/// The name of a participant fit to be shown and stored. The bot reads it off a page that is not
/// ours, where an account without a readable name has an identifier in that place (a GUID, an
/// address like `8:orgid:…`). Meetings recorded while voices were still told apart by sound also
/// have labels made up for them. None of these is a name.
pub(crate) fn display_name(raw: &str) -> Option<String> {
    let name: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let name = name.trim();
    let identifier = name
        .split(|c: char| !c.is_ascii_hexdigit() && c != '-')
        .any(|part| part.len() >= 20);
    let address = name.split_once(':').is_some_and(|(kind, rest)| {
        !kind.is_empty()
            && kind.chars().all(|c| c.is_ascii_digit())
            && !rest.is_empty()
            && !rest.contains(char::is_whitespace)
    });
    let made_up =
        name == "Nieznany" || name.starts_with("SPEAKER_") || name.starts_with("KNOWN_SPEAKER_");
    (!name.is_empty() && !identifier && !address && !made_up).then(|| name.to_owned())
}

/// Name the sidecar is known by, in Docker and in the native subprocess alike:
/// deterministic from `session_id`, so `leave_session` finds it after a Core
/// restart, and identical to the service name the reverse listener registers -
/// which is what `flow_turn::lookup_owned_session` matches a meeting against.
pub fn container_name(session_id: i64) -> String {
    format!("meeting-bot-{}", session_id)
}
