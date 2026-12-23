// =============================================================================
// Plik: api/dashboard/ws_binary.rs
// Opis: Binary WebSocket handler dla protokołu CBOR (Envelope + MessageBody).
//       Zastapi REST w kolejnych fazach (#36). Na razie obsluguje handshake
//       schema version + kilka bootstrap wariantow (ModelListRequest,
//       MetaHeartbeat, MetaCancelStream).
//       Pelny dispatch tablicy variantow dokonczy sie po #27 (proc-macro + inventory).
// =============================================================================

use futures::{stream::SplitSink, FutureExt, SinkExt, StreamExt};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tentaflow_protocol::{
    envelope::{Envelope, EnvelopeFlags, Routing},
    message_body::{MessageBody, ProtocolError, ProtocolErrorCode},
    CameraAdminPayload, SessionAuth, StreamPayload, SCHEMA_VERSION,
};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use tracing::{debug, error, warn};

use crate::auth::sessions;
use crate::dispatch::{
    self, addon_perm_broadcast, audit_broadcast, meeting_live_broadcast, resume_token,
    subscription::{self, SubscriptionEvent},
    AppState, HandlerContext,
};
use crate::services::rbac::{OrgContext, PermissionMatrix, SessionOrgContext};
use tentaflow_protocol::MessageBody as Mb;

/// The largest binary frame (bytes); a larger one closes the connection with 1009 (message too
/// big). The largest request is a chat message with its files, 5 of 256 KiB, sent in one frame.
const MAX_FRAME_SIZE: usize = 2 * 1024 * 1024;

/// Pojemnosc kanalu control (odpowiedzi sync, eventy unsolicited, Pong, Close).
/// Maly ruch - `send().await` z backpressure jest tu dopuszczalny.
const CONTROL_QUEUE_CAPACITY: usize = 256;

/// Requests one connection may have in dispatch at once. Each frame gets its
/// own task so a slow handler does not hold back the rest; this bound keeps a
/// client that floods small frames from turning that into unbounded tasks. At
/// the bound the read loop waits, which is backpressure on that client only.
const MAX_INFLIGHT_DISPATCH: usize = 64;

/// Pojemnosc kolejki media (chunki wideo fMP4, ramki detekcji). Mala celowo:
/// przy pelnym oknie TCP klienta WAN najstarsze elementy wypadaja zamiast
/// blokowac reszte ruchu polaczenia.
const MEDIA_QUEUE_CAPACITY: usize = 64;

/// Limit czasu pojedynczego zapisu do sinka WS. Polmartwe polaczenie TCP
/// (pelne okno, brak ACK/RST) nie moze wisiec w `send()` w nieskonczonosc -
/// po przekroczeniu limitu writer zamyka polaczenie, odblokowujac nadawcow
/// czekajacych na kanale control.
const SINK_WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Interwal serwerowego WS Ping (pisany przez writer-task wprost do sinka,
/// z pominieciem kolejek). Klient (przegladarka) odpowiada Pongiem na
/// poziomie protokolu, co zasila read-idle-timeout - martwe polaczenie
/// (zamknieta karta, zerwana siec) wykrywamy w ~30 s zamiast czekac na
/// spozniony blad odczytu TLS (~90-150 s).
const KEEPALIVE_PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// Read-idle-timeout: jesli od peera nie przyszla ZADNA ramka (w tym Pong na
/// nasz keepalive) przez ten czas, polaczenie jest martwe - przerywamy petle
/// odczytu, co uruchamia istniejacy cleanup (subskrypcje, writer, sesje UI).
const READ_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Changes of rights come in bursts (a synchronization, an edited role); the
/// page is told of one burst once.
const RIGHTS_SETTLE: std::time::Duration = std::time::Duration::from_millis(100);

/// The sign-in of the connection is over; the reason says whether nobody was at
/// the computer. The page then goes to the login screen and does not come back
/// with its token (`protocol/binary-ws-client.js`).
const SESSION_OVER_CLOSE: u16 = 4011;

/// How soon rights that could not be read are read again.
const RIGHTS_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

/// Monotonic counter for unique per-connection identifiers. Used as key in the
/// UI SessionRegistry so panel lifecycle state is scoped per WS socket.
static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

/// Ramka wychodzaca zbudowana przez nadawce. Sequence NIE jest tu nadawany -
/// writer-task przydziela go tuz przed zapisem, dzieki czemu numeracja na
/// drucie jest monotoniczna niezaleznie od kolejnosci kolejkowania.
struct OutFrame {
    correlation_id: u64,
    message_kind: u16,
    flags: EnvelopeFlags,
    body_bytes: Vec<u8>,
}

/// Element kanalu control per polaczenie.
enum ControlFrame {
    /// Ramka Envelope do zakodowania i wyslania.
    Body(OutFrame),
    /// Gotowa ramka protokolu WS (Pong, Close) - pisana bez kopertowania.
    Raw(Message),
}

/// Element kolejki media: chunk streamu + informacja czy stream jest lossless
/// (fMP4 - utrata chunka psuje strumien MSE i wymaga resynca).
struct MediaFrame {
    frame: OutFrame,
    lossless: bool,
}

/// Wynik proby wstawienia ramki do kolejki media.
enum MediaPush {
    /// Ramka przyjeta. Lista = correlation_id streamow lossless, ktorych
    /// chunki wypadly z kolejki (do anulowania w SubscriptionRegistry).
    Accepted(Vec<u64>),
    /// Stream tej ramki jest zatruty (stracil wczesniej chunk) - ramka
    /// odrzucona; nadawca wysyla ramke terminalna kanalem control i konczy.
    /// Lista jak w `Accepted` (drop-oldest mogl zatruc takze inne streamy).
    Poisoned(Vec<u64>),
    /// Writer-task polaczenia juz nie zyje.
    Closed,
}

/// Stan kolejki media pod jednym mutexem: ramki + zbior zatrutych streamow.
struct MediaQueueInner {
    items: VecDeque<MediaFrame>,
    /// Correlation_id streamow lossless, ktore stracily chunk - ich kolejne
    /// ramki sa odrzucane az wlasciciel domknie stream (purge czysci wpis).
    poisoned: HashSet<u64>,
}

/// Kolejka media per polaczenie z polityka drop-oldest. Przy pelnej kolejce
/// najstarszy element wypada; jesli byl to chunk streamu lossless, stream
/// jest zatruwany (dalsze ramki odrzucane) i trafia na liste do anulowania -
/// klient dostaje ramke terminalna kanalem control i odbudowuje MSE.
struct MediaQueue {
    inner: std::sync::Mutex<MediaQueueInner>,
    notify: Notify,
    closed: AtomicBool,
}

impl MediaQueue {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(MediaQueueInner {
                items: VecDeque::with_capacity(MEDIA_QUEUE_CAPACITY),
                poisoned: HashSet::new(),
            }),
            notify: Notify::new(),
            closed: AtomicBool::new(false),
        }
    }

    /// Kolejkuje ramke media wedlug polityki drop-oldest + zatruwanie.
    fn push(&self, item: MediaFrame) -> MediaPush {
        if self.closed.load(Ordering::Acquire) {
            return MediaPush::Closed;
        }
        let own_cid = item.frame.correlation_id;
        let mut cancels: Vec<u64> = Vec::new();
        let own_poisoned;
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.poisoned.contains(&own_cid) {
                // Stream stracil wczesniej chunk - kazda kolejna ramka jest
                // bezuzyteczna dla MSE; nadawca ma domknac stream terminalem.
                return MediaPush::Poisoned(cancels);
            }
            while inner.items.len() >= MEDIA_QUEUE_CAPACITY {
                let Some(dropped) = inner.items.pop_front() else {
                    break;
                };
                if dropped.lossless {
                    // Strumien fMP4 stracil chunk - usuwamy zalegle ramki i
                    // zatruwamy correlation_id, zeby ramki wyslane PO dziurze
                    // nigdy nie dotarly do klienta.
                    let cid = dropped.frame.correlation_id;
                    inner.items.retain(|it| it.frame.correlation_id != cid);
                    inner.poisoned.insert(cid);
                    cancels.push(cid);
                }
            }
            own_poisoned = item.lossless && inner.poisoned.contains(&own_cid);
            if !own_poisoned {
                inner.items.push_back(item);
            }
        }
        self.notify.notify_one();
        if own_poisoned {
            MediaPush::Poisoned(cancels)
        } else {
            MediaPush::Accepted(cancels)
        }
    }

    fn pop(&self) -> Option<MediaFrame> {
        self.inner.lock().unwrap().items.pop_front()
    }

    /// Domyka stan streamu w kolejce: usuwa zalegle chunki (zeby ramka
    /// terminalna nie zostala wyprzedzona przez nieaktualne dane) i czysci
    /// zatrucie - correlation_id moze zostac ponownie uzyty po resubscribe.
    fn purge(&self, correlation_id: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .items
            .retain(|it| it.frame.correlation_id != correlation_id);
        inner.poisoned.remove(&correlation_id);
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// Klasyfikuje chunk streamu: `Some(lossless)` = kolejka media, `None` = kanal
/// control (male chunki, np. tokeny LLM, SubscribeResponse, ramki koncowe).
fn media_class(body: &MessageBody) -> Option<bool> {
    match body {
        MessageBody::StreamBody(StreamPayload::Frame(f)) => {
            // Chmury punktow (lidar/scene) sa latest-wins - drop jest bezpieczny.
            // fMP4 kamery wymaga resynca MSE po utracie chunka.
            let lossy = f.stream_id.starts_with("lidar:")
                || f.stream_id.starts_with("scene:")
                || f.stream_id.starts_with("scene-depth:");
            Some(!lossy)
        }
        MessageBody::CameraAdminBody(CameraAdminPayload::DetectionsFrame(_)) => Some(false),
        _ => None,
    }
}

/// Obsluguje pojedyncze polaczenie binary-WS. Petla odczytu dispatchuje frame'y;
/// caly zapis idzie przez dedykowany writer-task (jedyny wlasciciel sinka),
/// zasilany kanalem control i kolejka media - powolny odbiorca WAN nie blokuje
/// odpowiedzi sync ani innych streamow (brak head-of-line blocking na mutexie).
///
/// `user_id` + `role` z JWT claims (extract_ws_user_session w server.rs).
/// None = degraduje do Anonymous session - handler dispatch sprawdzi czy wariant
/// na to pozwala.
/// `resume_secret` = HMAC key dla SubscribeResumeOffer tokens emitowanych przy
/// IS_STREAM_END (zwykle reuse jwt_secret).
/// Login attempts one client address may make per rate-limit window. Several
/// people can share an address, so this sits above the per-username limit.
const MAX_LOGINS_PER_CLIENT: usize = 30;

pub async fn handle_ws_connection<S>(
    stream: S,
    user_id: Option<String>,
    role: Option<String>,
    login: Option<uuid::Uuid>,
    resume_secret: std::sync::Arc<Vec<u8>>,
    app_state: std::sync::Arc<AppState>,
    client_ip: String,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let connection_id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);

    let session = match user_id
        .as_deref()
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
    {
        Some(uuid) => SessionAuth::UserSession {
            user_id: *uuid.as_bytes(),
            role: role.clone(),
        },
        None => SessionAuth::Anonymous,
    };

    let ws = WebSocketStream::from_raw_socket(
        stream,
        tokio_tungstenite::tungstenite::protocol::Role::Server,
        None,
    )
    .await;
    let (sink, mut source) = ws.split();

    // Atomic sequence wspolny dla writer-taska (nadaje numery przy zapisie)
    // i taskow streamow (resume token czyta biezaca wartosc).
    // P1 FIX: u64 zeby uniknac overflow na long-lived connections.
    let next_server_sequence = Arc::new(AtomicU64::new(1));
    let mut last_client_sequence: u64 = 0;
    let mut handshake_done = false;
    // Tracking subskrypcji utworzonych przez to polaczenie - sprzatamy je przy
    // disconnect zeby uniknac memory leak w global SubscriptionRegistry.
    let mut owned_subscription_ids: Vec<u64> = Vec::new();
    // The organization of this connection, one for its requests, streams, UI
    // session and collab gate, so that a change of rights reaches all of them.
    let session_org = Arc::new(match &session {
        SessionAuth::UserSession { user_id, .. } => {
            let user_id = uuid::Uuid::from_bytes(*user_id).to_string();
            SessionOrgContext::of_user(app_state.db.clone(), user_id)
        }
        _ => SessionOrgContext::anonymous(),
    });

    // Writer-task: jedyny wlasciciel sinka. Kanal control ma bezwzgledny
    // priorytet nad kolejka media; shutdown przychodzi z petli odczytu.
    let (control_tx, control_rx) = mpsc::channel::<ControlFrame>(CONTROL_QUEUE_CAPACITY);
    let dispatch_slots = Arc::new(tokio::sync::Semaphore::new(MAX_INFLIGHT_DISPATCH));
    let media_queue = Arc::new(MediaQueue::new());
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    tokio::spawn(connection_writer(
        sink,
        control_rx,
        Arc::clone(&media_queue),
        Arc::clone(&next_server_sequence),
        shutdown_rx,
    ));

    debug!("binary-WS: nowe polaczenie");

    // The sign-in may end while its pages are open: the person signs out in
    // another tab, nobody is at the computer, the account loses it.
    let _signed_in = login.map(|login| sessions::connected(connection_id, login));
    if let Some(login) = login {
        let (db, tx_end) = (app_state.db.clone(), control_tx.clone());
        tokio::spawn(crate::audit::client::with_ip(client_ip.clone(), async move {
            let end = tokio::select! {
                () = tx_end.closed() => return,
                end = sessions::over(db, login) => end,
            };
            let reason = match end {
                sessions::End::Idle => "session_idle",
                sessions::End::Ended => "session_over",
            };
            let close = Message::Close(Some(close_frame(SESSION_OVER_CLOSE, reason)));
            let _ = tx_end.send(ControlFrame::Raw(close)).await;
        }));
    }

    // Unsolicited pumps are scoped to the connection's identity: the session
    // is fixed at upgrade time, so an anonymous (pre-login) socket never
    // receives any of them and the audit stream reaches admins only. A session
    // still locked behind the forced password rotation counts as pre-login.
    let is_authenticated = matches!(session, SessionAuth::UserSession { .. })
        && role.as_deref() != Some("password_change_required");
    let is_admin = is_authenticated && role.as_deref() == Some("admin");

    if is_admin {
        let tx_audit = control_tx.clone();
        let mut audit_rx = audit_broadcast::subscribe();
        tokio::spawn(async move {
            while let Ok(event) = audit_rx.recv().await {
                if send_body(
                    &tx_audit,
                    0, // unsolicited - correlation_id 0 (no matching request)
                    tentaflow_protocol::envelope::message_kind::META_HEARTBEAT,
                    &Mb::AuditEventBody(event),
                    EnvelopeFlags::empty(),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        });
    }

    // Spawnuj task pushujacy SystemEvent jako unsolicited frames - service status
    // + mesh peer status. GUI nasluchuje przez ApiBinary.onUnsolicited i pokazuje
    // toasty/odswieza karty bez pollowania.
    if is_authenticated {
        let tx_sys = control_tx.clone();
        let mut sys_rx = crate::dispatch::system_event_broadcast::subscribe();
        let sys_user_id = user_id.clone();
        let sys_state = app_state.clone();
        let sys_session = session.clone();
        let sys_listener = sys_user_id
            .as_deref()
            .map(crate::dispatch::system_event_broadcast::register_listener);
        tokio::spawn(async move {
            let _sys_listener = sys_listener;
            while let Ok(mut event) = sys_rx.recv().await {
                // UserNotification is private per user: the broadcast channel
                // reaches every open dashboard, so forward it only to
                // connections authenticated as the target user. All other
                // SystemEvent variants stay broadcast.
                if let tentaflow_protocol::SystemEventPayload::UserNotification {
                    user_id: target_user_id,
                    project_id,
                    kind,
                    link_json,
                    ..
                } = &mut event
                {
                    if sys_user_id.as_deref() != Some(target_user_id.as_str()) {
                        continue;
                    }
                    if !project_id.is_empty() {
                        let Ok(org) = crate::services::rbac::resolve_org_context(
                            &sys_state.db,
                            target_user_id,
                            None,
                        ) else {
                            continue;
                        };
                        let ctx = HandlerContext {
                            session: sys_session.clone(),
                            correlation_id: 0,
                            connection_id,
                            resume_secret: None,
                            state: sys_state.clone(),
                            org_context: Some(org),
                            origin: crate::dispatch::RequestOrigin::Local,
                        };
                        let Ok(Some(target)) = crate::project_studio::notifications::current_target(
                            &ctx, project_id, kind, link_json,
                        ) else {
                            continue;
                        };
                        *project_id = target.project_id;
                        *link_json = target.link_json;
                    }
                }
                if send_body(
                    &tx_sys,
                    0,
                    tentaflow_protocol::envelope::message_kind::META_HEARTBEAT,
                    &Mb::SystemEventBody(event),
                    EnvelopeFlags::empty(),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        });
    }

    if is_authenticated {
        tokio::spawn(push_rights(
            Arc::clone(&session_org),
            app_state.db.clone(),
            session.clone(),
            control_tx.clone(),
            PermissionMatrix::global().subscribe(),
            crate::project_studio::repository::project_access_changes(),
            crate::db::repository::s3::s3_access_changes(),
        ));
    }

    // Spawnuj task pushujacy AddonPermissionChangedEvent jako unsolicited frames.
    if is_authenticated {
        let tx_perm = control_tx.clone();
        let mut perm_rx = addon_perm_broadcast::subscribe();
        tokio::spawn(async move {
            while let Ok(event) = perm_rx.recv().await {
                if send_body(
                    &tx_perm,
                    0,
                    tentaflow_protocol::envelope::message_kind::META_HEARTBEAT,
                    &Mb::AddonPermissionChangedEventBody(event),
                    EnvelopeFlags::empty(),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        });
    }

    // Spawnuj task pushujacy MeetingLiveEvent jako unsolicited frames. Filtr
    // ownership: tylko wlasciciel sesji (meeting_sessions.owner_user_id == uid)
    // dostaje frame. Sesje bez owner_user_id (legacy) widoczne dla wszystkich
    // zalogowanych - zgodne z list_sessions(owner_user_id=Some(uid)) ktory tez
    // pokazuje OR IS NULL. Anonimowe polaczenia i connecty bez user_id nie
    // dostaja niczego.
    if let Some(uid) = user_id.clone() {
        let tx_meet = control_tx.clone();
        let db = app_state.db.clone();
        let mut meet_rx = meeting_live_broadcast::subscribe();
        tokio::spawn(async move {
            loop {
                let event = match meet_rx.recv().await {
                    Ok(e) => e,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                // Ownership lookup blocking (rusqlite) - zwijamy w spawn_blocking
                // zeby nie blokowac watkow tokio dla innych broadcastow.
                let key = event.meeting_key.clone();
                let db2 = db.clone();
                let ownership = tokio::task::spawn_blocking(move || {
                    crate::db::repository::transcripts::owner_of_meeting_key(&db2, &key)
                })
                .await;
                let should_deliver = match ownership {
                    Ok(Ok(Some(Some(owner)))) => owner == uid,
                    // Sesja bez ownera - legacy, doreczamy kazdemu zalogowanemu.
                    Ok(Ok(Some(None))) => true,
                    // Sesja nie istnieje lub blad DB - pomijamy frame (bezpieczny default).
                    _ => false,
                };
                if !should_deliver {
                    continue;
                }
                if send_body(
                    &tx_meet,
                    0,
                    tentaflow_protocol::envelope::message_kind::META_HEARTBEAT,
                    &Mb::MeetingLiveEventBody(event),
                    EnvelopeFlags::empty(),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        });
    }

    // UI session of an authenticated connection: every addon UI message for
    // this socket goes through its ordered outbox, drained here as unsolicited
    // `UiChannelEnvelope` frames (correlation 0 - the envelope carries its own).
    let ui_user = user_id.clone().filter(|_| is_authenticated);
    // An outbox that must end the socket (a reserve or ledger overflow)
    // closes and names its code; the drain then closes the WebSocket with it
    // and the browser reconnects and resyncs.
    if let Some(uid) = ui_user.as_deref() {
        let outbox = app_state
            .ui_sessions
            .register(connection_id, uid, is_admin, Arc::clone(&session_org));
        if let (Some(login), Some(connection)) = (login, app_state.ui_sessions.get(connection_id)) {
            let _ = connection.login.set(login);
        }
        let tx_ui = control_tx.clone();
        tokio::spawn(async move {
            while let Some(bytes) = outbox.next_encoded().await {
                if send_body(
                    &tx_ui,
                    0,
                    tentaflow_protocol::envelope::message_kind::META_HEARTBEAT,
                    &Mb::UiChannelEnvelope(bytes),
                    EnvelopeFlags::empty(),
                )
                .await
                .is_err()
                {
                    return;
                }
            }
            if let Some((code, reason)) = outbox.close_code() {
                let _ = tx_ui
                    .send(ControlFrame::Raw(Message::Close(Some(close_frame(code, reason)))))
                    .await;
            }
        });
    }

    // Collab rooms of the same connection: frames of the rooms it joined,
    // drained from its own bounded outbox as `CollabEnvelope`. Browser opens
    // go through the UI session's registry and the addon gate.
    if let Some(uid) = ui_user.as_deref() {
        let outbox = crate::collab::global().register_connection(connection_id, uid);
        if let Some(opens) = app_state.ui_sessions.opens(connection_id) {
            let gate_state = Arc::clone(&app_state);
            let gate_user = uid.to_owned();
            let gate_org = Arc::clone(&session_org);
            let gate: crate::collab::handles::OpenGate = Arc::new(move |addon_id, doc_id| {
                // The org of this session, as its UI calls carry it: none, or
                // one that cannot be resolved, refuses. The addon's pool
                // serves this org with workers of its own.
                let org = gate_org
                    .current()
                    .ok_or(tentaflow_sdk_spec::CollabCloseReason::Revoked)?;
                crate::addon::host_functions::collab::browser_open_gate(
                    &gate_state.db,
                    Some(&gate_state.router),
                    &gate_user,
                    &org.org_id,
                    addon_id,
                    doc_id,
                )
            });
            let org_of_session = Arc::clone(&session_org);
            let org: crate::collab::handles::SessionOrg =
                Arc::new(move || Some(org_of_session.current()?.org_id.clone()));
            crate::collab::global().attach_browser(connection_id, opens, gate, org);
        }
        let tx_collab = control_tx.clone();
        tokio::spawn(async move {
            while let Some(bytes) = outbox.next().await {
                if send_body(
                    &tx_collab,
                    0,
                    tentaflow_protocol::envelope::message_kind::META_HEARTBEAT,
                    &Mb::CollabEnvelope(bytes),
                    EnvelopeFlags::empty(),
                )
                .await
                .is_err()
                {
                    return;
                }
            }
            if let Some((code, reason)) = outbox.close_code() {
                let _ = tx_collab
                    .send(ControlFrame::Raw(Message::Close(Some(close_frame(code, reason)))))
                    .await;
            }
        });
    }

    let (knowledge_tx, mut knowledge_rx) = mpsc::channel::<Vec<u8>>(4);
    if ui_user.is_some() {
        let tx = control_tx.clone();
        tokio::spawn(async move {
            while let Some(bytes) = knowledge_rx.recv().await {
                if send_body(
                    &tx,
                    0,
                    tentaflow_protocol::envelope::message_kind::META_HEARTBEAT,
                    &Mb::KnowledgeEnvelope(bytes),
                    EnvelopeFlags::empty(),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        });
    }

    loop {
        // Read-idle-timeout: timeout restartuje sie przy kazdej ramce (takze
        // Pong na serwerowy keepalive) - brak jakiejkolwiek ramki przez
        // READ_IDLE_TIMEOUT oznacza martwe polaczenie.
        let msg = match tokio::time::timeout(READ_IDLE_TIMEOUT, source.next()).await {
            Ok(Some(m)) => m,
            Ok(None) => break,
            Err(_) => {
                warn!(
                    "binary-WS: brak ramek od klienta przez {}s - zamykam martwe polaczenie",
                    READ_IDLE_TIMEOUT.as_secs()
                );
                break;
            }
        };
        let msg = match msg {
            Ok(m) => m,
            Err(e) => {
                warn!("binary-WS: blad odczytu frame: {}", e);
                break;
            }
        };

        // Closed from this side: what still comes in is answered to nobody, and
        // may come with a sign-in that is over.
        if control_tx.is_closed() {
            break;
        }

        match msg {
            Message::Binary(bytes) => {
                if bytes.len() > MAX_FRAME_SIZE {
                    warn!(
                        "binary-WS: frame {} bajtow > limit {} - zamykam",
                        bytes.len(),
                        MAX_FRAME_SIZE
                    );
                    let _ = control_tx
                        .send(ControlFrame::Raw(Message::Close(Some(close_frame(
                            1009,
                            "message too big",
                        )))))
                        .await;
                    break;
                }

                let envelope = match tentaflow_protocol::cbor::decode::<Envelope>(&bytes) {
                    Ok(env) => env,
                    Err(e) => {
                        warn!("binary-WS: malformed envelope: {}", e);
                        let _ = control_tx
                            .send(ControlFrame::Raw(Message::Close(Some(close_frame(
                                1002,
                                "malformed envelope",
                            )))))
                            .await;
                        break;
                    }
                };

                // Plan §3.1: `Forward` = wykonaj na wskazanym wezle floty (admin
                // zarzadza kazdym wezlem z kazdego dashboardu). Cel rowny
                // lokalnemu node_id traktujemy jak Direct.
                let forward_target: Option<String> = match &envelope.routing {
                    Routing::Direct => None,
                    Routing::Forward { target_node_id } => {
                        let hex_id = hex::encode(target_node_id);
                        if hex_id.as_str() == &*app_state.local_node_id {
                            None
                        } else {
                            Some(hex_id)
                        }
                    }
                };

                // Klient JS po setJwt() / reconnect / nowej karcie startuje
                // licznik od 1 (`GLOBAL_NEXT_SEQUENCE` w binary-ws-client.js).
                // Jezeli ta sama TCP/WS connection przezyla taki reset (rzadki
                // race przy switchu auth), serwerowy `last_client_sequence` ma
                // jeszcze stara wartosc - `sequence == 1` traktujemy jako
                // legalny sygnal "fresh client" i zerujemy licznik. Replay
                // protection ma sens dla mesh peer-to-peer (publiczna siec);
                // dla dashboard WS pod TLS+JWT to tylko sanity check kolejnosci.
                if envelope.sequence == 1 && last_client_sequence > 0 {
                    tracing::info!(
                        prev = last_client_sequence,
                        "binary-WS: client sequence reset to 1 - przyjmuje jako fresh client"
                    );
                    last_client_sequence = 0;
                }
                // Dashboard WS runs over TLS+JWT, but the client can legitimately
                // deliver frames out of order (WebTransport datagrams, async send
                // races). Replay protection is a mesh-peer concern; here it is only
                // an ordering sanity check, so an out-of-order/duplicate frame is
                // LOGGED but still processed. Dropping it (the old behavior) silently
                // killed stream subscribes - e.g. a live-view tile stuck on
                // "connecting" because its SubscribeRequest frame was discarded.
                if envelope.sequence <= last_client_sequence {
                    tracing::debug!(
                        "binary-WS: sequence {} <= {} (out-of-order, przetwarzam mimo to)",
                        envelope.sequence,
                        last_client_sequence
                    );
                }
                last_client_sequence = last_client_sequence.max(envelope.sequence);

                let body = match tentaflow_protocol::cbor::decode::<MessageBody>(&envelope.body) {
                    Ok(b) => b,
                    Err(e) => {
                        warn!("binary-WS: malformed body: {}", e);
                        let _ = send_protocol_error(
                            &control_tx,
                            envelope.correlation_id,
                            ProtocolErrorCode::InvalidFrame,
                            "malformed body",
                        )
                        .await;
                        continue;
                    }
                };

                if !handshake_done {
                    match body {
                        MessageBody::MetaSchemaVersionCheck { client_version } => {
                            let accepted = client_version == SCHEMA_VERSION;
                            let response = MessageBody::MetaSchemaVersionAck {
                                server_version: SCHEMA_VERSION,
                                accepted,
                                asset_build_hash: super::static_files::asset_build_hash(),
                            };
                            let _ = send_body(
                                &control_tx,
                                envelope.correlation_id,
                                envelope.message_kind,
                                &response,
                                EnvelopeFlags::empty(),
                            )
                            .await;
                            if !accepted {
                                warn!(
                                    "binary-WS: schema mismatch client={} server={}",
                                    client_version, SCHEMA_VERSION
                                );
                                break;
                            }
                            handshake_done = true;
                            continue;
                        }
                        _ => {
                            let _ = send_protocol_error(
                                &control_tx,
                                envelope.correlation_id,
                                ProtocolErrorCode::AuthRequired,
                                "handshake required (MetaSchemaVersionCheck)",
                            )
                            .await;
                            break;
                        }
                    }
                }

                let org_context = current_org(&session_org).await;
                let mut ctx = HandlerContext {
                    session: session.clone(),
                    correlation_id: envelope.correlation_id,
                    connection_id,
                    resume_secret: Some(resume_secret.clone()),
                    state: app_state.clone(),
                    org_context: org_context.as_deref().cloned(),
                    // This socket IS the local dashboard: the JWT that opened it
                    // was minted by this node. A request that merely passes
                    // through here on its way to another node is forwarded from
                    // `forward_target` below and rebuilt there with its own
                    // origin, so it never borrows this one.
                    origin: dispatch::RequestOrigin::Local,
                };

                if let Err(error) = dispatch::admit(&body, &mut ctx) {
                    let _ = send_refusal(&control_tx, envelope.correlation_id, error).await;
                    continue;
                }

                let variant_name = dispatch::variant_name_of(&body);

                // The handler limits attempts per username; that alone lets one
                // client walk through many usernames. The address is known only
                // at this layer, so the per-client limit lives here.
                if variant_name == "AuthLoginRequest"
                    && !crate::auth::rate_limit::LOGIN_RATE_LIMITER
                        .check_and_record(&format!("ip:{client_ip}"), MAX_LOGINS_PER_CLIENT)
                {
                    crate::audit::client::with_ip(client_ip.clone(), async {
                        crate::audit::access::login_failed(
                            &app_state.db,
                            "",
                            None,
                            "too_many_from_address",
                        )
                    })
                    .await;
                    let _ = send_protocol_error(
                        &control_tx,
                        envelope.correlation_id,
                        ProtocolErrorCode::RateLimited,
                        "too many login attempts",
                    )
                    .await;
                    continue;
                }

                // Addon UI frames bypass the generic dispatcher: they take no
                // dispatch slot (a panel's work queues in its own lane) and get
                // no transport response - every answer goes through the UI
                // outbox, after the messages of the call it answers.
                if let MessageBody::UiChannelCbor(cbor) = &body {
                    let result = match ui_user.as_deref() {
                        Some(uid) => dispatch::ui_channel::handle_ui_frame(
                            &app_state,
                            dispatch::ui_lanes::global(),
                            &dispatch::ui_channel::UiCaller {
                                connection_id,
                                user_id: uid.to_owned(),
                                org_id: ctx.org_context.as_ref().map(|o| o.org_id.clone()),
                                is_admin: matches!(
                                    &ctx.session,
                                    SessionAuth::UserSession { role: Some(r), .. } if r == "admin"
                                ),
                            },
                            envelope.correlation_id,
                            cbor,
                        ),
                        None => Err(tentaflow_protocol::ProtocolError::new(
                            ProtocolErrorCode::AuthRequired,
                            "UI channel requires a user session",
                        )),
                    };
                    if let Err(error) = result {
                        crate::audit::client::with_ip(client_ip.clone(), async {
                            dispatch::record_refusal(&ctx, "UiChannel", &error)
                        })
                        .await;
                        let _ = send_refusal(&control_tx, envelope.correlation_id, error).await;
                    }
                    continue;
                }

                if let MessageBody::KnowledgeCbor(cbor) = &body {
                    let failure = if ui_user.is_none() {
                        Some((
                            ProtocolErrorCode::AuthRequired,
                            "knowledge requires a user session",
                        ))
                    } else if crate::addon::knowledge::view::subscribe(
                        connection_id,
                        cbor,
                        knowledge_tx.clone(),
                    )
                    .is_err()
                    {
                        Some((
                            ProtocolErrorCode::InvalidFrame,
                            "invalid knowledge subscription",
                        ))
                    } else {
                        None
                    };
                    if let Some((code, message)) = failure {
                        let _ = send_protocol_error(
                            &control_tx,
                            envelope.correlation_id,
                            code,
                            message,
                        )
                        .await;
                    }
                    continue;
                }

                // Collab room frames take the same path: no dispatch slot, no
                // transport response, applied and fanned out within the frame.
                if let MessageBody::CollabCbor(cbor) = &body {
                    let result = match ui_user.as_deref() {
                        Some(_) => dispatch::collab::handle_collab_frame(connection_id, cbor),
                        None => Err(tentaflow_protocol::ProtocolError::new(
                            ProtocolErrorCode::AuthRequired,
                            "collab channel requires a user session",
                        )),
                    };
                    if let Err(error) = result {
                        let _ = send_refusal(&control_tx, envelope.correlation_id, error).await;
                    }
                    continue;
                }

                // Forward do innego wezla: osobny task (czeka do 45 s na wezel
                // wykonawczy - petla odczytu nie moze na tym stac). Body
                // wedruje jako surowe bajty CBOR z koperty (assertion wiaze
                // dokladnie te bajty); odpowiedz wraca z tym samym
                // correlation_id, wiec klient nie rozroznia jej od lokalnej.
                if let Some(target) = forward_target {
                    let control_tx_fwd = control_tx.clone();
                    let ctx_fwd = ctx.clone();
                    let body_cbor = envelope.body.clone();
                    let correlation_id = envelope.correlation_id;
                    let message_kind = envelope.message_kind;
                    tokio::spawn(async move {
                        match dispatch::app_route::forward_to_node(&ctx_fwd, &target, body_cbor)
                            .await
                        {
                            Ok(response) => {
                                let _ = send_body(
                                    &control_tx_fwd,
                                    correlation_id,
                                    message_kind,
                                    &response,
                                    EnvelopeFlags::empty(),
                                )
                                .await;
                            }
                            Err(err) => {
                                let _ = send_refusal(&control_tx_fwd, correlation_id, err).await;
                            }
                        }
                    });
                    continue;
                }

                // P1 FIX: streaming = osobny tokio task, NIE blokuje main read loop.
                // Wiele streamow moze biec rownolegle; chunki media ida osobna
                // kolejka (drop-oldest), wiec powolny klient nie zatrzymuje
                // odpowiedzi sync ani innych streamow.
                if let Some(stream_meta) = subscription::find_stream_handler(variant_name) {
                    if !stream_meta.required_auth.session_satisfies(&ctx.session) {
                        let error = ProtocolError::new(
                            ProtocolErrorCode::PolicyDenied,
                            "stream handler requires elevated session",
                        );
                        crate::audit::client::with_ip(client_ip.clone(), async {
                            dispatch::record_refusal(&ctx, variant_name, &error)
                        })
                        .await;
                        let _ = send_refusal(&control_tx, envelope.correlation_id, error).await;
                        continue;
                    }
                    let registry = subscription::global();
                    let (sub, rx) = registry.create_with_capacity(
                        subscription::SubscriptionKey::new(connection_id, envelope.correlation_id),
                        None,
                        subscription::channel_capacity_for(variant_name),
                    );
                    owned_subscription_ids.push(envelope.correlation_id);
                    (stream_meta.handler_fn)(body.clone(), ctx.clone(), sub);

                    // Spawn task drenujacy rx - chunki media do kolejki media,
                    // reszta (male chunki, ramki koncowe) kanalem control.
                    let control_tx_stream = control_tx.clone();
                    let media_stream = Arc::clone(&media_queue);
                    let seq_clone = Arc::clone(&next_server_sequence);
                    let resume_secret_clone = Arc::clone(&resume_secret);
                    let originating_user_id = match &ctx.session {
                        SessionAuth::UserSession { user_id, .. } => *user_id,
                        _ => [0u8; 16],
                    };
                    let correlation_id = envelope.correlation_id;
                    let message_kind = envelope.message_kind;
                    let mut rights = org_context
                        .map(|context| StreamRights::new(Arc::clone(&session_org), context));

                    tokio::spawn(async move {
                        let mut rx = rx;
                        while let Some(event) = rx.recv().await {
                            if let Some(rights) = rights.as_mut() {
                                if !rights.held().await {
                                    subscription::global().cancel(
                                        subscription::SubscriptionKey::new(
                                            connection_id,
                                            correlation_id,
                                        ),
                                    );
                                    media_stream.purge(correlation_id);
                                    let _ = send_body(
                                        &control_tx_stream,
                                        correlation_id,
                                        message_kind,
                                        &MessageBody::Error(ProtocolError {
                                            code: ProtocolErrorCode::StreamCancelled,
                                            message: "access changed since the stream was opened"
                                                .to_string(),
                                            trace_id: None,
                                            reason: None,
                                        }),
                                        EnvelopeFlags::IS_ERROR | EnvelopeFlags::IS_STREAM_END,
                                    )
                                    .await;
                                    break;
                                }
                            }
                            match event {
                                SubscriptionEvent::Chunk(chunk_body) => {
                                    match media_class(&chunk_body) {
                                        Some(lossless) => {
                                            let body_bytes =
                                                match tentaflow_protocol::cbor::encode(&chunk_body)
                                                {
                                                    Ok(b) => b,
                                                    Err(e) => {
                                                        warn!(
                                                            "binary-WS: encode body failed: {}",
                                                            e
                                                        );
                                                        continue;
                                                    }
                                                };
                                            let frame = OutFrame {
                                                correlation_id,
                                                message_kind,
                                                flags: EnvelopeFlags::IS_STREAM_CHUNK,
                                                body_bytes,
                                            };
                                            let (cancels, own_poisoned) = match media_stream
                                                .push(MediaFrame { frame, lossless })
                                            {
                                                MediaPush::Accepted(c) => (c, false),
                                                MediaPush::Poisoned(c) => (c, true),
                                                MediaPush::Closed => break,
                                            };
                                            // Streamy lossless, ktore stracily chunki w kolejce -
                                            // zatrzymujemy producentow (best-effort). Ramke
                                            // terminalna kazdego z nich dostarcza NIEZAWODNIE task
                                            // wlasciciela: przy nastepnym push dostanie Poisoned
                                            // (galaz nizej) albo skonsumuje event Error z cancel.
                                            for cid in cancels {
                                                if cid != correlation_id {
                                                    subscription::global().cancel(
                                                        subscription::SubscriptionKey::new(
                                                            connection_id,
                                                            cid,
                                                        ),
                                                    );
                                                }
                                            }
                                            if own_poisoned {
                                                // Wlasny stream stracil chunk - ramka terminalna
                                                // idzie kanalem control (bounded + send().await),
                                                // nie kolejka media, wiec dociera nawet przy
                                                // przeciazeniu; klient robi resubscribe i odbudowuje
                                                // MSE od nowego init segmentu.
                                                media_stream.purge(correlation_id);
                                                let _ = send_body(
                                                    &control_tx_stream,
                                                    correlation_id,
                                                    message_kind,
                                                    &MessageBody::Error(ProtocolError {
                                                        code: ProtocolErrorCode::StreamCancelled,
                                                        message: "subscriber_lagged: media queue \
                                                              overflow - stream requires resync"
                                                            .to_string(),
                                                        trace_id: None,
                                                        reason: None,
                                                    }),
                                                    EnvelopeFlags::IS_ERROR
                                                        | EnvelopeFlags::IS_STREAM_END,
                                                )
                                                .await;
                                                break;
                                            }
                                        }
                                        None => {
                                            if send_body(
                                                &control_tx_stream,
                                                correlation_id,
                                                message_kind,
                                                &chunk_body,
                                                EnvelopeFlags::IS_STREAM_CHUNK,
                                            )
                                            .await
                                            .is_err()
                                            {
                                                break;
                                            }
                                        }
                                    }
                                }
                                SubscriptionEvent::End(final_body) => {
                                    media_stream.purge(correlation_id);
                                    let token = resume_token::issue(
                                        correlation_id as u128,
                                        seq_clone.load(Ordering::SeqCst),
                                        originating_user_id,
                                        &resume_secret_clone,
                                    );
                                    let _ = send_body(
                                        &control_tx_stream,
                                        correlation_id,
                                        message_kind,
                                        &MessageBody::SubscribeResumeOffer {
                                            resume_token: token,
                                        },
                                        EnvelopeFlags::empty(),
                                    )
                                    .await;
                                    let body =
                                        final_body.unwrap_or_else(|| MessageBody::MetaCancelStream);
                                    let _ = send_body(
                                        &control_tx_stream,
                                        correlation_id,
                                        message_kind,
                                        &body,
                                        EnvelopeFlags::IS_STREAM_END,
                                    )
                                    .await;
                                    break;
                                }
                                SubscriptionEvent::Error(err) => {
                                    media_stream.purge(correlation_id);
                                    let _ = send_body(
                                        &control_tx_stream,
                                        correlation_id,
                                        message_kind,
                                        &MessageBody::Error(err),
                                        EnvelopeFlags::IS_ERROR | EnvelopeFlags::IS_STREAM_END,
                                    )
                                    .await;
                                    break;
                                }
                            }
                        }
                        // Cleanup po naturalnym koncu (task wie kiedy stream sie konczy).
                        subscription::global().cancel(subscription::SubscriptionKey::new(
                            connection_id,
                            correlation_id,
                        ));
                    });
                    continue;
                }

                // Zunifikowany async dispatch - sync handlery wrapowane przez makro.
                //
                // Its own task, because this loop is the ONLY reader of this
                // connection: a handler that legitimately waits a long time -
                // a sign-in start waits its own `URL_TIMEOUT` for the vendor
                // CLI to print an address - would otherwise hold back every
                // other frame the client has in flight, including ones the
                // person is already waiting on. Handlers are entered
                // concurrently already, from the HTTP server, from mesh peers
                // and from other sockets; this stops making one connection the
                // exception. The answer leaves with the same `correlation_id`,
                // so the client cannot tell it apart from an inline reply.
                let control_tx_dispatch = control_tx.clone();
                let correlation_id = envelope.correlation_id;
                let message_kind = envelope.message_kind;
                let client_ip = client_ip.clone();
                let Ok(slot) = dispatch_slots.clone().acquire_owned().await else {
                    break;
                };
                tokio::spawn(async move {
                    let _slot = slot;
                    let (resp_body, is_error) = crate::audit::client::with_ip(
                        client_ip,
                        dispatch::dispatch(&body, &ctx),
                    )
                    .await;
                    let flags = if is_error {
                        EnvelopeFlags::IS_ERROR
                    } else {
                        EnvelopeFlags::empty()
                    };
                    let _ = send_body(
                        &control_tx_dispatch,
                        correlation_id,
                        message_kind,
                        &resp_body,
                        flags,
                    )
                    .await;
                });
            }
            Message::Text(t) => {
                warn!(
                    "binary-WS: otrzymano text frame ({} bajtow) - zamykam",
                    t.len()
                );
                let _ = control_tx
                    .send(ControlFrame::Raw(Message::Close(Some(close_frame(
                        1003,
                        "text frames not supported",
                    )))))
                    .await;
                break;
            }
            Message::Ping(data) => {
                let _ = control_tx
                    .send(ControlFrame::Raw(Message::Pong(data)))
                    .await;
            }
            Message::Pong(_) => {}
            Message::Close(_) => break,
            Message::Frame(_) => {}
        }
    }

    // Cleanup wszystkich subskrypcji utworzonych przez to polaczenie zeby
    // unikngac memory leak w global SubscriptionRegistry.
    if !owned_subscription_ids.is_empty() {
        let registry = subscription::global();
        let cleanup_count = owned_subscription_ids
            .iter()
            .filter(|&&id| registry.cancel(subscription::SubscriptionKey::new(connection_id, id)))
            .count();
        debug!(
            cleanup_count,
            owned = owned_subscription_ids.len(),
            "binary-WS: cleanup subskrypcji przy disconnect"
        );
    }

    // Zatrzymaj writer-task: kolejka media przestaje przyjmowac ramki, a sygnal
    // shutdown kaze writerowi dopisac zalegle ramki control (np. Close) i
    // zamknac sink.
    media_queue.close();
    let _ = shutdown_tx.send(());

    // Queued UI work of this socket is dropped unanswered and its running
    // calls told to stop before the session (and its outbox) goes away.
    dispatch::ui_lanes::global().drop_connection(connection_id);
    crate::addon::knowledge::view::disconnected(connection_id);
    drop(knowledge_tx);
    app_state.ui_sessions.remove(connection_id);
    crate::collab::global().drop_connection(connection_id);
    // Chunks of its unfinished uploads can no longer arrive.
    crate::addon::files::store::release_connection(connection_id);
    dispatch::documents::release_connection(connection_id);

    debug!("binary-WS: polaczenie zamkniete");
}

/// Writer-task per polaczenie - jedyny wlasciciel SplitSink. Pisze ramki z
/// kanalu control (priorytet bezwzgledny) i kolejki media; sequence nadaje
/// przy zapisie, dzieki czemu numeracja na drucie jest monotoniczna.
async fn connection_writer<S>(
    mut sink: SplitSink<WebSocketStream<S>, Message>,
    mut control_rx: mpsc::Receiver<ControlFrame>,
    media: Arc<MediaQueue>,
    seq: Arc<AtomicU64>,
    mut shutdown_rx: oneshot::Receiver<()>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    // Serwerowy keepalive: WS Ping pisany wprost do sinka co interwal,
    // bezwarunkowo - klient czysto odbierajacy generuje ruch przychodzacy
    // (resetujacy read-idle-timeout serwera) wylacznie Pongiem na nasz Ping.
    let mut ping_tick = tokio::time::interval(KEEPALIVE_PING_INTERVAL);
    ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    'outer: loop {
        // Najpierw oprozniamy control bez czekania - odpowiedzi sync i Pong
        // zawsze wyprzedzaja chunki media, a pilne ramki (Close, terminal
        // error) nie moga czekac na zapis Pinga.
        loop {
            match control_rx.try_recv() {
                Ok(frame) => {
                    if write_control_frame(&mut sink, frame, &seq).await.is_err() {
                        break 'outer;
                    }
                }
                Err(mpsc::error::TryRecvError::Empty)
                | Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
        // Tick sprawdzany bez czekania w kazdej iteracji (juz PO drenazu
        // control), zeby Ping wychodzil takze pod ciaglym ruchem media
        // (petla nie dociera wtedy do selecta na dole).
        if ping_tick.tick().now_or_never().is_some()
            && send_with_timeout(
                &mut sink,
                Message::Ping(tokio_tungstenite::tungstenite::Bytes::new()),
            )
            .await
            .is_err()
        {
            break;
        }
        if let Some(item) = media.pop() {
            if let Some(bytes) = encode_envelope(item.frame, next_seq(&seq)) {
                if send_with_timeout(&mut sink, Message::Binary(bytes.into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            continue;
        }
        tokio::select! {
            biased;
            _ = &mut shutdown_rx => {
                // Petla odczytu skonczyla prace - dopisz zalegle ramki control
                // (np. Close z powodem) i zamknij polaczenie.
                while let Ok(frame) = control_rx.try_recv() {
                    if write_control_frame(&mut sink, frame, &seq).await.is_err() {
                        break;
                    }
                }
                break;
            }
            maybe = control_rx.recv() => match maybe {
                Some(frame) => {
                    if write_control_frame(&mut sink, frame, &seq).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            _ = media.notify.notified() => {}
            _ = ping_tick.tick() => {
                if send_with_timeout(
                    &mut sink,
                    Message::Ping(tokio_tungstenite::tungstenite::Bytes::new()),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        }
    }
    media.close();
    // Zamkniecie tez z limitem czasu - polmartwe TCP nie moze unieruchomic
    // writer-taska w nieskonczonosc.
    let _ = tokio::time::timeout(SINK_WRITE_TIMEOUT, sink.close()).await;
}

/// Zapis pojedynczej ramki WS z limitem czasu. Err zarowno przy bledzie
/// zapisu, jak i przekroczeniu SINK_WRITE_TIMEOUT (polmartwe TCP) - caller
/// zamyka polaczenie.
async fn send_with_timeout<S>(
    sink: &mut SplitSink<WebSocketStream<S>, Message>,
    msg: Message,
) -> Result<(), ()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    match tokio::time::timeout(SINK_WRITE_TIMEOUT, sink.send(msg)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) | Err(_) => Err(()),
    }
}

/// Pisze jedna ramke control do sinka. Err = zapis padl (blad lub timeout)
/// albo wyslano ramke Close - w obu przypadkach writer konczy prace.
async fn write_control_frame<S>(
    sink: &mut SplitSink<WebSocketStream<S>, Message>,
    frame: ControlFrame,
    seq: &AtomicU64,
) -> Result<(), ()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    match frame {
        ControlFrame::Body(out) => {
            let Some(bytes) = encode_envelope(out, next_seq(seq)) else {
                return Ok(());
            };
            send_with_timeout(sink, Message::Binary(bytes.into())).await
        }
        ControlFrame::Raw(msg) => {
            let is_close = matches!(msg, Message::Close(_));
            let sent = send_with_timeout(sink, msg).await;
            if is_close || sent.is_err() {
                Err(())
            } else {
                Ok(())
            }
        }
    }
}

/// The organization of the connection as it is now. The database is read off the
/// async threads, and only when something has changed.
async fn current_org(session_org: &Arc<SessionOrgContext>) -> Option<Arc<OrgContext>> {
    if let Some(context) = session_org.cached() {
        return context;
    }
    let session_org = Arc::clone(session_org);
    match tokio::task::spawn_blocking(move || session_org.current()).await {
        Ok(context) => context,
        Err(e) => {
            error!("binary-WS: org context task failed: {e}");
            None
        }
    }
}

/// Tells the page when its user's organization or rights change. A request is
/// checked against the rights of its moment anyway, but what the page already
/// shows was read under the earlier ones. The page gets the answer it would get
/// to `AuthMeRequest`, and only when that is another one than before. Who may open
/// which project or S3 file is not in that answer, so after a change of it the page
/// is told the same once more, and reads again what it shows of them.
async fn push_rights(
    session_org: Arc<SessionOrgContext>,
    db: crate::db::DbPool,
    session: SessionAuth,
    control_tx: mpsc::Sender<ControlFrame>,
    mut changes: tokio::sync::watch::Receiver<()>,
    mut projects: tokio::sync::watch::Receiver<()>,
    mut files: tokio::sync::watch::Receiver<()>,
) {
    let SessionAuth::UserSession { user_id, .. } = session else {
        return;
    };
    let mut told = None;
    loop {
        tokio::select! {
            biased;
            () = control_tx.closed() => return,
            changed = changes.changed() => if changed.is_err() {
                return;
            },
            Ok(()) = projects.changed() => told = None,
            Ok(()) = files.changed() => told = None,
        }
        tokio::time::sleep(RIGHTS_SETTLE).await;
        changes.mark_unchanged();
        let (session_org, db) = (Arc::clone(&session_org), db.clone());
        let read = tokio::task::spawn_blocking(move || {
            session_org.current();
            // Nothing is held when the database did not answer or something has
            // changed again, which must not be told as "no organization".
            let org = session_org.cached()?;
            let id = uuid::Uuid::from_bytes(user_id).to_string();
            let account = crate::db::repository::get_user_account_by_id(&db, &id).ok()?;
            dispatch::handlers::describe_session(&db, user_id, account.as_ref(), org.as_deref())
                .ok()
        });
        let Some(me) = read.await.ok().flatten() else {
            tokio::time::sleep(RIGHTS_RETRY).await;
            changes.mark_changed();
            continue;
        };
        if told.as_ref() == Some(&me) {
            continue;
        }
        let body = Mb::AuthMeResponseBody(me.clone());
        let kind = tentaflow_protocol::envelope::message_kind::META_HEARTBEAT;
        if send_body(&control_tx, 0, kind, &body, EnvelopeFlags::empty())
            .await
            .is_err()
        {
            return;
        }
        told = Some(me);
    }
}

/// The rights a stream was opened with. Its handler checked them once, and the
/// stream goes on for as long as the page is open.
struct StreamRights {
    session_org: Arc<SessionOrgContext>,
    opened: Arc<OrgContext>,
    /// The last context found to cover `opened`.
    covered_by: Arc<OrgContext>,
}

impl StreamRights {
    fn new(session_org: Arc<SessionOrgContext>, opened: Arc<OrgContext>) -> Self {
        Self {
            session_org,
            covered_by: Arc::clone(&opened),
            opened,
        }
    }

    /// Whether the user still has in the same organization everything they had
    /// when the stream was opened.
    async fn held(&mut self) -> bool {
        let Some(now) = current_org(&self.session_org).await else {
            return false;
        };
        if Arc::ptr_eq(&now, &self.covered_by) {
            return true;
        }
        let held =
            now.org_id == self.opened.org_id && self.opened.permissions.is_subset(&now.permissions);
        self.covered_by = now;
        held
    }
}

/// Koduje MessageBody i kolejkuje ramke w kanale control polaczenia.
/// Sequence nadaje writer-task przy zapisie. Err = writer juz nie zyje.
async fn send_body(
    control_tx: &mpsc::Sender<ControlFrame>,
    correlation_id: u64,
    message_kind: u16,
    body: &MessageBody,
    flags: EnvelopeFlags,
) -> Result<(), ()> {
    let body_bytes = match tentaflow_protocol::cbor::encode(body) {
        Ok(b) => b,
        Err(e) => {
            warn!("binary-WS: encode body failed: {}", e);
            return Ok(());
        }
    };
    control_tx
        .send(ControlFrame::Body(OutFrame {
            correlation_id,
            message_kind,
            flags,
            body_bytes,
        }))
        .await
        .map_err(|_| ())
}

/// Koduje Envelope z nadanym sequence. Zwraca None tylko gdy CBOR padlo
/// (loguje sam, caller pomija ten frame).
fn encode_envelope(frame: OutFrame, sequence: u64) -> Option<Vec<u8>> {
    let mut env = Envelope::new_direct(
        frame.correlation_id,
        sequence,
        frame.message_kind,
        frame.body_bytes,
    );
    env.flags = frame.flags;
    match tentaflow_protocol::cbor::encode(&env) {
        Ok(b) => Some(b),
        Err(e) => {
            warn!("binary-WS: encode envelope failed: {}", e);
            None
        }
    }
}

async fn send_protocol_error(
    control_tx: &mpsc::Sender<ControlFrame>,
    correlation_id: u64,
    code: ProtocolErrorCode,
    message: &str,
) -> Result<(), ()> {
    send_refusal(control_tx, correlation_id, ProtocolError::new(code, message)).await
}

/// An error as the handler gave it, with its `reason`: a page words that one,
/// while `message` is for the logs.
async fn send_refusal(
    control_tx: &mpsc::Sender<ControlFrame>,
    correlation_id: u64,
    error: ProtocolError,
) -> Result<(), ()> {
    send_body(
        control_tx,
        correlation_id,
        tentaflow_protocol::envelope::message_kind::META_PROTOCOL_ERROR,
        &MessageBody::Error(error),
        EnvelopeFlags::IS_ERROR,
    )
    .await
}

/// Helper: pobierz nastepny server sequence (atomic).
fn next_seq(counter: &AtomicU64) -> u64 {
    counter.fetch_add(1, Ordering::SeqCst)
}

fn close_frame(
    code: u16,
    reason: &'static str,
) -> tokio_tungstenite::tungstenite::protocol::CloseFrame {
    tokio_tungstenite::tungstenite::protocol::CloseFrame {
        code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::from(code),
        reason: reason.into(),
    }
}

// Dispatch jest pokryty w `crate::dispatch::tests`.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::org::{repo as org_repo, DEFAULT_ORG_ID as ORG};
    use tentaflow_protocol::{map::MapPayload, StreamSubscribeRequest};

    type Client = WebSocketStream<tokio::io::DuplexStream>;

    async fn send(client: &mut Client, correlation_id: u64, body: &MessageBody) {
        let body = tentaflow_protocol::cbor::encode(body).expect("body");
        let envelope = Envelope::new_direct(correlation_id, correlation_id, 0, body);
        let bytes = tentaflow_protocol::cbor::encode(&envelope).expect("envelope");
        client
            .send(Message::Binary(bytes.into()))
            .await
            .expect("send");
    }

    /// The next message about `correlation_id`; the others are for the widgets.
    async fn receive(client: &mut Client, correlation_id: u64) -> MessageBody {
        let next = async {
            loop {
                let message = client.next().await.expect("open").expect("frame");
                let Message::Binary(bytes) = message else {
                    continue;
                };
                let envelope: Envelope =
                    tentaflow_protocol::cbor::decode(&bytes).expect("envelope");
                if envelope.correlation_id == correlation_id {
                    return tentaflow_protocol::cbor::decode(&envelope.body).expect("body");
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(20), next)
            .await
            .expect("no answer")
    }

    /// Waits until the page is told, without asking, that it is in `org` with
    /// `rights` there.
    async fn told(client: &mut Client, org: Option<&str>, rights: &[&str]) {
        loop {
            if let MessageBody::AuthMeResponseBody(me) = receive(client, 0).await {
                if me.org_id.as_deref() == org && me.org_permissions == rights {
                    return;
                }
            }
        }
    }

    /// What a request that needs `map.read` in the caller's organization gets.
    async fn ask(client: &mut Client, correlation_id: u64) -> Option<ProtocolErrorCode> {
        let request = MessageBody::MapBody(MapPayload::SiteListRequest {});
        send(client, correlation_id, &request).await;
        match receive(client, correlation_id).await {
            MessageBody::Error(error) => Some(error.code),
            MessageBody::MapBody(MapPayload::SiteListResponse { .. }) => None,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Regression: a refusal of a request sent on to another node reached the
    /// page without its reason, so the page could only say "try again".
    #[tokio::test]
    async fn a_refusal_reaches_the_page_with_its_reason() {
        let (tx, mut rx) = mpsc::channel(1);
        let refused = ProtocolError::bad_request("bind 0.0.0.0:9000: in use")
            .because("port_taken", [("port", "9000")]);
        send_refusal(&tx, 7, refused.clone()).await.expect("sent");
        let Some(ControlFrame::Body(frame)) = rx.recv().await else {
            panic!("no frame")
        };
        let body: MessageBody = tentaflow_protocol::cbor::decode(&frame.body_bytes).expect("body");
        assert_eq!(frame.correlation_id, 7);
        assert!(matches!(body, MessageBody::Error(e) if e == refused));
    }

    /// Regression (W11): a connection took its organization and permissions once,
    /// so a person kept for as long as the page stayed open what an administrator
    /// had taken away, and one given a membership had to reload to use it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_open_connection_follows_memberships_and_roles() {
        const ROBOT: &str = "w11-ws-robot";
        let mut state = AppState::for_test();
        // The registry of robots is shared by the process and keyed by node.
        Arc::get_mut(&mut state).expect("unshared").local_node_id = Arc::from("w11-ws-node");
        let db = state.db.clone();
        let user = crate::db::repository::create_user_account(&db, "w11-ws", "hash", "w", "")
            .expect("account");
        let set_role = |permissions: &str| {
            db.write()
                .expect("db")
                .execute(
                    "INSERT INTO roles (role_id, name, permissions_json, created_at) \
                     VALUES ('w11-ws', 'w11-ws', ?1, '') \
                     ON CONFLICT(role_id) DO UPDATE SET permissions_json = ?1",
                    [permissions],
                )
                .expect("role");
            PermissionMatrix::global().invalidate_all();
        };
        let join = |org: &str| {
            org_repo::add_membership(&db, org, &user, "w11-ws", "system").expect("join");
        };
        let full = r#"["map.read","robot.telemetry"]"#;
        set_role(full);
        let robot = crate::mesh::robot_dispatch::AdvertisedRobot {
            robot_id: ROBOT.to_string(),
            package_id: "go2".to_string(),
            kind: None,
            node_id: "w11-ws-node".to_string(),
            org_id: ORG.to_string(),
            camera_id: None,
            status: "online".to_string(),
            battery_percent: None,
            rtt_ms: None,
            capabilities: Vec::new(),
            actions_meta: Vec::new(),
            telemetry: None,
            lidar: None,
            gestures_enabled: false,
        };
        crate::mesh::robot_dispatch::global().replace_node("w11-ws-node", vec![robot]);
        let publish = |seq: u32| {
            use tentaflow_sdk_spec::{LidarFrameHeader, LIDAR_FRAME_VERSION, LIDAR_LAYOUT_XYZ};
            let header = LidarFrameHeader {
                version: LIDAR_FRAME_VERSION,
                layout: LIDAR_LAYOUT_XYZ,
                flags: 0,
                point_count: 1,
                frame_seq: seq,
                timestamp_us: 1,
                host_send_us: 0,
                resolution: 0.05,
                origin: [0.0, 0.0, 0.0],
            };
            let mut frame = header.encode_header().to_vec();
            frame.extend_from_slice(&[0; 12]);
            crate::services::lidar_hub::LidarStreamHub::global().publish(ROBOT, seq, frame.into());
        };

        let (server, client) = tokio::io::duplex(1 << 20);
        tokio::spawn(handle_ws_connection(
            server,
            Some(user.clone()),
            Some("user".to_string()),
            None,
            Arc::new(vec![7; 32]),
            state.clone(),
            "127.0.0.1".to_string(),
        ));
        let role = tokio_tungstenite::tungstenite::protocol::Role::Client;
        let mut client = WebSocketStream::from_raw_socket(client, role, None).await;
        let hello = MessageBody::MetaSchemaVersionCheck {
            client_version: SCHEMA_VERSION,
        };
        send(&mut client, 1, &hello).await;
        receive(&mut client, 1).await;
        let connection = |org: &str| {
            let connections = (1..NEXT_CONNECTION_ID.load(Ordering::Relaxed))
                .filter_map(|id| state.ui_sessions.get(id));
            connections.filter(|c| c.belongs_to(&user, org)).count() == 1
        };

        // No membership yet, then one.
        let denied = Some(ProtocolErrorCode::PolicyDenied);
        let no_org = Some(ProtocolErrorCode::AuthRequired);
        assert_eq!(ask(&mut client, 2).await, no_org);
        assert!(!connection(ORG));
        join(ORG);
        assert_eq!(ask(&mut client, 3).await, None);
        assert!(connection(ORG));

        // A role loses a permission and gets it back.
        set_role("[]");
        assert_eq!(ask(&mut client, 4).await, denied);
        set_role(full);
        assert_eq!(ask(&mut client, 5).await, None);

        // A subscription ends with the right it was opened with.
        publish(1);
        let subscribe = StreamPayload::SubscribeRequest(StreamSubscribeRequest {
            stream_id: format!("lidar:{ROBOT}"),
            preview: false,
        });
        send(&mut client, 6, &MessageBody::StreamBody(subscribe)).await;
        for _ in 0..2 {
            let opened = receive(&mut client, 6).await;
            assert!(matches!(opened, MessageBody::StreamBody(_)), "{opened:?}");
        }
        publish(2);
        let frame = receive(&mut client, 6).await;
        assert!(matches!(frame, MessageBody::StreamBody(_)), "{frame:?}");
        let other = org_repo::create_organization(&db, "W", "w11-ws", None, None, None, None)
            .expect("organization")
            .org_id;
        join(&other);
        org_repo::remove_membership(&db, ORG, &user, None).expect("remove");
        publish(3);
        let ended = loop {
            match receive(&mut client, 6).await {
                MessageBody::Error(error) => break error.code,
                MessageBody::StreamBody(StreamPayload::Frame(frame)) => {
                    let header = tentaflow_sdk_spec::LidarFrameHeader::decode_header(&frame.data);
                    let sent_before = header.is_some_and(|header| header.frame_seq < 3);
                    assert!(sent_before, "still streaming");
                }
                other => panic!("unexpected {other:?}"),
            }
        };
        assert_eq!(ended, ProtocolErrorCode::StreamCancelled);

        // The session goes on in the organization that is left, and stays in it
        // when an older one takes the person back.
        assert!(!connection(ORG) && connection(&other));
        join(ORG);
        assert_eq!(ask(&mut client, 7).await, None);
        assert!(!connection(ORG) && connection(&other));
        org_repo::remove_membership(&db, &other, &user, None).expect("remove");
        org_repo::remove_membership(&db, ORG, &user, None).expect("remove");
        assert_eq!(ask(&mut client, 8).await, no_org);
        assert!(!connection(ORG));
        crate::services::lidar_hub::LidarStreamHub::global().remove(ROBOT);

        // Regression (C.2): a record stayed on the page long after the right to
        // read it was withdrawn, since nothing told the page.
        join(ORG);
        told(&mut client, Some(ORG), &["map.read", "robot.telemetry"]).await;
        set_role("[]");
        told(&mut client, Some(ORG), &[]).await;
        set_role(full);
        told(&mut client, Some(ORG), &["map.read", "robot.telemetry"]).await;
        // What the page shows of projects follows their members, whom that answer does not name.
        let root = tempfile::tempdir().expect("tempdir");
        let _ = crate::project_studio::db::init(&root.path().join("projects.db"));
        // The registry of projects outlives the test, like its pool.
        std::mem::forget(root);
        let project = format!("w11-{}", uuid::Uuid::new_v4());
        crate::project_studio::repository::create_project(
            &project,
            ORG,
            &project,
            "",
            "custom",
            "[\"tasks\"]",
            &user,
            "unused",
            "",
            None,
            false,
            false,
            false,
            &[],
        )
        .expect("project");
        told(&mut client, Some(ORG), &["map.read", "robot.telemetry"]).await;
        // Nor does it name the S3 files they may reach.
        use crate::db::repository::{resource_permissions, s3};
        let bucket = s3::acl_resource_id("s3-w11", "id-w11");
        resource_permissions::set_with_action(
            &db,
            s3::S3_BUCKET_ACL_TYPE,
            &bucket,
            "user",
            &user,
            "read",
            "allow",
        )
        .expect("rule");
        told(&mut client, Some(ORG), &["map.read", "robot.telemetry"]).await;
        crate::db::repository::update_user_account(&db, &user, "w", "", false).expect("bar");
        told(&mut client, None, &[]).await;
    }
}
