// =============================================================================
// Plik: routing/transcript_store.rs
// Opis: Live ring buffer (do widoku w GUI) + trwala persystencja w SQLite
//       (tabele meeting_sessions / meeting_transcripts). Zapis do bazy
//       jest synchroniczny i nieblokujacy ring-buffera - wszystkie wpisy
//       trafiaja do DB nawet po restarcie procesu.
// =============================================================================

use parking_lot::RwLock;
use std::collections::VecDeque;
use std::sync::OnceLock;

/// Ring buffer wylacznie dla szybkiego live-widoku w GUI. Trwale dane sa w DB.
const MAX_LIVE_TRANSCRIPTS: usize = 5000;

#[derive(Debug, Clone)]
pub struct TranscriptEntry {
    /// Unix timestamp w milisekundach (UTC)
    pub timestamp_ms: u64,
    /// Teams display name; empty when nobody could tell who spoke.
    pub speaker: String,
    /// Klucz logiczny rozmowy (UUID przekazany z bota)
    pub meeting_id: String,
    /// Transkrybowany tekst
    pub text: String,
    /// Nazwa modelu STT
    pub model: String,
}

static STORE: OnceLock<RwLock<VecDeque<TranscriptEntry>>> = OnceLock::new();

fn store() -> &'static RwLock<VecDeque<TranscriptEntry>> {
    STORE.get_or_init(|| RwLock::new(VecDeque::with_capacity(MAX_LIVE_TRANSCRIPTS)))
}

/// Aktywna sesja - meeting_key + DB session_id. Gdy meeting_key sie zmieni,
/// otwierana jest nowa sesja w bazie (lub odzyskiwana po istniejacym kluczu).
struct ActiveSession {
    meeting_key: String,
    session_id: i64,
}

static ACTIVE_SESSION: OnceLock<parking_lot::Mutex<Option<ActiveSession>>> = OnceLock::new();

fn active_session() -> &'static parking_lot::Mutex<Option<ActiveSession>> {
    ACTIVE_SESSION.get_or_init(|| parking_lot::Mutex::new(None))
}

/// Pobiera/tworzy session_id w DB dla danego meeting_key i zapisuje wpis.
/// Bledy DB sa logowane (nie blokujemy live-widoku).
fn persist_to_db(entry: &TranscriptEntry) {
    let pool = match crate::db::global_pool() {
        Some(p) => p,
        None => return,
    };
    let key = &entry.meeting_id;

    let mut guard = active_session().lock();
    let need_new = match guard.as_ref() {
        Some(s) => s.meeting_key != *key,
        None => true,
    };

    let session_id = if need_new {
        match crate::db::repository::transcripts::get_or_create_session(&pool, key, None, None) {
            Ok(id) => {
                *guard = Some(ActiveSession {
                    meeting_key: key.clone(),
                    session_id: id,
                });
                id
            }
            Err(e) => {
                tracing::warn!("transcripts: nie udalo sie utworzyc sesji '{}': {}", key, e);
                return;
            }
        }
    } else {
        guard.as_ref().map(|s| s.session_id).unwrap_or(0)
    };

    if let Err(e) = crate::db::repository::transcripts::insert_transcript(&pool, session_id, entry)
    {
        tracing::warn!("transcripts: nie udalo sie zapisac wpisu: {}", e);
    }
}

/// Dodaje wpis - ring buffer (live) + trwale do DB.
pub fn push_entry(entry: TranscriptEntry) {
    {
        let mut guard = store().write();
        if guard.len() >= MAX_LIVE_TRANSCRIPTS {
            guard.pop_front();
        }
        guard.push_back(entry.clone());
    }
    persist_to_db(&entry);
}

/// Ostatnie `limit` wpisow danego spotkania z ring-buffera (chronologicznie).
/// Zasila kontekst tury Meeting Bota - live bufor wystarcza, bo chodzi o
/// kilka ostatnich wypowiedzi, nie o pelna historie z DB.
pub fn recent_for_meeting(meeting_id: &str, limit: usize) -> Vec<TranscriptEntry> {
    let guard = store().read();
    let mut out: Vec<TranscriptEntry> = guard
        .iter()
        .rev()
        .filter(|e| e.meeting_id == meeting_id)
        .take(limit)
        .cloned()
        .collect();
    out.reverse();
    out
}
