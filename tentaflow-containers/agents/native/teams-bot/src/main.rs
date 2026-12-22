// =============================================================================
// Plik: main.rs
// Opis: Punkt wejscia sidecara meeting bot. Uruchamia pipeline: przegladarka,
//       przechwytywanie audio, VAD, serwer QUIC; kazdy segment mowy idzie do
//       Core jako tura flow (FlowInvoke), z ktorej wraca transkrypt i audio.
// =============================================================================

mod audio;
mod audio_ring;
mod browser;
mod config;
mod dom_observer;
mod hearing;
mod nemotron;
mod quic_server;
mod segmenter;
mod speakers;
mod status;
mod summarizer;
mod vad;

use anyhow::Result;
use arc_swap::ArcSwap;
use clap::Parser;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;

use crate::config::MeetingConfig;
use crate::dom_observer::RosterSnapshotJson;
use crate::hearing::{Hearing, Listening};
use crate::quic_server::{MeetingIdSlot, PageSlot, Utterance};
use crate::segmenter::{Segment, Segmenter, SAMPLE_RATE};
use crate::summarizer::TranscriptBuffer;
use tentaflow_protocol::{
    HearingModel, MeetingEventPayload, LIFECYCLE_CONTAINER_SPAWNED, LIFECYCLE_FAILED,
};

/// Segments waiting for Core. One turn runs at a time so transcripts keep
/// their order; past this backlog a new segment is dropped, not queued.
const TURN_QUEUE: usize = 16;
/// Budget of one turn (STT + LLM + TTS streaming back).
const TURN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);
/// How often the page is checked for an expired Teams sign-in.
const AUTH_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Wysyła jednorazowy MeetingEventPayload::BackendUpdate na start sesji tak,
/// żeby dashboard pokazał jakie modele są w grze. STT/TTS zna tylko Core
/// (wiersz sesji) - wysyłamy puste stringi, Core uzupełnia je przed zapisem.
/// Opóźnienie i liczbę uczestników zna Core. Osób po głosie nikt nie rozpoznaje,
/// więc pola o takim modelu i profilach głosu zostają puste.
async fn send_backend_update(
    router: &Arc<tokio::sync::Mutex<Option<Arc<quic_server::RouterClient>>>>,
    meeting_id: &str,
    config: &MeetingConfig,
) {
    let client = {
        let guard = router.lock().await;
        guard.as_ref().cloned()
    };
    let Some(client) = client else {
        tracing::warn!("send_backend_update: router client niedostepny");
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if let Err(e) = client
        .send_meeting_event(
            meeting_id,
            ts,
            MeetingEventPayload::BackendUpdate {
                stt_model: if std::env::var_os("TENTAFLOW_NEMOTRON_MLX").is_some() {
                    HearingModel::Recognizer.name().to_owned()
                } else {
                    String::new()
                },
                tts_model: String::new(),
                summarization_model: config.summarization_alias.clone(),
                streaming_latency_ms: None,
                total_participants: None,
            },
        )
        .await
    {
        tracing::warn!("send_meeting_event BackendUpdate failed: {}", e);
    }
}

/// Generuje 2s 440Hz sine wave (16kHz mono i16 LE) i wysyla przez
/// audio_playback do JS mic injection. Diagnostyka pipeline'u TX
/// niezalezna od routera/TTS - uzywamy gdy chcemy zweryfikowac
/// MediaStreamTrackGenerator -> getUserMedia -> Teams MediaAgent ->
/// remote bez calego stacku TTS. Aktywuje sie env-em
/// `BOT_TEST_TONE_ON_JOIN=1`.
async fn play_test_tone(
    audio_playback: &Arc<crate::audio::AudioPlayback>,
    is_bot_speaking: &Arc<AtomicBool>,
) {
    const SR: u32 = 16_000;
    const FREQ: f64 = 440.0;
    const DUR_MS: u64 = 2_000;
    const AMP: f64 = 0.3 * (i16::MAX as f64);
    let n = (SR as u64 * DUR_MS / 1000) as usize;
    let mut pcm_bytes: Vec<u8> = Vec::with_capacity(n * 2);
    for i in 0..n {
        let t = i as f64 / SR as f64;
        let s = (t * FREQ * 2.0 * std::f64::consts::PI).sin();
        let v = (s * AMP) as i16;
        pcm_bytes.extend_from_slice(&v.to_le_bytes());
    }
    is_bot_speaking.store(true, Ordering::Relaxed);
    match audio_playback.send(pcm_bytes) {
        Ok(()) => {
            tracing::info!(duration_ms = DUR_MS, freq = FREQ, "TEST tone wyslany do mic");
            let flag = Arc::clone(is_bot_speaking);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(DUR_MS + 250)).await;
                flag.store(false, Ordering::Relaxed);
            });
        }
        Err(e) => {
            tracing::warn!("play_test_tone: audio_playback.send failed: {}", e);
            is_bot_speaking.store(false, Ordering::Relaxed);
        }
    }
}

/// Announces the bot itself as a meeting participant. The DOM observer
/// (`dom_observer`) intentionally filters the bot row out, so without this
/// the GUI roster stays empty until a remote participant is detected.
/// Emitted once per join, right after `LIFECYCLE_JOINED`. Wysyła
/// `RosterSnapshot` zawierający tylko bota - pierwszy DOM scan dom_observera
/// (z bot'em wstrzykniętym przez queue_roster_snapshot) zaraz to nadpisze.
async fn send_bot_participant_joined(
    router: &Arc<tokio::sync::Mutex<Option<Arc<quic_server::RouterClient>>>>,
    meeting_id: &str,
    bot_name: &str,
) {
    let client = {
        let guard = router.lock().await;
        guard.as_ref().cloned()
    };
    let Some(client) = client else {
        tracing::debug!("send_bot_participant_joined: router client niedostepny");
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if let Err(e) = client
        .send_meeting_event(
            meeting_id,
            ts,
            MeetingEventPayload::RosterSnapshot {
                entries: vec![tentaflow_protocol::RosterEntry {
                    email: None,
                    speaker_id: bot_name.to_string(),
                    speaker_name: Some(bot_name.to_string()),
                    status: "joined".to_string(),
                    last_spoken_ago_sec: None,
                    has_video: false,
                    has_audio: false,
                    in_stage: false,
                    in_roster: true,
                }],
            },
        )
        .await
    {
        tracing::warn!("send_meeting_event RosterSnapshot(bot) failed: {}", e);
    }
}

/// Emituje pojedynczy `LifecycleUpdate` z main.rs. Browser.rs ma własny emitter
/// dla stage'y wewnątrz `join_meeting`; ta funkcja pokrywa stage'y na poziomie
/// main loop (container_spawned potwierdzenie przez bota, failed przy błędzie
/// join).
async fn emit_lifecycle(
    router: &Arc<tokio::sync::Mutex<Option<Arc<quic_server::RouterClient>>>>,
    meeting_id: &str,
    stage: &str,
    details: Option<String>,
) {
    let client = {
        let guard = router.lock().await;
        guard.as_ref().cloned()
    };
    let Some(client) = client else {
        tracing::debug!(stage, "emit_lifecycle: router client niedostepny - pomijam");
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if let Err(e) = client
        .send_meeting_event(
            meeting_id,
            ts,
            MeetingEventPayload::LifecycleUpdate {
                stage: stage.to_string(),
                details,
            },
        )
        .await
    {
        tracing::warn!("emit_lifecycle({}) failed: {}", stage, e);
    }
}

/// Uchwyt aktualnie uruchomionej petli summarizera dla sesji spotkania.
/// Przy LeaveMeeting / nowym JoinMeeting stary handle jest zamykany, a w jego
/// miejsce spawnujemy nowy - meeting_key musi pasowac do biezacej sesji.
struct SummarizerHandle {
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    join: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl SummarizerHandle {
    async fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        match self.join.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::error!("Final meeting notes failed: {e}"),
            Err(e) => tracing::error!("Meeting notes task failed: {e}"),
        }
    }
}


/// Sidecar meeting bot - automatyzacja spotkan Teams z pipeline audio
#[derive(Parser, Debug)]
#[command(name = "tentaflow-meeting")]
#[command(about = "Sidecar do spotkań Teams z przechwytywaniem audio i transkrypcją")]
struct Args {
    /// Sciezka do pliku konfiguracji TOML
    #[arg(short, long, default_value = "meeting.toml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    // chromiumoxide::handler emits a torrent of "WS Invalid message: data did
    // not match any variant of untagged enum Message" warnings whenever
    // Chromium ships a CDP message variant the library does not yet know
    // about. Hundreds per second drown out our own logs. Default the crate
    // to error-level so RUST_LOG=info on the bot still works without the
    // noise; users can override with RUST_LOG=...,chromiumoxide=info if they
    // want the firehose back.
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,chromiumoxide=error")),
        )
        .init();

    let args = Args::parse();
    let config = Arc::new(MeetingConfig::load(&args.config)?);
    tracing::info!(meeting_url = %config.meeting_url, "Konfiguracja zaladowana");

    // Serwer iroh - Core laczy sie do bota po EndpointId.
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let transport_config = quic_server::ContainerTransportConfig {
        port: config.transport_port,
        secret_key_path: config.secret_key_path.clone(),
        secret_key_hex: config.secret_key_hex.clone(),
        enable_lan_discovery: config.enable_lan_discovery,
        enable_dht_discovery: config.enable_dht_discovery,
    };
    let quic = quic_server::MeetingQuicServer::new(transport_config);
    let transcript_tx = quic.transcript_sender();
    let router_client_handle = quic.router_client_handle();
    let meeting_id_slot = quic.meeting_id_slot();
    let page_slot = quic.page_slot();
    // Everything that listens is loaded before Core can connect: with the first permission Core
    // checks that the files it measured are still the ones that were loaded.
    let hearing = Hearing::new(router_client_handle.clone());
    let decoder = nemotron::Decoder::start(hearing.clone()).await?;
    let vad = vad::VadDetector::new(
        config.vad_model_path.as_deref(),
        config.chunk_duration_ms,
        config.silence_threshold_ms,
    )?;
    let mut segmenter = Segmenter::new(vad, decoder);
    let mut command_rx = quic.command_receiver().await
        .expect("command_receiver powinien byc dostepny przy pierwszym wywolaniu");

    tokio::spawn(async move {
        if let Err(e) = quic.run(shutdown_rx).await {
            tracing::error!("Blad serwera iroh: {}", e);
        }
    });
    tracing::info!(port = config.transport_port, "Serwer iroh kontenera uruchomiony");

    // SKIP_ROUTER_WAIT=1 runs the bot without Core (dev): the browser and the
    // capture start, but nothing is listened to without Core's permission.
    if std::env::var("SKIP_ROUTER_WAIT").ok().as_deref() != Some("1") {
        tracing::info!("Czekam na polaczenie routera...");
        loop {
            if router_client_handle.lock().await.is_some() {
                break;
            }
            tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
        }
        tracing::info!("Router polaczony - tury flow dostepne");
    } else {
        tracing::warn!("SKIP_ROUTER_WAIT=1 - uruchamiam bota bez czekania na router (tryb dev)");
    }

    // SIGTERM (Core's leave, `docker stop`) and SIGINT go through the main
    // loop: it clicks Leave so Teams drops the bot at once instead of after
    // ~30 s, closes Chromium and only then exits.
    let (signal_tx, mut signal_rx) = mpsc::unbounded_channel::<()>();
    tokio::spawn(async move {
        match wait_for_shutdown_signal().await {
            Ok(()) => {
                let _ = signal_tx.send(());
            }
            Err(e) => tracing::warn!("signal setup failed: {}", e),
        }
    });

    // The capture bridge must listen before the page first calls connectWs().
    let (mut audio_capture, audio_playback) = audio::start_bridge().await?;
    let audio_playback = Arc::new(audio_playback);
    // Echo guard: while the bot plays TTS, the capture would hear the bot.
    let is_bot_speaking = Arc::new(AtomicBool::new(false));
    tracing::info!(port = audio::bridge_port(), "Most audio WebSocket uruchomiony");
    let bot_status = status::BotStatus::start(page_slot.clone(), config.meeting_language.clone());

    let (call_ended_tx, mut call_ended_rx) = mpsc::unbounded_channel::<String>();
    let (turn_tx, turn_rx) = mpsc::channel(TURN_QUEUE);
    let shared = SessionShared {
        turn_tx,
        closing: Arc::new(AtomicBool::new(false)),
        config: Arc::clone(&config),
        router: router_client_handle.clone(),
        hearing: hearing.clone(),
        meeting_id: meeting_id_slot.clone(),
        page_slot: page_slot.clone(),
        roster_snapshot: Arc::new(ArcSwap::from(Arc::new("[]".to_string()))),
        transcript_buffer: Arc::default(),
        call_ended_tx,
        audio_playback: Arc::clone(&audio_playback),
        is_bot_speaking: Arc::clone(&is_bot_speaking),
    };

    tokio::spawn(run_turn_worker(
        turn_rx,
        TurnWorker {
            closing: Arc::clone(&shared.closing),
            config: Arc::clone(&config),
            router: router_client_handle.clone(),
            transcript_tx: transcript_tx.clone(),
            transcript_buffer: Arc::clone(&shared.transcript_buffer),
            audio_playback: Arc::clone(&audio_playback),
            is_bot_speaking: Arc::clone(&is_bot_speaking),
            status: bot_status.clone(),
        },
    ));

    let mut session: Option<ActiveSession> = if config.meeting_url.is_empty() {
        tracing::info!("Brak meeting_url - bot czeka na komende join przez QUIC");
        None
    } else {
        Some(join_session(&shared, &config.meeting_url).await?)
    };

    tracing::info!(
        respond = config.respond_enabled,
        "Pipeline audio uruchomiony (tury flow przez Core)"
    );

    let mut auth_check = tokio::time::interval(AUTH_CHECK_INTERVAL);
    auth_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard_under = None;

    loop {
        tokio::select! {
            chunk = audio_capture.next_chunk() => {
                let Some(chunk) = chunk else {
                    tracing::warn!("Strumien audio zakonczony");
                    break;
                };
                if is_bot_speaking.load(Ordering::Relaxed) {
                    continue;
                }
                // Speech collected under one permission is not finished under another.
                let permission = hearing.admit(&chunk.samples);
                if permission != heard_under {
                    segmenter.reset();
                    heard_under = permission;
                }
                if permission.is_none() {
                    bot_status.set_hearing(false);
                    continue;
                }
                let segments = segmenter.push(chunk);
                if segmenter.vad_failed() {
                    hearing.failed();
                }
                for segment in segments {
                    let job = turn_job(&shared.roster_snapshot, segment);
                    if let Err(mpsc::error::TrySendError::Full(_)) =
                        shared.turn_tx.try_send(TurnCommand::Run(job))
                    {
                        tracing::warn!(queue = TURN_QUEUE, "Turn queue full, dropping segment");
                    }
                }
                bot_status.set_hearing(segmenter.hearing_speech());
            }
            cmd = command_rx.recv() => {
                match cmd {
                    Some(quic_server::MeetingCommand::JoinMeeting { meeting_url, response_tx }) => {
                        tracing::info!(meeting_url = %meeting_url, "Komenda QUIC: dolaczanie do spotkania");
                        if let Some(old) = session.take() {
                            leave_session(&shared, &mut segmenter, old, true).await;
                        }
                        segmenter.reset();
                        let reply = match join_session(&shared, &meeting_url).await {
                            Ok(s) => {
                                let id = shared.meeting_id.lock().clone().unwrap_or_default();
                                session = Some(s);
                                format!("OK: dolaczono do spotkania (meeting_id={id})")
                            }
                            Err(e) => format!("BŁĄD: {e}"),
                        };
                        let _ = response_tx.send(reply);
                    }
                    Some(quic_server::MeetingCommand::LeaveMeeting { response_tx }) => {
                        tracing::info!("Komenda QUIC: opuszczanie spotkania");
                        if let Some(old) = session.take() {
                            leave_session(&shared, &mut segmenter, old, true).await;
                        }
                        segmenter.reset();
                        let _ = response_tx.send("OK: opuszczono spotkanie".to_string());
                    }
                    Some(quic_server::MeetingCommand::GetStatus { response_tx }) => {
                        let status = if session.is_some() { "connected" } else { "idle" };
                        let _ = response_tx.send(status.to_string());
                    }
                    None => {
                        tracing::warn!("Kanal komend zamkniety");
                        break;
                    }
                }
            }
            reason = call_ended_rx.recv() => {
                // The page left the call by itself; the bot was spawned for
                // this one meeting, so it ends too and Core closes the session
                // when it sees the process exit.
                tracing::info!(reason = ?reason, "Spotkanie zakonczone po stronie Teams - koncze bota");
                if let Some(old) = session.take() {
                    leave_session(&shared, &mut segmenter, old, false).await;
                }
                break;
            }
            _ = async {
                match session.as_mut() {
                    Some(s) => {
                        let _ = (&mut s.browser_gone).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            } => {
                // Without its browser the bot neither hears nor shows anything
                // while Teams keeps its tile; ending lets Core close the
                // session and the host start a new one.
                tracing::error!("Chromium zakonczyl sie w trakcie spotkania - koncze bota");
                if let Some(old) = session.take() {
                    leave_session(&shared, &mut segmenter, old, false).await;
                }
                break;
            }
            _ = signal_rx.recv() => {
                if let Some(old) = session.take() {
                    leave_session(&shared, &mut segmenter, old, true).await;
                }
                break;
            }
            _ = auth_check.tick() => {
                if let Some(ref s) = session {
                    if let Ok(true) = browser::detect_auth_expired(&s.page).await {
                        tracing::error!("Autoryzacja Teams wygasla - koncze sidecar");
                        if let Some(old) = session.take() {
                            leave_session(&shared, &mut segmenter, old, false).await;
                        }
                        break;
                    }
                }
            }
        }
    }

    if let Some(old) = session.take() {
        leave_session(&shared, &mut segmenter, old, true).await;
    }
    let _ = shutdown_tx.send(true);
    tracing::info!("Sidecar meeting bot zakonczony");
    Ok(())
}

/// State every session shares with the main loop.
struct SessionShared {
    turn_tx: mpsc::Sender<TurnCommand>,
    closing: Arc<AtomicBool>,
    config: Arc<MeetingConfig>,
    router: Arc<tokio::sync::Mutex<Option<Arc<quic_server::RouterClient>>>>,
    hearing: Hearing,
    meeting_id: MeetingIdSlot,
    page_slot: PageSlot,
    roster_snapshot: RosterSnapshotJson,
    transcript_buffer: Arc<parking_lot::Mutex<TranscriptBuffer>>,
    call_ended_tx: dom_observer::CallEndedTx,
    audio_playback: Arc<audio::AudioPlayback>,
    is_bot_speaking: Arc<AtomicBool>,
}

/// One joined meeting: the browser that is in it and the tasks tied to it.
struct ActiveSession {
    browser: chromiumoxide::browser::Browser,
    browser_gone: tokio::sync::oneshot::Receiver<()>,
    page: chromiumoxide::Page,
    listening: Listening,
    summarizer: Option<SummarizerHandle>,
    observer: dom_observer::DomObserver,
}

/// Launches Chromium and joins the meeting under the session's meeting id.
/// On failure the browser is closed, the id cleared and `failed` reported.
async fn join_session(shared: &SessionShared, meeting_url: &str) -> Result<ActiveSession> {
    // Core created the session row under MEETING_ID; a bot started without
    // Core (dev) makes one up.
    let meeting_id = shared
        .config
        .meeting_id_override
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    shared.closing.store(false, Ordering::Release);
    *shared.meeting_id.lock() = Some(meeting_id.clone());
    emit_lifecycle(&shared.router, &meeting_id, LIFECYCLE_CONTAINER_SPAWNED, None).await;

    let joined = async {
        let (mut browser, browser_gone) = browser::launch_chromium().await?;
        match browser::join_meeting(
            &browser,
            meeting_url,
            &shared.config,
            &shared.router,
            &meeting_id,
            shared.call_ended_tx.clone(),
            Arc::clone(&shared.roster_snapshot),
        )
        .await
        {
            Ok((page, observer)) => Ok((browser, browser_gone, page, observer)),
            Err(e) => {
                let _ = browser.close().await;
                let _ = browser.wait().await;
                Err(e)
            }
        }
    }
    .await;
    let (browser, browser_gone, page, observer) = match joined {
        Ok(parts) => parts,
        Err(e) => {
            emit_lifecycle(&shared.router, &meeting_id, LIFECYCLE_FAILED, Some(format!("{e:#}"))).await;
            *shared.meeting_id.lock() = None;
            return Err(e);
        }
    };
    *shared.page_slot.lock().await = Some(page.clone());
    tracing::info!("Dolaczono do spotkania");
    let listening = shared.hearing.start();

    let summarizer = spawn_summarizer(
        Arc::clone(&shared.transcript_buffer),
        shared.router.clone(),
        meeting_id.clone(),
        &shared.config,
    )
    .await;
    send_backend_update(&shared.router, &meeting_id, &shared.config).await;
    send_bot_participant_joined(&shared.router, &meeting_id, &shared.config.bot_name).await;
    if std::env::var("BOT_TEST_TONE_ON_JOIN").ok().as_deref() == Some("1") {
        // Teams needs a moment to attach the mic track before frames count.
        let pb = Arc::clone(&shared.audio_playback);
        let speaking = Arc::clone(&shared.is_bot_speaking);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            play_test_tone(&pb, &speaking).await;
        });
    }
    Ok(ActiveSession {
        browser,
        browser_gone,
        page,
        listening,
        summarizer,
        observer,
    })
}

/// Leaves the meeting and tears the session down. `click_leave` hangs up in
/// Teams first so the others see the bot go at once; it is skipped when the
/// call is already over.
async fn leave_session(
    shared: &SessionShared,
    segmenter: &mut Segmenter,
    session: ActiveSession,
    click_leave: bool,
) {
    shared.closing.store(true, Ordering::Release);
    let ActiveSession {
        mut browser,
        browser_gone: _,
        page,
        listening,
        summarizer,
        observer,
    } = session;
    if click_leave {
        match browser::click_leave_in_teams(&page).await {
            Ok(true) => tracing::info!("Klikniete Leave w Teams"),
            Ok(false) => tracing::warn!("Leave button niedostepny - zamykam Chromium bez kliku"),
            Err(e) => tracing::warn!("click_leave_in_teams failed: {} - zamykam Chromium", e),
        }
    }
    *shared.page_slot.lock().await = None;
    let _ = browser.close().await;
    let _ = browser.wait().await;
    // Finish any speech that had no trailing silence before the hangup.
    // The barrier also orders the last transcript before the final summary.
    let mut tail = Vec::new();
    segmenter.finish_into(&mut tail);
    for segment in tail {
        let job = turn_job(&shared.roster_snapshot, segment);
        if shared.turn_tx.send(TurnCommand::Run(job)).await.is_err() {
            tracing::error!("Turn worker stopped before final segment");
        }
    }
    let (done, drained) = tokio::sync::oneshot::channel();
    if shared.turn_tx.send(TurnCommand::Drain(done)).await.is_err() || drained.await.is_err() {
        tracing::error!("Turn worker stopped before draining transcripts");
    }
    // Only now: the last segments were still being recognized under it.
    listening.stop().await;
    if let Some(h) = summarizer {
        h.stop().await;
    }
    observer.stop().await;
    shared.transcript_buffer.lock().clear();
    *shared.meeting_id.lock() = None;
}

/// Spawns the summarizer of a session. Its prompt comes from Core
/// (`PromptFetch`); without it the session runs without summaries.
async fn spawn_summarizer(
    buffer: Arc<parking_lot::Mutex<TranscriptBuffer>>,
    router: Arc<tokio::sync::Mutex<Option<Arc<quic_server::RouterClient>>>>,
    meeting_key: String,
    config: &MeetingConfig,
) -> Option<SummarizerHandle> {
    let client = router.lock().await.as_ref().cloned();
    let Some(client) = client else {
        tracing::warn!("spawn_summarizer: router client niedostepny - skip summarizer");
        return None;
    };
    let prompt_content = match client
        .fetch_prompt("transcription_summarization", &config.meeting_language)
        .await
    {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(
                error = %e,
                lang = %config.meeting_language,
                "fetch_prompt nie powiodl sie - summarizer nie wystartuje w tej sesji"
            );
            return None;
        }
    };
    let (tx, rx) = tokio::sync::watch::channel(false);
    let join = tokio::spawn(summarizer::run_summarizer_loop(
        buffer,
        router,
        config.summarization_interval_sec,
        meeting_key,
        config.summarization_alias.clone(),
        prompt_content,
        rx,
    ));
    Some(SummarizerHandle { shutdown_tx: tx, join })
}

/// A segment on its way to Core with the meeting context of its moment.
struct TurnJob {
    transcript: Option<nemotron::Transcript>,
    samples: Vec<i16>,
    speaker: Option<String>,
    roster_json: Arc<String>,
    timestamp_ms: u64,
}

enum TurnCommand {
    Run(TurnJob),
    Drain(tokio::sync::oneshot::Sender<()>),
}

fn turn_job(roster: &RosterSnapshotJson, segment: Segment) -> TurnJob {
    let Segment {
        transcript,
        samples,
        speaker,
        snr_db,
    } = segment;
    tracing::info!(
        samples = samples.len(),
        duration_ms = samples.len() * 1000 / SAMPLE_RATE,
        snr_db,
        speaker_known = speaker.is_some(),
        "Segment mowy gotowy"
    );
    TurnJob {
        transcript,
        samples,
        speaker,
        roster_json: roster.load_full(),
        timestamp_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    }
}

struct TurnWorker {
    closing: Arc<AtomicBool>,
    config: Arc<MeetingConfig>,
    router: Arc<tokio::sync::Mutex<Option<Arc<quic_server::RouterClient>>>>,
    transcript_tx: mpsc::UnboundedSender<Utterance>,
    transcript_buffer: Arc<parking_lot::Mutex<TranscriptBuffer>>,
    audio_playback: Arc<audio::AudioPlayback>,
    is_bot_speaking: Arc<AtomicBool>,
    status: status::BotStatus,
}

/// Runs the turns one after another off the capture loop: a turn streams for
/// seconds (STT, LLM, TTS) and the capture must keep reading meanwhile.
async fn run_turn_worker(mut rx: mpsc::Receiver<TurnCommand>, worker: TurnWorker) {
    while let Some(job) = rx.recv().await {
        match job {
            TurnCommand::Run(job) => run_turn(&worker, job).await,
            TurnCommand::Drain(done) => {
                let _ = done.send(());
            }
        }
    }
}

async fn run_turn(worker: &TurnWorker, job: TurnJob) {
    let client = worker.router.lock().await.as_ref().cloned();
    let Some(client) = client else {
        tracing::warn!("router client niedostepny - segment pominiety");
        return;
    };
    if client.current_meeting_id().is_none() {
        tracing::debug!("brak aktywnego meeting_id - segment pominiety");
        return;
    }
    let mut extra_meta: Vec<(String, String)> = Vec::new();
    if let Some(receiver) = job.transcript {
        // Core takes a segment only with the recognition it has on record for it.
        let Ok(Ok(recognition)) =
            tokio::time::timeout(std::time::Duration::from_secs(20), receiver).await
        else {
            tracing::error!("No recognition on record for the current utterance, dropping it");
            return;
        };
        extra_meta.push(("hearing".into(), recognition.id));
        extra_meta.push(("recognized_text".into(), recognition.text));
    }
    let turn_id = worker.status.begin_turn();

    // Meeting context for Core: who spoke, if Teams' signals prove it, who is in
    // the call, when.
    if job.roster_json.as_str() != "[]" {
        extra_meta.push(("roster".to_string(), (*job.roster_json).clone()));
    }
    if let Some(speaker) = &job.speaker {
        extra_meta.push(("active_speaker".to_string(), speaker.clone()));
    }
    extra_meta.push(("timestamp_ms".to_string(), job.timestamp_ms.to_string()));

    let turn_started = std::time::Instant::now();
    let answer_chars = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let total_bytes = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    // Core records the transcript and shows it in the dashboard; the bot keeps
    // its own copy for the summarizer and the transcript stream.
    let gesture = Arc::new(std::sync::OnceLock::new());
    let on_transcript = {
        let gesture = Arc::clone(&gesture);
        let transcript_tx = worker.transcript_tx.clone();
        let transcript_buffer = Arc::clone(&worker.transcript_buffer);
        let speaker = job.speaker;
        let timestamp_ms = job.timestamp_ms;
        move |text: String| {
            // Metrics only: the utterance is participant speech.
            tracing::debug!(
                chars = text.chars().count(),
                latency_ms = turn_started.elapsed().as_millis() as u64,
                "Core zwrocilo transkrypt"
            );
            let _ = gesture.set(status::requested_gesture(&text));
            transcript_buffer
                .lock()
                .push(speaker.as_deref(), &text, timestamp_ms);
            let _ = transcript_tx.send(Utterance {
                speaker: speaker.clone(),
                text,
            });
        }
    };
    let on_text = {
        let answer_chars = Arc::clone(&answer_chars);
        move |delta: String| {
            answer_chars.fetch_add(delta.chars().count(), Ordering::Relaxed);
        }
    };
    let on_step = {
        let status = worker.status.clone();
        move |node_type: String| {
            status.set_phase(turn_id, status::TurnPhase::Working { step: node_type });
        }
    };
    let on_audio = {
        let audio_playback = Arc::clone(&worker.audio_playback);
        let is_bot_speaking = Arc::clone(&worker.is_bot_speaking);
        let total_bytes = Arc::clone(&total_bytes);
        let status = worker.status.clone();
        move |pcm: Vec<u8>| -> anyhow::Result<()> {
            // The echo guard goes up with the FIRST audio chunk so the capture
            // never transcribes the bot's own voice.
            is_bot_speaking.store(true, Ordering::Relaxed);
            status.set_phase(turn_id, status::TurnPhase::Speaking {
                gesture: gesture.get().copied().unwrap_or(""),
            });
            total_bytes.fetch_add(pcm.len(), Ordering::Relaxed);
            audio_playback
                .send(pcm)
                .map_err(|e| anyhow::anyhow!("audio_playback.send: {}", e))
        }
    };

    let turn = tokio::time::timeout(
        TURN_TIMEOUT,
        client.flow_turn(
            &job.samples,
            SAMPLE_RATE as u32,
            Some(worker.config.meeting_language.as_str()),
            worker.config.respond_enabled && !worker.closing.load(Ordering::Acquire),
            extra_meta,
            on_transcript,
            on_text,
            on_step,
            on_audio,
        ),
    )
    .await;
    match turn {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("Tura flow nieudana: {:#}", e),
        Err(_) => tracing::warn!("Tura flow: timeout {}s - Core nie odpowiada", TURN_TIMEOUT.as_secs()),
    }
    let answer = answer_chars.load(Ordering::Relaxed);
    if answer > 0 {
        // Metrics only: the answer is as personal as the transcript.
        tracing::info!(
            chars = answer,
            latency_ms = turn_started.elapsed().as_millis() as u64,
            "Odpowiedz bota wygenerowana"
        );
    }

    let bytes = total_bytes.load(Ordering::Relaxed);
    if bytes > 0 {
        // 16 kHz mono i16 LE = 32 000 B/s. Playback is a fire-and-forget
        // queue, so the echo guard stays up for the audio's own length plus a
        // margin.
        let audio_ms = (bytes as u64) * 1000 / 32_000;
        tracing::info!(bytes, audio_ms, "Audio odpowiedzi wyslane do mikrofonu");
        let flag = Arc::clone(&worker.is_bot_speaking);
        let status = worker.status.clone();
        let hold_ms = audio_ms.max(250) + 250;
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(hold_ms)).await;
            flag.store(false, Ordering::Relaxed);
            status.end_turn(turn_id);
        });
    } else {
        worker.is_bot_speaking.store(false, Ordering::Relaxed);
        worker.status.end_turn(turn_id);
    }
}

/// Czeka na SIGTERM (`docker stop`), SIGINT albo smierc procesu nadrzednego;
/// pierwszy wygrywa. Natywny bot jest dzieckiem Core: gdy Core konczy sie bez
/// zatrzymania bota (shutdown, crash), bot zostalby w spotkaniu bez nikogo, kto
/// obsluguje jego tury. Windows nie ma SIGTERM, a natywny bot uruchomiony przez
/// core konczy sie tam przez Ctrl+C.
async fn wait_for_shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate())?;
        let mut intr = signal(SignalKind::interrupt())?;
        // An orphan is re-parented, so a changed parent id means Core is gone.
        // In a container PID 1 has parent 0 for its whole life.
        let parent = std::os::unix::process::parent_id();
        let parent_gone = async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
            loop {
                tick.tick().await;
                if std::os::unix::process::parent_id() != parent {
                    return;
                }
            }
        };
        tokio::select! {
            _ = term.recv() => tracing::info!("SIGTERM otrzymany - leave-first shutdown"),
            _ = intr.recv() => tracing::info!("SIGINT otrzymany - leave-first shutdown"),
            _ = parent_gone => tracing::warn!("Proces nadrzedny zakonczony - leave-first shutdown"),
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await?;
        tracing::info!("Ctrl+C otrzymany - leave-first shutdown");
        Ok(())
    }
}
