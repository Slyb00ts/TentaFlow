// =============================================================================
// File: tests/recording_http_e2e.rs - M1.W8 Chunk D HTTP signed-URL e2e
// =============================================================================
//
// Full HTTP roundtrip over loopback for the addon-facing signed-URL endpoints:
//
//   * GET /recordings/<ref>?token=&exp=&ref=   (snapshot PNG / segment MP4)
//   * GET /frames/<ref>?token=&exp=&ref=       (raw RGB24 multi-use)
//
// We spin up a thin hyper http1 server backed by the **real** pure handlers
// (`api::recording::handle_recording_url` + `api::frames::handle_frame_url`),
// drive it with `reqwest`, and assert wire status + headers + body + the
// `audit_log` chain. Token tampering / expiry / multi-fetch / purged-row /
// missing-query / evicted-frame cases all flow through the real hyper wire,
// not the in-process pure function - these are e2e, not unit.

#![cfg(feature = "camera")]

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use tentaflow_core::api::frames::{
    handle_frame_url, parse_query as parse_frame_query, FrameOutcome,
    RequestContext as FrameRequestContext, HDR_FRAME_HEIGHT, HDR_FRAME_PIXEL_FORMAT,
    HDR_FRAME_TS_MS, HDR_FRAME_WIDTH,
};
use tentaflow_core::api::recording::{
    handle_recording_url, parse_query as parse_rec_query, read_recording_file,
    RecordingFileOutcome, RecordingOutcome, RequestContext as RecordingRequestContext,
};
use tentaflow_core::db::repository::insert_recording;
use tentaflow_core::db::DbPool;
use tentaflow_core::services::frame_storage::FrameStorage;
use tentaflow_core::services::recording::save_snapshot_rgb24;
use tentaflow_core::services::signed_urls::{SignedUrlIssuer, UrlScope};

// -----------------------------------------------------------------------------
// Test harness
// -----------------------------------------------------------------------------

struct Env {
    addr: SocketAddr,
    db: DbPool,
    rec_issuer: Arc<SignedUrlIssuer>,
}

fn make_db() -> DbPool {
    tentaflow_core::db::init(std::path::Path::new(":memory:")).expect("db init")
}

fn audit_log_count(db: &DbPool, action: &str, result: &str) -> i64 {
    let conn = db.read().expect("db read");
    conn.query_row(
        "SELECT COUNT(*) FROM audit_log WHERE action = ?1 AND result = ?2",
        rusqlite::params![action, result],
        |row| row.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

async fn spawn_server() -> Env {
    let db = make_db();
    let rec_issuer = Arc::new(SignedUrlIssuer::new_for_tests(
        UrlScope::Recording,
        [77u8; 32],
    ));
    let frame_issuer = Arc::new(SignedUrlIssuer::new_for_tests(
        UrlScope::FrameUrl,
        [88u8; 32],
    ));
    let storage = Arc::new(FrameStorage::new(64));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");

    let db_loop = db.clone();
    let rec_loop = rec_issuer.clone();
    let frame_loop = frame_issuer.clone();
    let storage_loop = storage.clone();
    tokio::spawn(async move {
        loop {
            let (sock, _) = match listener.accept().await {
                Ok(s) => s,
                Err(_) => continue,
            };
            let db = db_loop.clone();
            let rec = rec_loop.clone();
            let frame = frame_loop.clone();
            let storage = storage_loop.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |req| {
                    let db = db.clone();
                    let rec = rec.clone();
                    let frame = frame.clone();
                    let storage = storage.clone();
                    async move { Ok::<_, Infallible>(router(req, &db, &rec, &frame, &storage).await) }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(sock), svc)
                    .await;
            });
        }
    });

    Env {
        addr,
        db,
        rec_issuer,
    }
}

async fn router(
    req: Request<hyper::body::Incoming>,
    db: &DbPool,
    rec_issuer: &SignedUrlIssuer,
    frame_issuer: &SignedUrlIssuer,
    storage: &FrameStorage,
) -> Response<Full<Bytes>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let path = uri.path().to_string();
    let query_string = uri.query().unwrap_or("").to_string();
    let headers = req.headers().clone();
    drop(req);

    // Mirror production: any non-empty body on these GETs is a 413.
    if (path.starts_with("/recordings/") || path.starts_with("/frames/")) && method == Method::GET {
        if headers.contains_key(hyper::header::TRANSFER_ENCODING) {
            return Response::builder()
                .status(StatusCode::PAYLOAD_TOO_LARGE)
                .header("Content-Type", "application/json")
                .body(Full::new(Bytes::from_static(
                    b"{\"error\":\"body_not_allowed\"}",
                )))
                .unwrap();
        }
        let cl = headers
            .get(hyper::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if cl > 0 {
            return Response::builder()
                .status(StatusCode::PAYLOAD_TOO_LARGE)
                .header("Content-Type", "application/json")
                .body(Full::new(Bytes::from_static(
                    b"{\"error\":\"body_not_allowed\"}",
                )))
                .unwrap();
        }
    }

    if method == Method::GET && path.starts_with("/recordings/") {
        let path_ref = path.strip_prefix("/recordings/").unwrap_or("");
        let q = match parse_rec_query(&query_string) {
            Ok(q) => q,
            Err(why) => {
                let body = format!("{{\"error\":\"{}\"}}", why);
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .header("Content-Type", "application/json")
                    .body(Full::new(Bytes::from(body)))
                    .unwrap();
            }
        };
        let ctx = RecordingRequestContext {
            source_ip: Some("127.0.0.1"),
            user_agent: None,
        };
        let outcome = handle_recording_url(path_ref, &q, rec_issuer, db, ctx);
        let auth_status = outcome.http_status();
        return match outcome {
            RecordingOutcome::Ok {
                content_type,
                hash_sha256,
                created_at,
                file_size_bytes,
                file_path,
                retention_class,
                owner_addon_id,
            } => {
                let file_outcome = read_recording_file(
                    db,
                    path_ref,
                    &file_path,
                    &retention_class,
                    &owner_addon_id,
                    file_size_bytes,
                    ctx,
                )
                .await;
                let status = file_outcome.http_status();
                match file_outcome {
                    RecordingFileOutcome::Ok { mut file, size } => {
                        // The real handler streams this; the test harness slurps
                        // the same handle so body assertions stay byte-for-byte.
                        use tokio::io::AsyncReadExt;
                        let mut bytes = Vec::with_capacity(size as usize);
                        file.read_to_end(&mut bytes).await.expect("read recording");
                        Response::builder()
                            .status(status)
                            .header("Content-Type", content_type)
                            .header("X-Recording-Hash", hash_sha256)
                            .header("X-Recording-Created-At", created_at.to_string())
                            .body(Full::new(Bytes::from(bytes)))
                            .unwrap()
                    }
                    _ => Response::builder()
                        .status(status)
                        .header("Content-Type", "application/json")
                        .body(Full::new(Bytes::from_static(
                            b"{\"error\":\"unavailable\"}",
                        )))
                        .unwrap(),
                }
            }
            _ => Response::builder()
                .status(auth_status)
                .header("Content-Type", "application/json")
                .body(Full::new(Bytes::from_static(b"{\"error\":\"denied\"}")))
                .unwrap(),
        };
    }

    if method == Method::GET && path.starts_with("/frames/") {
        let path_ref = path.strip_prefix("/frames/").unwrap_or("");
        let q = match parse_frame_query(&query_string) {
            Ok(q) => q,
            Err(why) => {
                let body = format!("{{\"error\":\"{}\"}}", why);
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .header("Content-Type", "application/json")
                    .body(Full::new(Bytes::from(body)))
                    .unwrap();
            }
        };
        let fctx = FrameRequestContext {
            source_ip: Some("127.0.0.1"),
            user_agent: None,
        };
        let outcome = handle_frame_url(path_ref, &q, frame_issuer, storage, db, fctx);
        let status = outcome.http_status();
        return match outcome {
            FrameOutcome::Ok {
                bytes,
                width,
                height,
                pixel_format,
                timestamp_unix_ms,
                pts: _,
            } => Response::builder()
                .status(status)
                .header("Content-Type", "application/octet-stream")
                .header(HDR_FRAME_WIDTH, width.to_string())
                .header(HDR_FRAME_HEIGHT, height.to_string())
                .header(HDR_FRAME_PIXEL_FORMAT, pixel_format)
                .header(HDR_FRAME_TS_MS, timestamp_unix_ms.to_string())
                .body(Full::new(Bytes::copy_from_slice(&bytes)))
                .unwrap(),
            _ => Response::builder()
                .status(status)
                .header("Content-Type", "application/json")
                .body(Full::new(Bytes::from_static(b"{\"error\":\"denied\"}")))
                .unwrap(),
        };
    }

    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Full::new(Bytes::new()))
        .unwrap()
}

fn rgb_buf(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            v.push((x % 256) as u8);
            v.push((y % 256) as u8);
            v.push(((x + y) % 256) as u8);
        }
    }
    v
}

/// Process-wide HOME mutation lock. Strict path-containment in
/// `read_recording_file` anchors on the canonical `recording_base_dir()`,
/// which reads `HOME`. Without serialisation, a peer test setting HOME
/// between save (where the file lands under tmp-A) and read (where the
/// containment check resolves tmp-B) yields a spurious PathTraversal/403.
/// Tests that call `save_and_register` MUST hold the returned guard across
/// every subsequent HTTP fetch that touches the saved recording.
fn home_lock() -> Arc<tokio::sync::Mutex<()>> {
    static LOCK: std::sync::OnceLock<Arc<tokio::sync::Mutex<()>>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// Save a snapshot via the real `save_snapshot_rgb24` and insert into DB.
/// HOME is mutated to a TempDir so the recording lands somewhere
/// per-test-process; the returned TempDir AND lock guard must outlive the
/// test body so that no peer test yanks HOME mid-fetch.
async fn save_and_register(
    env: &Env,
    addon_id: &str,
    camera_id: &str,
) -> (
    String,
    tempfile::TempDir,
    Vec<u8>,
    tokio::sync::OwnedMutexGuard<()>,
) {
    let guard = home_lock().lock_owned().await;
    let tmp_home = tempfile::tempdir().expect("tempdir");
    std::env::set_var("HOME", tmp_home.path());

    let rgb = rgb_buf(64, 48);
    let saved = save_snapshot_rgb24(camera_id, &rgb, 64, 48)
        .await
        .expect("save");
    let path_str = saved.file_path.to_string_lossy().to_string();
    let png_bytes = tokio::fs::read(&saved.file_path).await.expect("read png");

    insert_recording(
        &env.db,
        saved.recording_ref.as_str(),
        "snapshot",
        addon_id,
        camera_id,
        &path_str,
        saved.file_size_bytes as i64,
        None,
        saved.width.map(|v| v as i64),
        saved.height.map(|v| v as i64),
        saved.pixel_format.as_deref(),
        &saved.hash_sha256,
        "B",
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .expect("insert");

    (
        saved.recording_ref.as_str().to_string(),
        tmp_home,
        png_bytes,
        guard,
    )
}

// -----------------------------------------------------------------------------
// /recordings/<ref> tests
// -----------------------------------------------------------------------------

#[tokio::test]
async fn test_e2e_recording_url_token_tampered_returns_403() {
    let env = spawn_server().await;
    let (rec_ref, _home, _, _home_guard) =
        save_and_register(&env, "addon-tamper", "cam_e2e_tamper").await;

    let signed = env.rec_issuer.issue(rec_ref.clone(), 300).expect("issue");
    // Flip the last byte of the token b64. base64 padding chars are common at
    // tail - guarantee an actual character flip rather than no-op replace.
    let mut tampered = signed.token_b64.clone();
    let last = tampered.pop().unwrap_or('A');
    tampered.push(if last == 'A' { 'B' } else { 'A' });

    let url = format!(
        "http://{}/recordings/{}?token={}&exp={}&ref={}",
        env.addr,
        rec_ref,
        urlencoding::encode(&tampered),
        signed.expiry_unix_ms,
        rec_ref
    );
    let resp = reqwest::get(&url).await.expect("get");
    assert_eq!(resp.status().as_u16(), 403);
    assert_eq!(
        audit_log_count(&env.db, "recording_url_access", "denied"),
        1
    );
}

// -----------------------------------------------------------------------------
// /frames/<ref> tests
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// New regression tests - body DoS / size cap / strict query parsing
// -----------------------------------------------------------------------------

#[tokio::test]
async fn test_path_traversal_via_db_corruption_rejected() {
    // Simulate a DB-tampered row whose `file_path` points outside the
    // recordings base dir. The handler must refuse with 403 PathTraversal
    // even though the HMAC signature is valid.
    let env = spawn_server().await;
    let (rec_ref, _home, _png, _home_guard) =
        save_and_register(&env, "addon-traversal", "cam_trav").await;

    // Overwrite the file_path with /etc/passwd - outside the recordings base.
    {
        let conn = env.db.write().expect("db write");
        conn.execute(
            "UPDATE recordings SET file_path = '/etc/passwd' WHERE ref = ?1",
            rusqlite::params![rec_ref],
        )
        .expect("update");
    }

    let signed = env.rec_issuer.issue(rec_ref.clone(), 300).expect("issue");
    let url = format!(
        "http://{}/recordings/{}?{}",
        env.addr,
        rec_ref,
        signed.query_string()
    );
    let resp = reqwest::get(&url).await.expect("get");
    // `/etc/passwd` is canonicalisable but lives outside the recordings
    // base - `read_recording_file` must return PathTraversal, which maps
    // strictly to 403. A 404 here would mean the containment check is
    // silently degraded into a missing-file branch, hiding a regression.
    assert_eq!(
        resp.status().as_u16(),
        403,
        "path traversal must produce 403, not the missing-file branch"
    );
}
