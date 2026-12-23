// =============================================================================
// File: api/dashboard/handlers_meeting.rs
// Opis: Handlery protokolu binarnego dla Meeting Bot. Wywoluja MeetingManager
//       (spawn kontenera, alokacja portow, zapis sesji w DB). Summary generator
//       wolan do router/chat dla modelu ustawionego w meeting_settings.
// =============================================================================

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    MeetingActionItemItem, MeetingActionItemStatusUpdateResponse, MeetingActionItemsListResponse,
    MeetingActiveSessionResponse, MeetingPayload, MeetingSessionDescriptor,
    MeetingSessionDetailResponse, MeetingSessionLeaveResponse, MeetingSessionListResponse,
    MeetingSessionStartResponse, MeetingSettingKv, MeetingSettingsGetResponse,
    MeetingSettingsUpdateResponse, MeetingSummariesListResponse, MeetingSummaryItem,
    MeetingTranscriptEntry, MeetingTranscriptExportResponse, MeetingTranscriptsListResponse,
    MessageBody, ProtocolError, ProtocolErrorCode, SessionAuth,
};

use crate::db::repository;
use crate::dispatch::HandlerContext;
use crate::meeting::StartSessionRequest;

fn internal(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("meeting: {}", e))
}

const PACKAGE_ID: &str = "meeting-bot";
const PERM_READ: &str = "meeting.read";
const PERM_WRITE: &str = "meeting.write";
/// Sending the bot into a meeting (and pulling it out) is its own grant -
/// a recorder joining a call is a heavier act than editing meeting notes.
const PERM_CONTROL: &str = "meeting.control";

// App-platform gate (P2.4): availability (installed + enabled instance) and
// access come from the addon permission matrix.
fn require_perm(ctx: &HandlerContext, permission_id: &str) -> Result<(), ProtocolError> {
    crate::dispatch::app_gate::require_app_permission(ctx, PACKAGE_ID, permission_id).map(|_| ())
}

fn bad_request(msg: &str) -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::InvalidFrame, msg.to_string())
}

fn current_user_id(ctx: &HandlerContext) -> Option<String> {
    match &ctx.session {
        SessionAuth::UserSession { user_id, .. } => {
            Some(uuid::Uuid::from_bytes(*user_id).to_string())
        }
        _ => None,
    }
}

/// The meeting bot opens this URL from inside its container, so a URL aimed at
/// the node itself or at the local network would turn the bot into a probe of
/// services no user can reach directly.
fn validate_meeting_url(url_str: &str) -> Result<(), ProtocolError> {
    let url =
        url::Url::parse(url_str).map_err(|_| bad_request("meeting_url must be a valid URL"))?;
    if url.scheme() != "https" {
        return Err(bad_request("meeting_url must use https"));
    }
    let internal = match url.host() {
        None => return Err(bad_request("meeting_url must have a host")),
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost") || !name.contains('.')
        }
        Some(url::Host::Ipv4(ip)) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
        }
        Some(url::Host::Ipv6(ip)) => {
            let segments = ip.segments();
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.to_ipv4_mapped().is_some()
                || (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] & 0xffc0) == 0xfe80
        }
    };
    if internal {
        return Err(bad_request(
            "meeting_url must point to a public meeting service",
        ));
    }
    Ok(())
}

fn meeting_payload<'a>(req: &'a MessageBody) -> Result<&'a MeetingPayload, ProtocolError> {
    match req {
        MessageBody::MeetingBody(p) => Ok(p),
        _ => Err(bad_request("expected MeetingBody")),
    }
}

/// Konwertuje descriptor z managera na protokolowy wariant (puste Option -> "").
fn desc_to_proto(d: crate::meeting::SessionDescriptor) -> MeetingSessionDescriptor {
    MeetingSessionDescriptor {
        session_id: d.session_id,
        meeting_key: d.meeting_key,
        meeting_url: d.meeting_url.unwrap_or_default(),
        title: d.title.unwrap_or_default(),
        status: d.status,
        started_at: d.started_at,
        last_activity_at: d.last_activity_at,
        ended_at: d.ended_at.unwrap_or_default(),
        platform: d.platform.unwrap_or_default(),
        entry_count: d.entry_count,
        quic_port: d.quic_port.map(|p| p as i32).unwrap_or(0),
        vnc_port: d.vnc_port.map(|p| p as i32).unwrap_or(0),
        novnc_port: d.novnc_port.map(|p| p as i32).unwrap_or(0),
        bot_endpoint_id: d.bot_endpoint_id.unwrap_or_default(),
        container_name: d.container_name.unwrap_or_default(),
        owner_user_id: d.owner_user_id.unwrap_or_default(),
        lifecycle_stage: d.lifecycle_stage.unwrap_or_default(),
        lifecycle_details: d.lifecycle_details.unwrap_or_default(),
        backend_stt_model: d.backend_stt_model.unwrap_or_default(),
        backend_tts_model: d.backend_tts_model.unwrap_or_default(),
        backend_summarization_model: d.backend_summarization_model.unwrap_or_default(),
        backend_streaming_latency_ms: d.backend_streaming_latency_ms.unwrap_or(-1),
        backend_total_participants: d.backend_total_participants.unwrap_or(-1),
    }
}

fn empty_desc() -> MeetingSessionDescriptor {
    MeetingSessionDescriptor {
        session_id: 0,
        meeting_key: String::new(),
        meeting_url: String::new(),
        title: String::new(),
        status: String::new(),
        started_at: String::new(),
        last_activity_at: String::new(),
        ended_at: String::new(),
        platform: String::new(),
        entry_count: 0,
        quic_port: 0,
        vnc_port: 0,
        novnc_port: 0,
        bot_endpoint_id: String::new(),
        container_name: String::new(),
        owner_user_id: String::new(),
        lifecycle_stage: String::new(),
        lifecycle_details: String::new(),
        backend_stt_model: String::new(),
        backend_tts_model: String::new(),
        backend_summarization_model: String::new(),
        backend_streaming_latency_ms: -1,
        backend_total_participants: -1,
    }
}

fn row_to_entry(r: repository::transcripts::TranscriptRow) -> MeetingTranscriptEntry {
    MeetingTranscriptEntry {
        id: r.id,
        session_id: r.session_id,
        timestamp_ms: r.timestamp_ms,
        speaker: crate::meeting::display_name(&r.speaker).unwrap_or_default(),
        text: r.text,
        model: r.model,
    }
}

// =============================================================================
// 1. Session start
// =============================================================================

#[handler(variant = "MeetingSessionStartRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn meeting_session_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_CONTROL)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqSessionStart(r) = payload else {
        return Err(bad_request("expected ReqSessionStart"));
    };
    if r.meeting_url.trim().is_empty() {
        return Err(bad_request("meeting_url wymagany"));
    }
    if r.meeting_url.len() > 2048 {
        return Err(bad_request("meeting_url za długi"));
    }
    validate_meeting_url(&r.meeting_url)?;
    let owner = current_user_id(ctx).ok_or_else(|| bad_request("user session required"))?;
    // The per-user Meeting Bot setting `flow_id` picks the flow of every turn;
    // an unset or dangling id falls back to the factory Meeting Bot flow in
    // `resolve_aliases`, so a deleted flow never breaks the next session.
    let db = &ctx.state.db;
    let configured_flow =
        crate::db::repository::transcripts::get_user_setting(db, &owner, "flow_id")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .filter(|id| {
                crate::db::repository::get_flow(db, id)
                    .ok()
                    .flatten()
                    .is_some()
            });
    // Left empty, these are the aliases an administrator set for meetings.
    let named = [
        (&r.stt_alias, "teams-stt"),
        (&r.tts_alias, "teams-tts"),
        (&r.llm_alias, "teams-llm"),
    ];
    for (model, _) in named
        .into_iter()
        .filter(|(model, set)| !model.is_empty() && model != set)
    {
        crate::dispatch::model_rights::require_model(ctx, model)?;
    }
    if let Some(flow) = configured_flow
        .as_deref()
        .filter(|flow| *flow != crate::db::seed::MEETING_BOT_FLOW_ID)
    {
        crate::dispatch::model_rights::require_flow(ctx, flow)?;
    }
    let start = StartSessionRequest {
        org_id: ctx.org_context.as_ref().ok_or_else(|| bad_request("org context required"))?.org_id.clone(),
        meeting_url: r.meeting_url.clone(),
        title: if r.title.is_empty() {
            None
        } else {
            Some(r.title.clone())
        },
        platform: if r.platform.is_empty() {
            "teams".into()
        } else {
            r.platform.clone()
        },
        owner_user_id: owner,
        bot_name: if r.bot_name.is_empty() {
            "TentaFlow".into()
        } else {
            r.bot_name.clone()
        },
        stt_alias: if r.stt_alias.is_empty() {
            None
        } else {
            Some(r.stt_alias.clone())
        },
        tts_alias: if r.tts_alias.is_empty() {
            None
        } else {
            Some(r.tts_alias.clone())
        },
        // Wire protocol ma jedno pole llm_alias - teams-bot rozdziela LLM na:
        //   * summarization (okresowe podsumowanie, default teams-summarization)
        //   * llm (real-time odpowiedzi bota, default teams-llm)
        //   * flow (orchestrator, default teams-flow)
        // Aktualnie wire `llm_alias` mapuje sie i na summarization i na llm
        // jednoczesnie - caller posylajacy `llm_alias` chce miec ten sam model
        // na obu rolach. Operator moze pozniej rozdzielic w dashboardzie.
        summarization_alias: if r.llm_alias.is_empty() {
            None
        } else {
            Some(r.llm_alias.clone())
        },
        flow_id: configured_flow,
        llm_alias: if r.llm_alias.is_empty() {
            None
        } else {
            Some(r.llm_alias.clone())
        },
        // Bot odpowiada w real-time gdy:
        //   - caller wprost poda llm_alias w payload (jawnie chce odpowiedzi), LUB
        //   - alias `teams-llm` w DB ma niepusty `target_model` (deploy LLM
        //     wpial cos do aliasu, np. przez auto-bind albo recznie w UI)
        // Bez tego respond_enabled=false → bot tylko transkrybuje + summary.
        respond_enabled: {
            let has_explicit = !r.llm_alias.is_empty();
            let has_default_alias =
                crate::db::repository::resolve_model_alias(&ctx.state.db, "teams-llm", None)
                    .ok()
                    .flatten()
                    .map(|a| !a.target_model.trim().is_empty())
                    .unwrap_or(false);
            Some(has_explicit || has_default_alias)
        },
    };
    let desc = ctx
        .state
        .meeting_manager
        .start_session(start)
        .await
        .map_err(internal)?;
    Ok(MessageBody::MeetingBody(MeetingPayload::ResSessionStart(
        MeetingSessionStartResponse {
            session: desc_to_proto(desc),
        },
    )))
}

// =============================================================================
// 2. Session leave
// =============================================================================

#[handler(variant = "MeetingSessionLeaveRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn meeting_session_leave(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_CONTROL)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqSessionLeave(r) = payload else {
        return Err(bad_request("expected ReqSessionLeave"));
    };
    owned_session_detail(ctx, r.session_id)?;
    ctx.state
        .meeting_manager
        .leave_session(r.session_id)
        .await
        .map_err(internal)?;
    Ok(MessageBody::MeetingBody(MeetingPayload::ResSessionLeave(
        MeetingSessionLeaveResponse { ok: true },
    )))
}

// =============================================================================
// 3. Session list
// =============================================================================

#[handler(variant = "MeetingSessionListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_session_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_READ)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqSessionList(r) = payload else {
        return Err(bad_request("expected ReqSessionList"));
    };
    // BOLA: only_mine=false widzi wszystkie sesje - wymagamy admina. User bez
    // admina dostaje tylko swoje sesje niezależnie od flagi.
    let uid = current_user_id(ctx);
    let owner = if !r.only_mine && is_admin(ctx) {
        None
    } else {
        uid
    };
    let sessions = ctx
        .state
        .meeting_manager
        .session_list(owner.as_deref())
        .map_err(internal)?
        .into_iter()
        .map(desc_to_proto)
        .collect();
    Ok(MessageBody::MeetingBody(MeetingPayload::ResSessionList(
        MeetingSessionListResponse { sessions },
    )))
}

fn is_admin(ctx: &HandlerContext) -> bool {
    matches!(
        &ctx.session,
        SessionAuth::UserSession { role: Some(r), .. } if r == "admin"
    )
}

// =============================================================================
// 4. Session detail
// =============================================================================

#[handler(variant = "MeetingSessionDetailRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_session_detail(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_READ)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqSessionDetail(r) = payload else {
        return Err(bad_request("expected ReqSessionDetail"));
    };
    let desc = owned_session_detail(ctx, r.session_id)?;
    let transcripts = if r.include_transcripts {
        repository::transcripts::list_transcripts(&ctx.state.db, r.session_id)
            .map_err(internal)?
            .into_iter()
            .map(row_to_entry)
            .collect()
    } else {
        Vec::new()
    };
    let resp = MeetingSessionDetailResponse {
        session: desc_to_proto(desc),
        transcripts,
    };
    Ok(MessageBody::MeetingBody(MeetingPayload::ResSessionDetail(
        resp,
    )))
}

// =============================================================================
// 5. Transcripts list (polled during live session)
// =============================================================================

#[handler(variant = "MeetingTranscriptsListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_transcripts_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_READ)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqTranscriptsList(r) = payload else {
        return Err(bad_request("expected ReqTranscriptsList"));
    };
    owned_session_detail(ctx, r.session_id)?;
    let all =
        repository::transcripts::list_transcripts(&ctx.state.db, r.session_id).map_err(internal)?;
    let entries: Vec<MeetingTranscriptEntry> = all
        .into_iter()
        .filter(|t| r.since_ms == 0 || t.timestamp_ms > r.since_ms)
        .map(row_to_entry)
        .collect();
    Ok(MessageBody::MeetingBody(
        MeetingPayload::ResTranscriptsList(MeetingTranscriptsListResponse { entries }),
    ))
}

// =============================================================================
// 6. Active session - UI refresh helper
// =============================================================================

#[handler(variant = "MeetingActiveSessionRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_active_session(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_READ)?;
    let uid = current_user_id(ctx).ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "session missing user_id")
    })?;
    let active = ctx
        .state
        .meeting_manager
        .active_for_user(&uid)
        .map_err(internal)?;
    let resp = match active {
        Some(d) => MeetingActiveSessionResponse {
            has_active: true,
            session: desc_to_proto(d),
        },
        None => MeetingActiveSessionResponse {
            has_active: false,
            session: empty_desc(),
        },
    };
    Ok(MessageBody::MeetingBody(MeetingPayload::ResActiveSession(
        resp,
    )))
}

// =============================================================================
// 8. Settings get
// =============================================================================

#[handler(variant = "MeetingSettingsGetRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_settings_get(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_READ)?;
    let uid = current_user_id(ctx).ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "session missing user_id")
    })?;
    let rows =
        repository::transcripts::list_user_settings(&ctx.state.db, &uid).map_err(internal)?;
    let settings = rows
        .into_iter()
        .map(|(k, v)| MeetingSettingKv { key: k, value: v })
        .collect();
    Ok(MessageBody::MeetingBody(MeetingPayload::ResSettingsGet(
        MeetingSettingsGetResponse { settings },
    )))
}

// =============================================================================
// 9. Settings update
// =============================================================================

#[handler(variant = "MeetingSettingsUpdateRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_settings_update(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_WRITE)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqSettingsUpdate(r) = payload else {
        return Err(bad_request("expected ReqSettingsUpdate"));
    };
    let uid = current_user_id(ctx).ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "session missing user_id")
    })?;
    for kv in &r.settings {
        if kv.key.is_empty() || kv.key.len() > 128 {
            return Err(bad_request("key pusty lub >128 znaków"));
        }
        if kv.value.len() > 1024 {
            return Err(bad_request("value >1024 znaków"));
        }
        repository::transcripts::set_user_setting(&ctx.state.db, &uid, &kv.key, &kv.value)
            .map_err(internal)?;
    }
    Ok(MessageBody::MeetingBody(MeetingPayload::ResSettingsUpdate(
        MeetingSettingsUpdateResponse { ok: true },
    )))
}

// =============================================================================
// 10. Summaries list (po-sesyjne, historyczne)
// =============================================================================

/// Loads a session addressed by its numeric id and enforces ownership. Ids are
/// sequential, so every handler taking a raw `session_id` must go through
/// here: owner or admin only, and an ownerless (legacy / external ingest)
/// session is admin-only.
fn owned_session_detail(
    ctx: &HandlerContext,
    session_id: i64,
) -> Result<crate::meeting::SessionDescriptor, ProtocolError> {
    let desc = ctx
        .state
        .meeting_manager
        .session_detail(session_id)
        .map_err(internal)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "session not found"))?;
    if !is_admin(ctx) {
        let me = current_user_id(ctx);
        if desc.owner_user_id.is_none() || me != desc.owner_user_id {
            return Err(ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                "nie masz dostępu do tej sesji",
            ));
        }
    }
    Ok(desc)
}

/// Weryfikuje ownership sesji i zwraca session_id. Admin widzi wszystko.
/// Sesje bez ownera (legacy) - tylko admin.
fn resolve_owned_session_id(ctx: &HandlerContext, meeting_key: &str) -> Result<i64, ProtocolError> {
    let session_id = repository::transcripts::session_id_by_meeting_key(&ctx.state.db, meeting_key)
        .map_err(internal)?
        .ok_or_else(|| {
            ProtocolError::new(ProtocolErrorCode::NotFound, "meeting session not found")
        })?;
    if is_admin(ctx) {
        return Ok(session_id);
    }
    let me = current_user_id(ctx).ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "session missing user_id")
    })?;
    let owner = repository::transcripts::owner_of_meeting_key(&ctx.state.db, meeting_key)
        .map_err(internal)?
        .flatten();
    if owner != Some(me.clone()) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "nie masz dostępu do tej sesji",
        ));
    }
    Ok(session_id)
}

#[handler(variant = "MeetingSummariesListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_summaries_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_READ)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqSummariesList(r) = payload else {
        return Err(bad_request("expected ReqSummariesList"));
    };
    let session_id = resolve_owned_session_id(ctx, &r.meeting_key)?;
    let limit = r.limit.unwrap_or(20).max(1);
    let rows =
        repository::transcripts::list_summaries_for_meeting(&ctx.state.db, session_id, limit)
            .map_err(internal)?;
    let items = rows
        .into_iter()
        .map(|s| MeetingSummaryItem {
            stage: s.stage,
            decision_sources: s.decision_sources,
            id: s.id,
            created_at: s.created_at,
            decisions_text: s.decisions_text,
            summary_text: s.summary_text,
            model: s.model,
        })
        .collect();
    Ok(MessageBody::MeetingBody(MeetingPayload::ResSummariesList(
        MeetingSummariesListResponse { items },
    )))
}

// =============================================================================
// 11. Action items list
// =============================================================================

#[handler(variant = "MeetingActionItemsListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_action_items_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_READ)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqActionItemsList(r) = payload else {
        return Err(bad_request("expected ReqActionItemsList"));
    };
    let session_id = resolve_owned_session_id(ctx, &r.meeting_key)?;
    // Wczesna walidacja statusu: CHECK constraint w DB ogranicza sie do trzech
    // wartosci, ale filtr wchodzi w WHERE - niepoprawna wartosc zwrocilaby
    // pusta liste zamiast bledu. Zwracamy 400 dla czytelnego feedbacku GUI.
    if let Some(s) = r.status_filter.as_deref() {
        if !matches!(s, "pending" | "done" | "cancelled") {
            return Err(bad_request("status_filter musi być pending/done/cancelled"));
        }
    }
    let rows = repository::transcripts::list_action_items_for_meeting(
        &ctx.state.db,
        session_id,
        r.status_filter.as_deref(),
    )
    .map_err(internal)?;
    let items = rows
        .into_iter()
        .map(|a| MeetingActionItemItem {
            source_ms: a.source_ms,
            id: a.id,
            owner: a.owner,
            task: a.task,
            deadline: a.deadline,
            status: a.status,
            created_at: a.created_at,
            updated_at: a.updated_at,
        })
        .collect();
    Ok(MessageBody::MeetingBody(
        MeetingPayload::ResActionItemsList(MeetingActionItemsListResponse { items }),
    ))
}

// =============================================================================
// 12. Action item status update
// =============================================================================

#[handler(variant = "MeetingActionItemStatusUpdateRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_action_item_status_update(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_WRITE)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqActionItemStatusUpdate(r) = payload else {
        return Err(bad_request("expected ReqActionItemStatusUpdate"));
    };
    if !matches!(r.status.as_str(), "pending" | "done" | "cancelled") {
        return Err(bad_request("status musi być pending/done/cancelled"));
    }
    // Ownership: sprawdzamy przez join item -> session -> owner. Bezposredniego
    // helpera nie ma, wiec czytamy session_id z wiersza i delegujemy do
    // resolve_owned_session_id po meeting_key. Jesli item nie istnieje -> 404
    // (zgodne z update zwracajacym 0 rows).
    let session_id = {
        let conn = ctx
            .state
            .db
            .read()
            .map_err(|e| internal(format!("database lock: {}", e)))?;
        conn.query_row::<i64, _, _>(
            "SELECT session_id FROM meeting_action_items WHERE id = ?1",
            rusqlite::params![r.item_id],
            |row| row.get(0),
        )
        .ok()
    };
    let session_id = session_id
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "action item not found"))?;
    let meeting_key: String = {
        let conn = ctx
            .state
            .db
            .read()
            .map_err(|e| internal(format!("database lock: {}", e)))?;
        conn.query_row(
            "SELECT meeting_key FROM meeting_sessions WHERE id = ?1",
            rusqlite::params![session_id],
            |row| row.get(0),
        )
        .map_err(internal)?
    };
    // Ta sama sciezka ACL co przy list/export - admin albo owner sesji.
    resolve_owned_session_id(ctx, &meeting_key)?;

    let ok =
        repository::transcripts::update_action_item_status(&ctx.state.db, r.item_id, &r.status)
            .map_err(internal)?;
    Ok(MessageBody::MeetingBody(
        MeetingPayload::ResActionItemStatusUpdate(MeetingActionItemStatusUpdateResponse {
            success: ok,
        }),
    ))
}

// =============================================================================
// 13. Transcript export (plain text z naglowkiem)
// =============================================================================

fn format_ts_ms(ms: i64) -> String {
    // Zamiana epoch-ms na "YYYY-MM-DD HH:MM:SS" w UTC. Celowo bez strefy -
    // transkrypt jest artefaktem sesji, nie wiadomoscia wyslana o tej godzinie
    // do usera; dodawanie TZ mylaco.
    let secs = ms / 1000;
    let naive =
        chrono::DateTime::<chrono::Utc>::from_timestamp(secs, 0).unwrap_or_else(chrono::Utc::now);
    naive.format("%Y-%m-%d %H:%M:%S").to_string()
}

#[handler(variant = "MeetingTranscriptExportRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn meeting_transcript_export(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_perm(ctx, PERM_READ)?;
    let payload = meeting_payload(req)?;
    let MeetingPayload::ReqTranscriptExport(r) = payload else {
        return Err(bad_request("expected ReqTranscriptExport"));
    };
    let session_id = resolve_owned_session_id(ctx, &r.meeting_key)?;

    let session = repository::transcripts::get_session(&ctx.state.db, session_id)
        .map_err(internal)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "session not found"))?;
    let entries =
        repository::transcripts::list_transcripts(&ctx.state.db, session_id).map_err(internal)?;

    // Naglowek: tytul (jesli jest), start, unikalni uczestnicy.
    let title = session
        .title
        .filter(|s| !s.is_empty())
        .map(|s| format!(": {s}"))
        .unwrap_or_default();
    let mut participants: Vec<String> = entries
        .iter()
        .filter_map(|e| crate::meeting::display_name(&e.speaker))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    // Deterministyczna kolejnosc juz z BTreeSet; na pustke zostaw "-".
    if participants.is_empty() {
        participants.push("-".into());
    }

    let mut out = String::with_capacity(256 + entries.len() * 80);
    out.push_str(&format!("Transkrypt spotkania{title}\n"));
    out.push_str(&format!("Rozpoczęcie: {}\n", session.started_at));
    out.push_str(&format!("Uczestnicy: {}\n", participants.join(", ")));
    out.push_str("================================\n\n");
    for e in &entries {
        out.push_str(&format!(
            "[{}] {}: {}\n",
            format_ts_ms(e.timestamp_ms),
            crate::meeting::display_name(&e.speaker)
                .as_deref()
                .unwrap_or("Nieustalony mówca"),
            e.text
        ));
    }

    Ok(MessageBody::MeetingBody(
        MeetingPayload::ResTranscriptExport(MeetingTranscriptExportResponse { content: out }),
    ))
}

// =============================================================================
// Testy
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::repository::transcripts as repo_tx;
    use crate::dispatch::state::AppState;
    use tentaflow_protocol::MeetingSummariesListRequest;

    /// Buduje deterministyczny UUID string z liczby testowej (te same int → ten
    /// sam UUID), zgodny z owner_user_id zapisywanym w fixture'ach.
    fn test_uuid(uid: i64) -> String {
        format!("00000000-0000-0000-0000-{:012}", uid)
    }

    fn user_ctx(state: std::sync::Arc<AppState>, uid: i64, admin: bool) -> HandlerContext {
        let bytes = *uuid::Uuid::parse_str(&test_uuid(uid))
            .expect("valid uuid")
            .as_bytes();
        // The handlers gate through the app-permission matrix now: register
        // the enabled meeting-bot instance (idempotent) and give the acting
        // user the full grant set - these tests exercise the OWNERSHIP rules
        // behind the gate, not the matrix itself.
        let instance = crate::dispatch::app_gate::test_support::install_app(
            &state,
            PACKAGE_ID,
            &[PERM_READ],
        );
        for perm in [PERM_WRITE, PERM_CONTROL] {
            crate::dispatch::app_gate::test_support::grant(
                &state,
                &instance,
                &test_uuid(uid),
                perm,
            );
        }
        HandlerContext {
            session: SessionAuth::UserSession {
                user_id: bytes,
                role: if admin { Some("admin".into()) } else { None },
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state,
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: Some(crate::services::rbac::middleware::OrgContext {
                user_id: test_uuid(uid),
                org_id: "org-t".to_string(),
                role_id: "role-x".to_string(),
                permissions: Default::default(),
            }),
        }
    }

    /// Tworzy sesje + ustawia owner_user_id. Zwraca (session_id, meeting_key).
    fn make_owned_session(state: &AppState, key: &str, owner: i64) -> i64 {
        let sid = repo_tx::get_or_create_session(&state.db, key, Some("u"), Some("Stand-up 22.04"))
            .expect("create session");
        {
            let conn = state.db.write().unwrap();
            conn.execute(
                "UPDATE meeting_sessions SET owner_user_id = ?1, started_at = '2024-04-23 14:22:00' WHERE id = ?2",
                rusqlite::params![test_uuid(owner), sid],
            )
            .unwrap();
        }
        sid
    }

    // ----- summaries_list ------------------------------------------------

    #[test]
    fn summaries_list_forbidden_for_non_owner() {
        let state = AppState::for_test();
        let sid = make_owned_session(&state, "m-sum-priv", 7);
        repository::transcripts::insert_meeting_summary(&state.db, sid, "d", "s", "m", "minute", &[1], &[]).unwrap();

        let ctx = user_ctx(state.clone(), 8, false);
        let req = MessageBody::MeetingBody(MeetingPayload::ReqSummariesList(
            MeetingSummariesListRequest {
                meeting_key: "m-sum-priv".into(),
                limit: None,
            },
        ));
        let err = meeting_summaries_list(&req, &ctx).expect_err("must be forbidden");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    // ----- action_items_list ---------------------------------------------

    // ----- action_item_status_update -------------------------------------

    // ----- transcript_export ---------------------------------------------

    #[test]
    fn validate_meeting_url_rejects_localhost_and_private_hosts() {
        assert!(validate_meeting_url("https://localhost:8443/meeting").is_err());
        assert!(validate_meeting_url("https://127.0.0.1/meeting").is_err());
        assert!(validate_meeting_url("https://[::1]/meeting").is_err());
        assert!(validate_meeting_url("https://192.168.1.100/meeting").is_err());
        assert!(validate_meeting_url("https://10.0.0.1/meeting").is_err());
        assert!(validate_meeting_url("https://172.16.0.1/meeting").is_err());
        assert!(validate_meeting_url("https://169.254.1.1/meeting").is_err());
    }
}
