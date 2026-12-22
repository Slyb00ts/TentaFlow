// ============ File: live.rs - Presence and document reconciliation between active mesh rooms. ============

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use minicbor::{Decode, Encode};
use tokio::sync::mpsc;

use super::presence::{tone_of, PresenceEntry, PRESENCE_TTL};
use super::room::MAX_HANDLES_PER_ROOM;
use super::validate::MAX_POSITION_BYTES;
use super::{global, CollabFrame, Room, RoomKey};
use crate::mesh::iroh_manager::IrohMeshManager;
use crate::sync::runtime::collab_targets;

const REFRESH: Duration = Duration::from_secs(5);
const SAMPLE: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub(super) struct Cursor {
    #[n(0)]
    client: u64,
    #[n(1)]
    user: String,
    #[n(2)]
    name: String,
    #[n(3)]
    clock: u32,
    #[cbor(n(4), with = "minicbor::bytes")]
    anchor: Option<Vec<u8>>,
    #[cbor(n(5), with = "minicbor::bytes")]
    head: Option<Vec<u8>>,
}

impl From<&PresenceEntry> for Cursor {
    fn from(entry: &PresenceEntry) -> Self {
        Self {
            client: entry.client_id,
            user: entry.user_id.clone(),
            name: entry.name.clone(),
            clock: entry.clock,
            anchor: entry.anchor.clone(),
            head: entry.head.clone(),
        }
    }
}

impl Cursor {
    fn valid(&self) -> bool {
        (1..1 << 53).contains(&self.client)
            && !self.user.is_empty()
            && self.user.len() <= 512
            && self.name.len() <= 512
            && self
                .anchor
                .iter()
                .chain(&self.head)
                .all(|p| p.len() <= MAX_POSITION_BYTES)
    }

    fn frame(&self, handle: u64) -> CollabFrame {
        CollabFrame::PeerPresence {
            handle,
            client_id: self.client,
            user_id: self.user.clone(),
            name: self.name.clone(),
            tone: tone_of(&self.user),
            clock: self.clock,
            anchor: self.anchor.clone(),
            head: self.head.clone(),
        }
    }
}

// A roster makes removals independent of a lost delta. Only a heartbeat or
// a new subscriber needs all positions. A closed room carries no roster.
#[derive(Encode, Decode)]
struct Packet {
    #[n(0)]
    org: String,
    #[n(1)]
    addon: String,
    #[n(2)]
    doc: String,
    #[n(3)]
    seq: u64,
    #[n(4)]
    open: bool,
    #[n(5)]
    roster: Vec<u64>,
    #[n(6)]
    cursors: Vec<Cursor>,
    #[cbor(n(7), with = "minicbor::bytes")]
    state: Option<[u8; 32]>,
}

impl Packet {
    fn decode(bytes: &[u8]) -> Option<Self> {
        let mut decoder = minicbor::Decoder::new(bytes);
        let packet: Self = decoder.decode().ok()?;
        if decoder.position() != bytes.len()
            || packet.seq == 0
            || packet.roster.len() > MAX_HANDLES_PER_ROOM
            || packet.cursors.len() > packet.roster.len()
            || (!packet.open && !packet.roster.is_empty())
            || [&packet.org, &packet.addon, &packet.doc]
                .iter()
                .any(|id| id.is_empty() || id.len() > 1024)
        {
            return None;
        }
        let mut ids: HashSet<_> = packet.roster.iter().copied().collect();
        if ids.len() != packet.roster.len()
            || packet
                .cursors
                .iter()
                .any(|c| !c.valid() || !ids.remove(&c.client))
        {
            return None;
        }
        Some(packet)
    }

    fn key(&self) -> RoomKey {
        RoomKey {
            org_id: self.org.clone(),
            addon_id: self.addon.clone(),
            doc_id: self.doc.clone(),
        }
    }
}

#[derive(Default)]
struct Link {
    received: u64,
    seen: Option<Instant>,
    remote: HashMap<u64, Cursor>,
    sent: HashMap<u64, Cursor>,
    refreshed: Option<Instant>,
    remote_state: Option<[u8; 32]>,
    last_repair: Option<Instant>,
}

impl Link {
    fn accept(&mut self, packet: Packet, now: Instant) {
        if packet.seq <= self.received {
            return;
        }
        self.received = packet.seq;
        if self.seen.is_none() && packet.open {
            self.refreshed = None;
            crate::sync::runtime::wake_push_scheduler();
        }
        self.seen = packet.open.then_some(now);
        self.remote_state = packet.open.then_some(packet.state).flatten();
        self.remote.retain(|id, _| packet.roster.contains(id));
        for cursor in packet.cursors {
            if self
                .remote
                .get(&cursor.client)
                .is_none_or(|old| old.user == cursor.user && old.clock <= cursor.clock)
            {
                self.remote.insert(cursor.client, cursor);
            }
        }
    }
}

#[derive(Default)]
struct Session {
    declaration: Option<Arc<super::CollabStoreDecl>>,
    links: HashMap<String, Link>,
    shown: HashMap<u64, Cursor>,
    viewers: HashSet<u64>,
    checked: Option<Instant>,
    revision: Option<u64>,
    state: Option<[u8; 32]>,
    owner: std::sync::Weak<Room>,
    local: HashMap<u64, Cursor>,
}

impl Session {
    fn display(&mut self, room: &Room) {
        let handles = room.participants();
        let local: HashSet<_> = handles.iter().map(|h| h.client_id()).collect();
        let mut next = HashMap::new();
        for cursor in self.links.values().flat_map(|l| l.remote.values()) {
            if !local.contains(&cursor.client) && next.len() < MAX_HANDLES_PER_ROOM {
                next.insert(cursor.client, cursor.clone());
            }
        }
        let gone: Vec<_> = self
            .shown
            .keys()
            .filter(|id| !next.contains_key(id) && !local.contains(id))
            .copied()
            .collect();
        for h in &handles {
            if !gone.is_empty() {
                global().reply(
                    h.connection_id,
                    h,
                    CollabFrame::PresenceGone {
                        handle: h.id,
                        client_ids: gone.clone(),
                    },
                );
            }
            for (id, cursor) in &next {
                if !self.viewers.contains(&h.id) || self.shown.get(id) != Some(cursor) {
                    global().reply(h.connection_id, h, cursor.frame(h.id));
                }
            }
        }
        self.viewers = handles.iter().map(|h| h.id).collect();
        self.shown = next;
    }
}

type Outgoing = Vec<(String, Vec<u8>)>;

#[derive(Default)]
struct Worker {
    rooms: HashMap<RoomKey, Session>,
    sequence: u64,
    connections: HashMap<String, u64>,
}

impl Worker {
    fn step(
        &mut self,
        now: Instant,
        peers: HashMap<String, u64>,
        incoming: Vec<(String, Packet)>,
        targets: impl Fn(&RoomKey, &super::CollabStoreDecl) -> Vec<String>,
    ) -> Outgoing {
        let mut out = Vec::new();
        let rooms: Vec<_> = global().rooms.lock().values().cloned().collect();
        let mut active = HashSet::new();
        let mut pending = HashMap::new();
        for (peer, packet) in incoming {
            if peers.contains_key(&peer) {
                pending
                    .entry(packet.key())
                    .or_insert_with(Vec::new)
                    .push((peer, packet));
            }
        }
        for room in rooms {
            let Some(cursors) = room.local_cursors() else {
                continue;
            };
            let key = &room.key;
            active.insert(key.clone());
            let session = self.rooms.entry(key.clone()).or_default();
            if !session.owner.ptr_eq(&Arc::downgrade(&room)) {
                *session = Session::default();
                session.owner = Arc::downgrade(&room);
            }
            session.declaration = Some(room.decl.clone());
            let local: HashMap<_, _> = cursors
                .into_iter()
                .filter(Cursor::valid)
                .map(|c| (c.client, c))
                .collect();
            let incoming = pending.remove(key).unwrap_or_default();
            session.links.retain(|peer, _| {
                peers.contains_key(peer) && self.connections.get(peer) == peers.get(peer)
            });
            if !peers.is_empty()
                && (session
                    .checked
                    .is_none_or(|t| now.duration_since(t) >= REFRESH)
                    || self.connections != peers
                    || session.links.values().any(|link| {
                        link.refreshed
                            .is_none_or(|t| now.duration_since(t) >= REFRESH)
                    })
                    || local != session.local
                    || !incoming.is_empty())
            {
                let allowed: HashSet<_> = targets(key, &room.decl)
                    .into_iter()
                    .filter(|id| peers.contains_key(id))
                    .collect();
                session.links.retain(|peer, _| allowed.contains(peer));
                for peer in allowed {
                    session.links.entry(peer).or_default();
                }
                session.checked = Some(now);
            }
            session.local = local;
            for (peer, packet) in incoming {
                if let Some(link) = session.links.get_mut(&peer) {
                    link.accept(packet, now);
                }
            }
            let mut active_peers = HashMap::new();
            if session.links.values().any(|link| link.seen.is_some()) {
                if let Some((revision, snapshot)) = room.live_snapshot(session.revision) {
                    session.revision = Some(revision);
                    session.state = Some(tentaflow_richdoc::fields_digest(&[
                        b"tentaflow.collab.live",
                        &super::versions::canonical_v1(&snapshot),
                    ]));
                }
            }
            let empty = HashMap::new();
            for (peer, link) in &mut session.links {
                if link
                    .seen
                    .is_some_and(|t| now.duration_since(t) >= PRESENCE_TTL)
                {
                    link.seen = None;
                    link.remote.clear();
                    link.remote_state = None;
                }
                let full = link
                    .refreshed
                    .is_none_or(|t| now.duration_since(t) >= REFRESH);
                if link.seen.is_some() {
                    if link.remote_state.is_some() {
                        active_peers.insert(peer.clone(), peers[peer]);
                    }
                    if full
                        && link.remote_state.is_some()
                        && session.state.is_some()
                        && link.remote_state != session.state
                        && link
                            .last_repair
                            .is_none_or(|t| now.duration_since(t) >= REFRESH)
                    {
                        crate::sync::runtime::queue_anti_entropy_repairs(
                            peer,
                            &HashSet::from([peer.clone()]),
                        );
                        link.last_repair = Some(now);
                    }
                }
                // Only reveal identities when both sides have an open room.
                let current = if link.seen.is_some() {
                    &session.local
                } else {
                    &empty
                };
                if !full && &link.sent == current {
                    continue;
                }
                let cursors = current
                    .values()
                    .filter(|c| full || link.sent.get(&c.client) != Some(c))
                    .cloned()
                    .collect();
                self.sequence += 1;
                let packet = Packet {
                    org: key.org_id.clone(),
                    addon: key.addon_id.clone(),
                    doc: key.doc_id.clone(),
                    seq: self.sequence,
                    open: true,
                    roster: current.keys().copied().collect(),
                    cursors,
                    state: link.seen.and(session.state),
                };
                if let Ok(bytes) = minicbor::to_vec(packet) {
                    out.push((peer.clone(), bytes));
                    link.sent.clone_from(current);
                    if full {
                        link.refreshed = Some(now);
                    }
                }
            }
            room.set_live_peers(active_peers);
            session.display(&room);
        }
        self.rooms.retain(|key, session| {
            if active.contains(key) {
                return true;
            }
            if let Some(room) = session.owner.upgrade() {
                room.set_live_peers(HashMap::new());
            }
            self.sequence += 1;
            let leave = Packet {
                org: key.org_id.clone(),
                addon: key.addon_id.clone(),
                doc: key.doc_id.clone(),
                seq: self.sequence,
                open: false,
                roster: Vec::new(),
                cursors: Vec::new(),
                state: None,
            };
            let Some(decl) = &session.declaration else {
                return false;
            };
            let allowed = targets(key, decl);
            for peer in session
                .links
                .keys()
                .filter(|id| peers.contains_key(*id) && allowed.contains(*id))
            {
                if let Ok(bytes) = minicbor::to_vec(&leave) {
                    out.push((peer.clone(), bytes));
                }
            }
            false
        });
        if peers.is_empty() {
            self.rooms.clear();
        }
        self.connections = peers;
        out
    }
}

// A byte string carries an intact signed ledger batch. Room announcements
// are CBOR arrays and cannot be mistaken for updates.
pub(crate) fn encode_push(bytes: &[u8]) -> Vec<u8> {
    let mut frame = minicbor::Encoder::new(Vec::new());
    frame.bytes(bytes).expect("encoding into Vec");
    frame.into_writer()
}

pub(crate) fn decode_push(bytes: &[u8]) -> Option<&[u8]> {
    let mut decoder = minicbor::Decoder::new(bytes);
    let data = decoder.bytes().ok()?;
    (decoder.position() == bytes.len() && !data.is_empty()).then_some(data)
}

pub(crate) async fn run(
    manager: Arc<IrohMeshManager>,
    mut incoming: mpsc::Receiver<(String, u64, Vec<u8>)>,
) {
    let mut worker = Worker::default();
    let mut tick = tokio::time::interval(SAMPLE);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pending = Vec::new();
    loop {
        // Stored edits need not wait for cursor sampling. Keep the connection
        // identity on queued announcements until the tick consumes them.
        tokio::select! {
            biased;
            _ = tick.tick() => {}
            frame = incoming.recv() => {
                let Some((peer, connection, bytes)) = frame else { return; };
                if manager.collab_connection(&peer) != Some(connection) || !manager.is_trusted(&peer) {
                    continue;
                }
                if let Some(data) = decode_push(&bytes) {
                    crate::mesh::pipeline::receive_sync_push(&manager, &peer, data, Some(connection)).await;
                } else if pending.len() < 32 {
                    if let Some(packet) = Packet::decode(&bytes) {
                        pending.push((peer, connection, packet));
                    }
                }
                continue;
            }
        }
        let mut peers = manager.collab_peers();
        peers.retain(|peer, _| manager.is_trusted(peer));
        let packets = pending
            .drain(..)
            .filter_map(|(peer, connection, packet)| {
                (peers.get(&peer) == Some(&connection)).then_some((peer, packet))
            })
            .collect();
        if worker.rooms.is_empty() && (peers.is_empty() || global().rooms.lock().is_empty()) {
            continue;
        }
        let Ok((state, out)) = tokio::task::spawn_blocking(move || {
            let out = worker.step(Instant::now(), peers, packets, collab_targets);
            (worker, out)
        })
        .await
        else {
            return;
        };
        worker = state;
        let send = futures::stream::iter(out).for_each_concurrent(16, |(peer, bytes)| {
            let manager = &manager;
            async move {
                let _ = manager.send_collab(&peer, &bytes).await;
            }
        });
        let _ = tokio::time::timeout(SAMPLE, send).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collab::tests::{addon, frames, open, with_tmp_home};
    use tentaflow_sdk_spec::CollabAccess;

    #[test]
    fn cursor_exchange_requires_mutual_open_and_drops_revoked_or_disconnected_peers() {
        with_tmp_home(|| {
            let (_pool, key) = addon("live-rooms");
            let (connection, handle, client) = open(&key, "local", CollabAccess::Read);
            frames(connection);
            global()
                .on_frame(
                    connection,
                    CollabFrame::Presence {
                        handle,
                        clock: 1,
                        anchor: Some(vec![1]),
                        head: None,
                    },
                )
                .unwrap();
            let now = Instant::now();
            let mut worker = Worker::default();
            let mut step = |at, peers: &[&str], incoming: Vec<Packet>, allowed| {
                worker.step(
                    now + Duration::from_secs(at),
                    peers.iter().map(|p| (p.to_string(), 1)).collect(),
                    incoming.into_iter().map(|p| ("node".into(), p)).collect(),
                    |k, _| {
                        if k == &key && allowed {
                            vec!["node".into()]
                        } else {
                            Vec::new()
                        }
                    },
                )
            };
            let hello = step(0, &["node"], vec![], true);
            assert_eq!(hello.len(), 1);
            let mut remote = Packet::decode(&hello[0].1).unwrap();
            assert!(remote.roster.is_empty() && remote.cursors.is_empty());
            let other = if client == 1 { 2 } else { 1 };
            remote.roster.push(other);
            remote.cursors.push(Cursor {
                client: other,
                user: "guest".into(),
                name: "Guest".into(),
                clock: 5,
                anchor: Some(vec![2]),
                head: None,
            });
            let bytes = minicbor::to_vec(&remote).unwrap();
            remote.cursors[0].head = Some(vec![0; MAX_POSITION_BYTES + 1]);
            assert!(Packet::decode(&minicbor::to_vec(&remote).unwrap()).is_none());
            let answer = step(1, &["node"], vec![Packet::decode(&bytes).unwrap()], true);
            let packet = Packet::decode(&answer[0].1).unwrap();
            assert_eq!(packet.roster, [client]);
            assert_eq!(packet.cursors[0].user, "local");
            assert!(frames(connection).iter().any(
                |f| matches!(f,CollabFrame::PeerPresence{client_id,clock:5,..} if *client_id==other)
            ));
            assert!(step(2, &["node"], vec![Packet::decode(&bytes).unwrap()], true).is_empty());
            assert!(frames(connection).is_empty());
            let room = global().room_of_key(&key).unwrap();
            assert!(!room.shares_session("node", 1));
            let mut handshake = packet;
            assert!(handshake.state.is_some());
            handshake.seq = 3;
            handshake.cursors.clear();
            handshake.roster = vec![other];
            step(2, &["node"], vec![handshake], true);
            assert!(room.shares_session("node", 1));
            assert!(!room.shares_session("node", 2));
            assert!(room.batch_delay() < super::super::room::BATCH_DELAY);
            step(3, &[], vec![], true);
            assert!(!room.shares_session("node", 1));
            assert!(frames(connection).iter().any(
                |f| matches!(f,CollabFrame::PresenceGone{client_ids,..} if client_ids == &[other])
            ));
            assert!(step(4, &["node"], vec![Packet::decode(&bytes).unwrap()], false).is_empty());
            assert!(frames(connection).is_empty());
            global().drop_connection(connection);
        });
    }
}
