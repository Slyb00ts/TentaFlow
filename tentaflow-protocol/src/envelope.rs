// =============================================================================
// Plik: envelope.rs
// Opis: Framing dla binary WebSocket/QUIC. Envelope = header nad MessageBody
//       (routing, policy_hint, sequence, forwarded_session_claim). Zero-copy
//       przez CBOR, walidacja przez bytecheck na WSS input.
// Przyklad:
//   let env = Envelope::new_direct(1, 42, MSG_KIND_NODE_LIST_REQUEST, body_bytes);
//   let wire = CBOR::to_bytes::<CBOR::rancor::Error>(&env)?;
//   let decoded = crate::cbor::decode::<Envelope>(&wire)?;
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

mod serde_array64 {
    use serde::de::{Error, SeqAccess, Visitor};
    use serde::{Deserializer, Serializer};

    pub fn serialize<S>(value: &[u8; 64], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_bytes(value)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[u8; 64], D::Error>
    where
        D: Deserializer<'de>,
    {
        struct Bytes64Visitor;

        impl<'de> Visitor<'de> for Bytes64Visitor {
            type Value = [u8; 64];

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("64 bytes")
            }

            fn visit_bytes<E>(self, v: &[u8]) -> Result<Self::Value, E>
            where
                E: Error,
            {
                v.try_into().map_err(|_| E::invalid_length(v.len(), &self))
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut out = [0u8; 64];
                for (idx, item) in out.iter_mut().enumerate() {
                    *item = seq
                        .next_element()?
                        .ok_or_else(|| A::Error::invalid_length(idx, &self))?;
                }
                Ok(out)
            }
        }

        deserializer.deserialize_bytes(Bytes64Visitor)
    }
}

// =============================================================================
// Schema version
// =============================================================================

/// Wersja schematu protokolu. Handshake porownuje wartosc klienta z serwerem;
/// mismatch = reject. Inkrementowac przy KAZDEJ breaking change w Envelope
/// lub MessageBody. Migration przez dual-version support w przejsciowym okienku.
///
/// v3 changes (2026-04-18):
///   - Envelope.sequence u32 -> u64 (overflow bug fix)
///   - SessionAuth::UserSession adds `role: Option<String>` (RBAC)
///   - Resume tokens now bind to originating_user_id (P0 fix)
/// v5 changes (2026-04-18): BREAKING - brak backward compat z nodami na v4
///   - Mesh transport zmieniony z quinn (custom TLS + ChaCha20-Poly1305 wrap +
///     epoch rotation + nonce counter + sliding window replay) na iroh
///     (QUIC z TLS 1.3 + relay fallback + LAN mDNS + DHT pkarr discovery).
///   - MeshPeerSummary.endpoint pole porzucone - iroh rozwiazuje adres po
///     EndpointId (wczesniej NodeId).
///   - ALPN zmienione na `tentaflow-mesh/v1`, `tentaflow-pairing/v2`,
///     `tentaflow-api/v1`.
///   - Custom AEAD/replay/rotation usunieta z `mesh/security.rs` - bezpieczenstwo
///     transportu zapewnia iroh TLS. Zostaje Ed25519 identity, trusted_keys,
///     PIN pairing + X25519 pin-proof derywacja, TrustRevoked broadcast.
/// v8 changes (2026-04-23):
///   - MeshNodeInfo rozszerzony o `connection` z aktywna sciezka i listą pathow
///     (p2p/relay + adresy), zeby GUI moglo pokazac realny transport mesh.
/// v9 changes (2026-04-23):
///   - `MessageBody::MeetingLiveEventBody(MeetingLiveEvent)` - unsolicited
///     broadcast dashboard GUI po każdym sukcesie `persist_meeting_event`.
///     Filtrowany server-side po owner_user_id sesji.
/// v10 changes (2026-04-24):
///   - Mesh & Network settings: `NetworkInterfacesList*`, `NetworkConfigGet*`,
///     `NetworkConfigUpdate*` - enumeracja IPv4 NIC hosta + perzistowane w DB
///     reguly bind/advertise dla iroh mesh (IPv4-only, zero v6).
/// v11 changes (R1.0f, breaking - synchronous peer rollout required):
///   - Replaced `ModelsUnifiedListRequest` / `ModelsUnifiedListResponse` (and
///     their wire types `UnifiedModel`, `UnifiedModelInstance`) with
///     `CatalogListRequest` / `CatalogListResponse` carrying the unified
///     catalog (service models + published flows + aliases) plus diagnostic
///     state per entry. Old peers cannot decode the new variants and vice
///     versa - rollout has to happen on every peer at once.
/// v12 changes (R2 RAG eradication + R2d STT redesign, breaking - synchronous
///     peer rollout required):
///   - Removed: `ModelPayload::RAG`, `ModelResult::RAG`, `RAGPayload`,
///     `RAGResult`, `RAGContext`, `RAGParams`, `RAGResponse`, `RAGChunkMetadata`,
///     `ChunkDocument`, `SearchMode`, `IngestRequest`, `IngestResponse`,
///     `IngestMetrics`, `IngestionStatus`, `DocumentContent`, `FileDataContent`,
///     `MeshRequest::RAG` variant, `MESSAGE_TYPE_RAG_REQUEST`,
///     `MESSAGE_TYPE_INGEST_REQUEST`. Old peers wysylajac requesty RAG/Ingest
///     dostaja decode error.
///   - Added (D.3): `SttRequestOptions { speaker_identification, diarization,
///     timestamps, response_format }` w `TranscriptionRequest` (multipart,
///     nie-CBOR) i `SpeakerSegment { start, end, text, speaker_label,
///     speaker_id, similarity }` w `TranscriptionResponse.speakers` (JSON).
///     Pole `speakers` jest `Option` z `skip_serializing_if` zeby starsi
///     klienci nie crashowali - ale brak guarantee dla TranscriptionRequest
///     jezeli ktokolwiek deserialize'owalby przez CBOR (REST multipart only).
// v13 changes: ServiceInfo niesie typed `request_time_parameters`
// (RequestTimeParameters + KeyValue), AudioOperation::STT pole
// `extra_params: Option<String>` (typed JSON dla sidecar multipart
// `data` field). Wire layout zmieniony - old/new node mix odrzucany
// przy handshake.
// v14 changes: dodano AddonUiPanelGet, AddonUiAction,
// AddonApplicationsList endpointy dla GUI Apps menu + UI v2
// (deklaratywne drzewo UiComponent renderowane przez frontend tf-*
// komponenty, bez HTML renderingu po stronie hosta). Trzy nowe
// MessageBody warianty (6 paired structs) - dodanie wariantu do enum
// zmienia tag value w CBOR, wymagany handshake bump.
// v15 changes: added `MessageBody::SkillsBody(SkillsPayload)` (Skills
// registry, Harness plan §3.2: List/Detail/Upsert/Delete/Fork pairs).
// New enum variant shifts CBOR tag values - handshake bump required.
// v16 changes: added `MessageBody::AgentsBody(AgentsPayload)` (Agents
// registry, Harness plan §3.3: agent CRUD + agent_runs read views +
// tool catalog). The variant is inserted after SkillsBody, shifting every
// later variant's CBOR tag value - by the convention above this mandates a
// handshake bump so old/new node mixes are rejected at handshake.
// v17 changes (breaking - synchronous peer rollout required): the API key wire
// layout changed. `ApiKeyCreateRequest` dropped its flat `scopes` field and now
// carries `key_type` + `subject_id` + `scope_resources: Vec<ResourceRef>`, and
// `ApiKeySummary` gained required fields (`key_type`, `subject_id`,
// `subject_label`, `scope_count`, `is_active`). Old peers cannot decode the new
// struct layout, so the handshake must reject mixed old/new nodes.
// v18: `Envelope.body` switched from plain `Vec<u8>` (CBOR array-of-ints) to
// `serde_bytes` (CBOR byte string) - a wire-format change for EVERY frame. A stale
// peer would pass the version check yet misdecode every body, so the handshake must
// reject mixed old/new.
// v19: `MetaSchemaVersionAck` gained `asset_build_hash: String` (server front SHA-256)
// so the client can detect a stale dashboard on every (re)connect and offer a reload.
// The Ack wire shape changed, so old/new must not mix.
// v20: added `MessageBody::VisionImportBody(VisionImportPayload)` (custom
// vision-model import over HTTPS + API key). Appended at the enum's end so no
// existing CBOR tag shifts, but a stale peer cannot decode the new variant -
// handshake bump per the convention above.
// v21: removed both Notes `MessageBody` variants (built-in Notes screen
// replaced by the notes addon). Dropping mid-enum variants shifts the CBOR tag
// of every later variant, so old/new peers must not mix.
// v22: Code Studio. `MessageBody::CodeStudioBody` grew to 131 variants (all
// appended, so that alone would not force a bump), but `MeshCommandType`
// gained the `CodeStudio*` commands AND `CodeStudioStreamPull` was RESHAPED
// in place to carry a `SessionAssertion` - a stream has to be authorized for
// a USER, not merely for a trusted node. A stale peer would decode the old
// shape and serve somebody else's session timeline, so old/new must not mix.
// v24: two independent v23 bumps met in a merge, so neither number describes the
// contract that now ships. Leaving both at 23 would let a node carrying only one
// of the two changes shake hands as compatible and then fail row by row, which is
// the silent failure this constant exists to prevent.
//
// From the event-tracking side: main-database migration 132 widens
// `compliance_retention_policies.scope_kind` with an `events` scope, and both
// `compliance_retention_policies` and `roles` replicate through the Sync Ledger
// (`sync/core_registry.rs`). No `MessageBody` layout changed, so nothing forces a
// bump on wire grounds - but a node with that migration replicates a retention row
// whose scope an older node rejects on its own CHECK and whose parser fails on the
// unknown value, silently, long after the handshake succeeded.
//
// From the meeting side: `ModelPayload` gained `FlowInvoke` and `StreamChunkType`
// gained `Transcript` (both appended). A stale Core would answer a bot's FlowInvoke
// with "unsupported payload" and a stale bot would drop Transcript chunks, so the
// sidecar/Core pair must not mix versions.
//
// From the events-browser side: `MessageBody` gained `EventsBody(EventsPayload)`
// (Zarzadzanie -> Zdarzenia, reading `run_events`). Appended at the enum's end,
// and ciborium tags variants by NAME, so no existing message re-encodes - but a
// stale peer has no such variant and cannot decode the browse request at all.
// No separate v25: 24 has not shipped, so it still describes the contract that
// will, and a second bump would only invalidate handshakes between two nodes
// that carry the same code.
//
// From the TentaVM side: `MessageBody` gained `TentaVmBody(TentaVmPayload)`
// (virtualization phase 0: dashboard summary, hosts, environment probe, jobs,
// host grants, environment settings). Appended at the enum's end, and ciborium
// tags variants by NAME, so no existing message re-encodes - a stale peer
// simply has no such variant. No separate v26: 25 has not shipped either (the
// last release tag predates its commit), so it still describes the contract
// that will, and a second bump would only invalidate handshakes between two
// nodes that carry the same code.
//
//
// Also from phase 0: `MessageBody` gained `MeshNodeProfileSet{Request,Response}`
// (the admin edit of `sync_nodes.node_kind` / `sync_nodes.operator` in the Mesh
// screen), and `MeshNodeInfo` gained the two fields it reads back. The variants
// sit next to the other mesh ones rather than at the end of the enum, which is
// harmless for a reason worth stating exactly: ciborium tags a variant by NAME
// and ignores its index (`ser/mod.rs`, `serialize_newtype_variant`), so variant
// position is not part of the wire at all. The new struct fields carry
// `#[serde(default)]`, so nothing already on the wire re-encodes either. No
// separate v27 for the same reason as v25 and v26.
//
// Both turn into one loud handshake refusal, which is the failure mode
// "rebuild all mesh nodes together" (CLAUDE.md) assumes.
//
// v25: added `MessageBody::ModelConversionBody(ModelConversionPayload)` (TF→ONNX
// deploy-wizard step, ROADMAP Z11) - async start + poll, same contract as the
// PyTorch→ONNX LLM export. Appended at the enum's end, and ciborium tags
// variants by NAME, so no existing message re-encodes - but a stale peer has
// no such variant and cannot decode either half of the exchange.
//
// v26: added `MessageBody::EnvironmentPromotionBody(EnvironmentPromotionPayload)`
// (node environment identity Dev/Test/Prod + manual config-bundle pull,
// ROADMAP Z12). Appended at the enum's end, same wire-safety reasoning as v25.
// Also widens `PairingFirstContactRequest` with `sender_environment` and
// `PairingFirstContactResponse::Confirm` with `receiver_environment` - both
// `#[serde(default)]`, so a stale peer still decodes the handshake, but it
// silently treats the other side as `Prod` (the conservative default) rather
// than fencing on the declared environment. `SyncOperationBody`/
// `NewSyncOperation` gain `environment: NodeEnvironment` alongside the
// existing `epoch`, same append-only pattern - a stale peer's operations
// decode as `Prod` and get fenced by `EnvironmentMismatch` like any other
// cross-environment operation, never silently accepted.
//
// v27: added `MessageBody::BusBody(crate::bus::BusPayload)` (TentaBus M1,
// SUM/tentabus/PLAN.md §6.2 - topics, consumer groups, DLQ, ACL, quotas,
// message preview, stats snapshot). Appended at the enum's end, same
// wire-safety reasoning as v25/v26.
//
// v28: merge of the app-platform line (upstream v25: native apps install and
// permission like addons, server-driven `AppsListRequest`, `AppUnavailable`
// = 13, `MessageBody::TentaNasBody`, mesh `ContainerLogs`) with the v25–v27
// line above. Both sides had shipped their own "25", so a single bump past
// both keeps every previously built node on either line refusing the
// handshake instead of half-decoding the other's messages.
//
// v29: `MessageBody::BusBody` changes shape from `bus::BusPayload` to
// `bus::BusEnvelope { instance_id, payload }` (plan-app-platform §3.1/§7
// W7) - TentaBus became a `singleton = false` native app (W1-W6), so every
// bus request/response must name which instance it addresses. This is a
// BREAKING change for `BusBody` specifically (its wire shape, not just an
// appended variant), hence the bump rather than a wire-compatible append:
// a peer still on v28 would decode a v29 `BusBody` as a `BusPayload` request
// variant reinterpreting the leading `instance_id` string bytes as whatever
// the first field of some other variant happens to be - silent
// misinterpretation, not a decode error, which is exactly what a schema
// bump exists to turn into a loud handshake refusal instead.
//
// v30 removes the `AgentCredential*` variants of `CodeStudioPayload` and the
// `AgentCredentialInfo` struct they carried. Nothing is appended here. This
// wire tags variants by NAME (ciborium external tagging), so a v29 peer still
// sending one is not silently misread as some other variant - it fails to
// decode as an unknown variant. It fails at REQUEST time, though, as a decode
// error on a single message, and only once a user reaches that feature; the
// bump is what turns a mixed fleet into a refusal at connect, before a peer
// that cannot be served is up. An account's credential now travels as
// `CredentialSetRequest` in the provider-account family; the node-local vault
// the old variants addressed is gone.
//
// v31 removes `MeshCommandType::AgentAccountMove`. Like v30 this is a variant
// removal, not a shape change, and the mesh command enum is serde externally
// tagged too - so the variant NAME travels on the wire and a v30 peer still
// sending it fails to decode rather than being misread. That failure would
// otherwise arrive mid-mesh-command, on the one path that carried a credential
// payload; the bump turns it into a handshake refusal at connect. Every mesh
// node is rebuilt together on a bump. The relocation this command drove is gone
// - an account's credential is refreshed by its `home_node_id` and reaches
// other nodes as fanned-out revisions - so nothing replaces the variant.
//
// v32 removes the entire old "agent account = services row" path: the
// `ServicePayload::ReqAgent`/`ResAgent` variants (and the
// `ServiceAgentRequest`/`ServiceAgentResponse` structs they carried) and the
// dead `MeshCommandResponsePayload::AgentRpcResult`. Like v30/v31 these are
// variant removals on externally-tagged enums, not shape changes, so a peer
// still on v31 would fail to decode rather than misread - but only once it
// actually sent one, mid-request. The bump turns that into a handshake
// refusal at connect instead. A coding agent (codex/claude-code/grok-build/
// muse-code) is never deployed as a `services` row any more: it runs through
// a provider account and an on-demand bridge (`services::agent_runtime`),
// addressed by account id, not by service id - nothing replaces these
// variants because nothing on the new path ever named a service row to
// begin with.
//
// Also from F3-REST (schema registry REST, `bus_schema_registry` API-key
// scopes): `IamPayload` gained `ReqListOrganizations`/`ResListOrganizations`
// (appended; ciborium tags by NAME), and `ResourceRef`,
// `ApiKeyScopeSetRequest`, `ApiKeyScopeClearRequest` and `PermissionEntry`
// gained an `action` field with `#[serde(default)]`, so nothing already on the
// wire re-encodes. No separate v33: 32 has not shipped either.
//
// v33 renames the knowledge tools of agents (`core.project_*` ->
// `core.knowledge_*`, `flow.project_knowledge` -> `flow.knowledge_ask`), the
// flow tool target (`project` -> `knowledge`) and the knowledge block
// (`project_knowledge` -> `knowledge_search`). None of these is a protocol
// type: they live inside the agent and flow rows the Sync Ledger replicates,
// which core migration 217 rewrites on every node. A v32 peer would keep
// sending rows with the old names into a fleet whose engine no longer knows
// them, so the bump refuses it at connect.
pub const SCHEMA_VERSION: u16 = 33;

// =============================================================================
// Message kind discriminants
// =============================================================================

/// Klasyfikacja wiadomosci w `Envelope.message_kind`.
/// Discriminant u16 -> wariant `MessageBody`. Trzymane jako stale (a nie enum)
/// zeby dodawanie variantow bylo additive bez zmiany header layoutu.
/// Zakres 0x0000-0x0FFF = client<->node, 0x1000-0x1FFF = node<->node mesh,
/// 0x2000-0x2FFF = pairing/trust, 0x3000-0x3FFF = management, 0xF000+ = meta.
pub mod message_kind {
    /// Placeholder: meta - schema version check przy handshake.
    pub const META_SCHEMA_VERSION_CHECK: u16 = 0xF001;
    /// Placeholder: meta - bledy protokolu (malformed frame, policy reject).
    pub const META_PROTOCOL_ERROR: u16 = 0xF002;
    /// Placeholder: meta - heartbeat/ping dla WSS keepalive.
    pub const META_HEARTBEAT: u16 = 0xF003;
    /// Placeholder: meta - cancel aktywnego streama po correlation_id.
    pub const META_CANCEL_STREAM: u16 = 0xF004;
}

// =============================================================================
// Routing
// =============================================================================

/// Jak zaadresowany jest ten frame.
/// `Direct` = serwer/klient obsluguje lokalnie. `Forward` = adresat to inny
/// node w mesh, obecny node ma tylko przekazac (z policy re-check po stronie B).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum Routing {
    /// Adresat = ten node/klient.
    Direct,
    /// Adresat = inny node mesh (32-byte Ed25519 public key).
    Forward { target_node_id: [u8; 32] },
}

// =============================================================================
// Envelope flags (plain u8, no bitflags dep)
// =============================================================================

/// Flagi bitowe w headerze frame. Surowy u8 zamiast `bitflags!` zeby uniknac
/// dodatkowej zaleznosci (krytyczne dla WASM bundle size).
///
/// Bit layout:
/// - 0x01 IS_ERROR - body to `MessageBody::Error`
/// - 0x02 IS_STREAM_CHUNK - jeden z frameow streamingowej odpowiedzi
/// - 0x04 IS_STREAM_END - ostatni frame streama (opcjonalnie z usage/payload)
/// - 0x08 .. 0x80 - zarezerwowane
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct EnvelopeFlags(pub u8);

impl EnvelopeFlags {
    pub const NONE: Self = Self(0);
    pub const IS_ERROR: Self = Self(0b0000_0001);
    pub const IS_STREAM_CHUNK: Self = Self(0b0000_0010);
    pub const IS_STREAM_END: Self = Self(0b0000_0100);

    pub fn empty() -> Self {
        Self::NONE
    }

    pub fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    pub fn bits(self) -> u8 {
        self.0
    }
}

impl std::ops::BitOr for EnvelopeFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for EnvelopeFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

// =============================================================================
// SessionAuth (reference do typu autoryzacji sesji)
// =============================================================================

/// Typ autoryzacji sesji, z ktorej wyszedl originating request.
/// Ustawiane raz na connection handshake (WSS upgrade / QUIC ALPN accept)
/// i przenoszone w `SignedSessionClaim` przy mesh forward.
///
/// Nigdy nie jest re-negotiowane per-message.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum SessionAuth {
    /// Publiczne endpointy (OpenAI-compat `/v1/*`). Brak user contextu.
    Anonymous,
    /// Zewnetrzny klient uwierzytelniony przez API key (key_id do logowania).
    ApiKey { key_id: String },
    /// Browser GUI przez WSS; user_id jako 16-byte UUID. `role` z JWT claims
    /// ("admin" / "user" / itp.); None gdy claims nie maja role field.
    UserSession {
        user_id: [u8; 16],
        role: Option<String>,
    },
    /// Mesh peer trusted przez pairing; node_id = Ed25519 pubkey, epoch = key rotation.
    MeshTrust { node_id: [u8; 32], epoch: u32 },
}

// =============================================================================
// SignedSessionClaim
// =============================================================================

/// Przenoszone w forwarded envelopes. Pozwala Node B's PermissionCheckerowi
/// re-check policy przeciwko originating user context, bez mutacji inner
/// MessageBody.
///
/// THREAT MODEL (explicit):
/// Trust mesh boundary zaklada no node compromise. Ten claim to permission-aliasing
/// primitive dla forwardowanych operacji, NIE defense-in-depth przeciwko
/// compromised forwarding node. Jesli Node A skompromitowany, attacker z kluczem A
/// moze forge claim dla dowolnego user_id - Node B zaufa bo A jest w trusted_keys.
/// Realna mitigation: timely TrustRevoked broadcast + epoch rotation (24h + 7d grace).
///
/// Signature pokrywa canonical bytes: `signing_message()` output.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct SignedSessionClaim {
    /// UUID uzytkownika ktory zainicjowal lancuch requestow (16 bajtow raw UUID).
    pub originating_user_id: [u8; 16],
    /// Typ auth z ktorego lancuch wyszedl (np. UserSession vs ApiKey).
    pub originating_session_type: SessionAuth,
    /// Unix epoch (sekundy) wystawienia claima. Sluzy do wygasania.
    pub issued_at_epoch: u64,
    /// Ed25519 public key noda ktory forwarduje (32 bajty).
    pub forwarding_node_id: [u8; 32],
    /// Ed25519 signature nad `signing_message()` (64 bajty).
    #[serde(with = "serde_array64")]
    pub signature: [u8; 64],
}

impl SignedSessionClaim {
    /// Kanoniczne bajty do podpisu/weryfikacji. Deterministyczne, little-endian,
    /// bez paddingu CBOR. Format (134+ bajtow):
    ///   [16] originating_user_id
    ///   [8]  issued_at_epoch (LE)
    ///   [32] forwarding_node_id
    ///   [1]  session_type discriminant (0=Anon, 1=ApiKey, 2=UserSession, 3=MeshTrust)
    ///   [..] session_type extra bytes (key_id utf8 / user_id / node_id+epoch)
    ///
    /// UWAGA: format MUSI byc stable - zmiana = invalidacja wszystkich podpisanych
    /// claimow. Gdy potrzeba rozszerzenia, nowy discriminant a nie mutacja istniejacego.
    pub fn signing_message(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(128);
        buf.extend_from_slice(&self.originating_user_id);
        buf.extend_from_slice(&self.issued_at_epoch.to_le_bytes());
        buf.extend_from_slice(&self.forwarding_node_id);
        match &self.originating_session_type {
            SessionAuth::Anonymous => {
                buf.push(0);
            }
            SessionAuth::ApiKey { key_id } => {
                buf.push(1);
                let bytes = key_id.as_bytes();
                buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                buf.extend_from_slice(bytes);
            }
            SessionAuth::UserSession { user_id, role } => {
                buf.push(2);
                buf.extend_from_slice(user_id);
                let role_bytes = role.as_deref().unwrap_or("").as_bytes();
                buf.extend_from_slice(&(role_bytes.len() as u32).to_le_bytes());
                buf.extend_from_slice(role_bytes);
            }
            SessionAuth::MeshTrust { node_id, epoch } => {
                buf.push(3);
                buf.extend_from_slice(node_id);
                buf.extend_from_slice(&epoch.to_le_bytes());
            }
        }
        buf
    }
}

// =============================================================================
// Envelope
// =============================================================================

/// Framing header dla jednej wiadomosci WSS/QUIC.
///
/// Body jest trzymane jako `Vec<u8>` (CBOR-serializowane MessageBody). Taki
/// layered pattern pozwala:
/// 1. Zdekodowac tylko envelope (policy check) zanim tkniemy drozszy body.
/// 2. Forwardowac frame bit-for-bit przez mesh bez re-encode payloadu.
/// 3. Wyabstrahowac opaque body = MessageBody trzymany w osobnym module.
///
/// Wire-level: caly `Envelope` jest CBOR-encoded w jeden WSS binary frame.
/// `CBOR::access` z bytecheck NA KAZDYM WSS input (nigdy `access_unchecked`).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct Envelope {
    /// Wersja schematu. Klient wysyla swoja, serwer odrzuca mismatch.
    pub schema_version: u16,
    /// Linkuje request z response/stream chunkami. Per-connection unikalny.
    pub correlation_id: u64,
    /// Per-connection counter. Replay window (sliding) na serwerze. u64 zeby
    /// uniknac overflow na long-lived connections (4B+ frames).
    pub sequence: u64,
    /// Discriminant wariantu MessageBody (patrz `message_kind` module).
    pub message_kind: u16,
    /// Flagi bitowe (error / stream chunk / stream end).
    pub flags: EnvelopeFlags,
    /// Direct (local) vs Forward (do innego noda mesh).
    pub routing: Routing,
    /// Wypelniane gdy Node A forwarduje do Node B. Node B re-checks policy.
    pub forwarded_session_claim: Option<SignedSessionClaim>,
    /// CBOR-serializowany MessageBody jako opaque bytes. `serde_bytes` wymusza CBOR
    /// byte string (jeden bulk copy przy encode/decode) zamiast tablicy integerow
    /// per-bajt - bez tego KAZDA klatka (do ~1 MB lidar/depth/fMP4) dekoduje sie
    /// bajt-po-bajcie w ciborium na main-thready (zacinanie renderu).
    #[serde(with = "serde_bytes")]
    pub body: Vec<u8>,
}

impl Envelope {
    /// Nowy direct-routed envelope bez session claima (zwykly client->node).
    pub fn new_direct(
        correlation_id: u64,
        sequence: u64,
        message_kind: u16,
        body: Vec<u8>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            correlation_id,
            sequence,
            message_kind,
            flags: EnvelopeFlags::empty(),
            routing: Routing::Direct,
            forwarded_session_claim: None,
            body,
        }
    }

    /// Nowy forward envelope z session claim (node A -> node B).
    pub fn new_forward(
        correlation_id: u64,
        sequence: u64,
        message_kind: u16,
        target_node_id: [u8; 32],
        claim: SignedSessionClaim,
        body: Vec<u8>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            correlation_id,
            sequence,
            message_kind,
            flags: EnvelopeFlags::empty(),
            routing: Routing::Forward { target_node_id },
            forwarded_session_claim: Some(claim),
            body,
        }
    }

    /// Helper dla response z is_error set.
    pub fn with_error_flag(mut self) -> Self {
        self.flags.insert(EnvelopeFlags::IS_ERROR);
        self
    }

    /// Helper dla stream chunka.
    pub fn with_stream_chunk(mut self) -> Self {
        self.flags.insert(EnvelopeFlags::IS_STREAM_CHUNK);
        self
    }

    /// Helper dla koncowego frame streama.
    pub fn with_stream_end(mut self) -> Self {
        self.flags.insert(EnvelopeFlags::IS_STREAM_END);
        self
    }
}

// =============================================================================
// Testy
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_claim() -> SignedSessionClaim {
        SignedSessionClaim {
            originating_user_id: [7u8; 16],
            originating_session_type: SessionAuth::UserSession {
                user_id: [7u8; 16],
                role: Some("user".to_string()),
            },
            issued_at_epoch: 1_700_000_000,
            forwarding_node_id: [9u8; 32],
            signature: [0u8; 64],
        }
    }

    #[test]
    fn envelope_direct_round_trip() {
        let env = Envelope::new_direct(42, 1, message_kind::META_HEARTBEAT, vec![1, 2, 3, 4]);
        let bytes = crate::cbor::encode(&env).expect("encode");
        let decoded: Envelope = crate::cbor::decode::<Envelope>(&bytes).expect("decode");
        assert_eq!(decoded, env);
        assert_eq!(decoded.schema_version, SCHEMA_VERSION);
        assert!(matches!(decoded.routing, Routing::Direct));
        assert!(decoded.forwarded_session_claim.is_none());
    }

    #[test]
    fn envelope_forward_with_claim_round_trip() {
        let claim = sample_claim();
        let env = Envelope::new_forward(
            99,
            7,
            message_kind::META_PROTOCOL_ERROR,
            [9u8; 32],
            claim.clone(),
            vec![0xAA, 0xBB],
        );
        let bytes = crate::cbor::encode(&env).expect("encode");
        let decoded: Envelope = crate::cbor::decode::<Envelope>(&bytes).expect("decode");
        assert_eq!(decoded, env);
        match decoded.routing {
            Routing::Forward { target_node_id } => assert_eq!(target_node_id, [9u8; 32]),
            _ => panic!("expected Forward routing"),
        }
        assert_eq!(decoded.forwarded_session_claim.as_ref().unwrap(), &claim);
    }

    #[test]
    fn envelope_flags_helpers_work() {
        let mut f = EnvelopeFlags::empty();
        assert!(!f.contains(EnvelopeFlags::IS_ERROR));
        f.insert(EnvelopeFlags::IS_STREAM_CHUNK);
        f.insert(EnvelopeFlags::IS_STREAM_END);
        assert!(f.contains(EnvelopeFlags::IS_STREAM_CHUNK));
        assert!(f.contains(EnvelopeFlags::IS_STREAM_END));
        assert!(!f.contains(EnvelopeFlags::IS_ERROR));
        f.remove(EnvelopeFlags::IS_STREAM_CHUNK);
        assert!(!f.contains(EnvelopeFlags::IS_STREAM_CHUNK));
        assert!(f.contains(EnvelopeFlags::IS_STREAM_END));
    }

    #[test]
    fn envelope_flags_persist_through_CBOR() {
        let mut env = Envelope::new_direct(1, 1, message_kind::META_HEARTBEAT, vec![]);
        env = env.with_stream_chunk().with_stream_end();
        let bytes = crate::cbor::encode(&env).expect("encode");
        let decoded: Envelope = crate::cbor::decode::<Envelope>(&bytes).expect("decode");
        assert!(decoded.flags.contains(EnvelopeFlags::IS_STREAM_CHUNK));
        assert!(decoded.flags.contains(EnvelopeFlags::IS_STREAM_END));
    }

    #[test]
    fn truncated_bytes_rejected() {
        let env = Envelope::new_direct(1, 1, message_kind::META_HEARTBEAT, vec![1, 2, 3, 4]);
        let bytes = crate::cbor::encode(&env).expect("encode");
        let truncated = &bytes[..bytes.len() / 2];
        let result = crate::cbor::decode::<Envelope>(truncated);
        assert!(
            result.is_err(),
            "truncated bytes must fail bytecheck validation"
        );
    }

    #[test]
    fn empty_bytes_rejected() {
        let result = crate::cbor::decode::<Envelope>(&[]);
        assert!(result.is_err(), "empty bytes must fail");
    }

    #[test]
    fn corrupted_tail_rejected() {
        let env = Envelope::new_direct(1, 1, message_kind::META_HEARTBEAT, vec![1, 2, 3, 4]);
        let mut bytes = crate::cbor::encode(&env).expect("encode").to_vec();
        // Truncate the tail: a short frame leaves a CBOR item (the body byte string's
        // declared length) unsatisfied, so the structural decode must reject it.
        // (Flipping a body CONTENT byte would NOT be caught - ciborium validates
        // structure, not data integrity; that is HMAC's job - so truncation is the
        // meaningful corrupted-tail case.)
        bytes.pop();
        let result = crate::cbor::decode::<Envelope>(&bytes);
        assert!(
            result.is_err(),
            "truncated tail must fail structural decode"
        );
    }

    #[test]
    fn signing_message_stable_layout() {
        let claim = sample_claim();
        let msg = claim.signing_message();
        // [16] user_id + [8] epoch + [32] node_id + [1] discriminant
        // + [16] UserSession.user_id + [4] role_len + [4] "user" bytes
        assert_eq!(msg.len(), 16 + 8 + 32 + 1 + 16 + 4 + 4);
        assert_eq!(&msg[0..16], &[7u8; 16]);
        assert_eq!(&msg[16..24], &1_700_000_000u64.to_le_bytes(), "epoch LE");
        assert_eq!(&msg[24..56], &[9u8; 32]);
        assert_eq!(msg[56], 2, "UserSession discriminant");
        assert_eq!(&msg[57..73], &[7u8; 16], "user_id");
        assert_eq!(&msg[73..77], &4u32.to_le_bytes(), "role len");
        assert_eq!(&msg[77..81], b"user", "role bytes");
    }

    #[test]
    fn signing_message_differs_across_session_types() {
        let mut c1 = sample_claim();
        c1.originating_session_type = SessionAuth::Anonymous;
        let m1 = c1.signing_message();

        let mut c2 = sample_claim();
        c2.originating_session_type = SessionAuth::ApiKey {
            key_id: "k1".into(),
        };
        let m2 = c2.signing_message();

        let c3 = sample_claim();
        let m3 = c3.signing_message();

        let mut c4 = sample_claim();
        c4.originating_session_type = SessionAuth::MeshTrust {
            node_id: [1u8; 32],
            epoch: 42,
        };
        let m4 = c4.signing_message();

        assert_ne!(m1, m2);
        assert_ne!(m1, m3);
        assert_ne!(m2, m3);
        assert_ne!(m3, m4);
    }

    #[test]
    fn signing_message_sensitive_to_epoch() {
        let mut c1 = sample_claim();
        let m1 = c1.signing_message();
        c1.issued_at_epoch += 1;
        let m2 = c1.signing_message();
        assert_ne!(m1, m2, "epoch bump must change signing bytes");
    }

    #[test]
    fn session_auth_round_trip_all_variants() {
        for auth in [
            SessionAuth::Anonymous,
            SessionAuth::ApiKey {
                key_id: "abc123".to_string(),
            },
            SessionAuth::UserSession {
                user_id: [3u8; 16],
                role: Some("admin".to_string()),
            },
            SessionAuth::UserSession {
                user_id: [4u8; 16],
                role: None,
            },
            SessionAuth::MeshTrust {
                node_id: [5u8; 32],
                epoch: 7,
            },
        ] {
            let bytes = crate::cbor::encode(&auth).expect("encode");
            let decoded: SessionAuth = crate::cbor::decode::<SessionAuth>(&bytes).expect("decode");
            assert_eq!(decoded, auth);
        }
    }
}
