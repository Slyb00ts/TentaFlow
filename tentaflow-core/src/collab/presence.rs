// =============================================================================
// File: collab/presence.rs - who else is in a room and where their cursor
//       is. Kept in memory only, never written to a database: the browser
//       sends a clock and two relative positions, Core adds the client id,
//       user, display name and colour tone from the session, and an entry
//       not refreshed within 30 s expires.
// Example: let frame = presence.update(&handle, clock, anchor, head, now);
// =============================================================================

use std::collections::HashMap;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// An entry without a refresh for this long is gone; clients refresh every
/// 15 s.
pub const PRESENCE_TTL: Duration = Duration::from_secs(30);

/// Number of colour tones the editor maps `PeerPresence.tone` onto.
pub const PRESENCE_TONES: u8 = 8;

/// Tone of a user: stable across rooms, sessions and nodes.
pub fn tone_of(user_id: &str) -> u8 {
    Sha256::digest(user_id.as_bytes())[0] % PRESENCE_TONES
}

/// Presence of one handle.
#[derive(Debug, Clone)]
pub struct PresenceEntry {
    pub client_id: u64,
    pub user_id: String,
    pub name: String,
    pub tone: u8,
    pub clock: u32,
    pub anchor: Option<Vec<u8>>,
    pub head: Option<Vec<u8>>,
    seen: Instant,
}

/// Presence of a room, keyed by handle id.
#[derive(Debug, Default)]
pub struct Presence {
    entries: HashMap<u64, PresenceEntry>,
}

/// Identity Core adds to a presence update.
pub struct PresenceIdentity<'a> {
    pub handle: u64,
    pub client_id: u64,
    pub user_id: &'a str,
    pub name: &'a str,
    pub tone: u8,
}

impl Presence {
    /// Records a presence update. `None` when it is older than what the
    /// handle reported before (the client clock goes up).
    pub fn update(
        &mut self,
        who: PresenceIdentity<'_>,
        clock: u32,
        anchor: Option<Vec<u8>>,
        head: Option<Vec<u8>>,
        now: Instant,
    ) -> Option<&PresenceEntry> {
        if self
            .entries
            .get(&who.handle)
            .is_some_and(|entry| entry.clock > clock)
        {
            return None;
        }
        let entry = PresenceEntry {
            client_id: who.client_id,
            user_id: who.user_id.to_owned(),
            name: who.name.to_owned(),
            tone: who.tone,
            clock,
            anchor,
            head,
            seen: now,
        };
        self.entries.insert(who.handle, entry);
        self.entries.get(&who.handle)
    }

    /// Removes a closed handle's entry and returns its client id.
    pub fn remove(&mut self, handle: u64) -> Option<u64> {
        self.entries.remove(&handle).map(|entry| entry.client_id)
    }

    /// Drops entries not refreshed within [`PRESENCE_TTL`] and returns their
    /// client ids.
    pub fn expire(&mut self, now: Instant) -> Vec<u64> {
        let mut gone = Vec::new();
        self.entries.retain(|_, entry| {
            let live = now.duration_since(entry.seen) < PRESENCE_TTL;
            if !live {
                gone.push(entry.client_id);
            }
            live
        });
        gone
    }

    /// Entries of every handle but `handle`, for a joining participant.
    pub fn others(&self, handle: u64) -> impl Iterator<Item = &PresenceEntry> {
        self.entries
            .iter()
            .filter(move |(id, _)| **id != handle)
            .map(|(_, entry)| entry)
    }
}
