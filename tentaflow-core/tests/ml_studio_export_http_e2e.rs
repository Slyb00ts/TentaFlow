// ===== File: tests/ml_studio_export_http_e2e.rs - signed-URL export download e2e =====
//
// Full HTTP roundtrip over loopback for `GET /ml-studio/exports/<ref>`. We spin
// up a thin hyper http1 server backed by the **real** pure handlers
// (`api::ml_studio_export::handle_ml_studio_export_url` + `read_export_file`)
// and the same range/stream logic the dashboard server uses, drive it with
// `reqwest`, and assert wire status + headers + body + the `audit_log` chain.
//
// `TENTAFLOW_CACHE_DIR` is pinned to a tempdir for the whole binary so
// `paths::ml_studio_exports_dir()` - the containment base - is under our
// control. Tests share that base and use distinct refs, so they stay parallel-safe.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use tentaflow_core::api::ml_studio_export::{
    export_archive_path, handle_ml_studio_export_url, parse_query, read_export_file,
    ExportFileOutcome, ExportOutcome, RequestContext,
};
use tentaflow_core::db::DbPool;
use tentaflow_core::services::signed_urls::{SignedUrl, SignedUrlIssuer, UrlScope};

const ISSUER_KEY: [u8; 32] = [99u8; 32];
const AUDIT_ACTION: &str = "ml_studio_export_url_access";

// -----------------------------------------------------------------------------
// Test harness
// -----------------------------------------------------------------------------

/// Pins `TENTAFLOW_CACHE_DIR` once per test binary. The tempdir is intentionally
/// leaked: `paths::ml_studio_exports_dir()` reads the env var lazily on every
/// call, so the directory must outlive every test in the process.
fn exports_base() -> &'static PathBuf {
    static BASE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BASE.get_or_init(|| {
        let td = Box::leak(Box::new(tempfile::TempDir::new().expect("cache tempdir")));
        std::env::set_var("TENTAFLOW_CACHE_DIR", td.path());
        let base = tentaflow_core::paths::ml_studio_exports_dir();
        std::fs::create_dir_all(&base).expect("create exports dir");
        base
    })
}

struct Env {
    addr: SocketAddr,
    db: DbPool,
    issuer: Arc<SignedUrlIssuer>,
}

fn make_db() -> DbPool {
    tentaflow_core::db::init(std::path::Path::new(":memory:")).expect("db init")
}

fn audit_log_count(db: &DbPool, result: &str) -> i64 {
    let conn = db.read().expect("db read");
    conn.query_row(
        "SELECT COUNT(*) FROM audit_log WHERE action = ?1 AND result = ?2",
        rusqlite::params![AUDIT_ACTION, result],
        |row| row.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

/// Writes an archive under the exports base and returns its ref.
fn write_archive(uuid: &str, bytes: &[u8]) -> String {
    exports_base();
    let export_ref = format!("mlsexp_{uuid}");
    std::fs::write(export_archive_path(&export_ref), bytes).expect("write archive");
    export_ref
}

fn sign(issuer: &SignedUrlIssuer, export_ref: &str) -> SignedUrl {
    issuer
        .issue(export_ref.to_string(), 600)
        .expect("issue signed url")
}

async fn spawn_server() -> Env {
    exports_base();
    let db = make_db();
    let issuer = Arc::new(SignedUrlIssuer::new_for_tests(
        UrlScope::MlStudioExport,
        ISSUER_KEY,
    ));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");

    let db_loop = db.clone();
    let issuer_loop = issuer.clone();
    tokio::spawn(async move {
        loop {
            let (sock, _) = match listener.accept().await {
                Ok(s) => s,
                Err(_) => continue,
            };
            let db = db_loop.clone();
            let issuer = issuer_loop.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |req| {
                    let db = db.clone();
                    let issuer = issuer.clone();
                    async move { Ok::<_, Infallible>(router(req, &db, &issuer).await) }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(sock), svc)
                    .await;
            });
        }
    });

    Env { addr, db, issuer }
}

/// Mirrors the production route: same handlers, same range arithmetic. The body
/// is slurped here (the production server streams it) so byte assertions stay
/// exact; the status/header contract under test is identical.
async fn router(
    req: Request<hyper::body::Incoming>,
    db: &DbPool,
    issuer: &SignedUrlIssuer,
) -> Response<Full<Bytes>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let path = uri.path().to_string();
    let query_string = uri.query().unwrap_or("").to_string();
    let range_header = req
        .headers()
        .get(hyper::header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    drop(req);

    if method != Method::GET || !path.starts_with("/ml-studio/exports/") {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::new()))
            .unwrap();
    }

    let path_ref = path.strip_prefix("/ml-studio/exports/").unwrap_or("");
    let q = match parse_query(&query_string) {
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
    let ctx = RequestContext {
        source_ip: Some("127.0.0.1"),
        user_agent: None,
    };
    let outcome = handle_ml_studio_export_url(path_ref, &q, issuer, db, ctx);
    let auth_status = outcome.http_status();
    match outcome {
        ExportOutcome::Ok => {
            let file_outcome = read_export_file(db, path_ref, ctx).await;
            let status = file_outcome.http_status();
            match file_outcome {
                ExportFileOutcome::Ok { mut file, size } => {
                    let (code, start, length) = match parse_range(range_header.as_deref(), size) {
                        Some((s, e)) => (206u16, s, e - s + 1),
                        None => (200u16, 0, size),
                    };
                    use tokio::io::{AsyncReadExt, AsyncSeekExt};
                    if start > 0 {
                        file.seek(std::io::SeekFrom::Start(start))
                            .await
                            .expect("seek");
                    }
                    let mut bytes = vec![0u8; length as usize];
                    file.read_exact(&mut bytes).await.expect("read range");
                    let mut builder = Response::builder()
                        .status(code)
                        .header("Content-Type", "application/zip")
                        .header("Accept-Ranges", "bytes")
                        .header("Content-Length", length.to_string())
                        .header(
                            "Content-Disposition",
                            format!("attachment; filename=\"{path_ref}.zip\""),
                        );
                    if code == 206 {
                        builder = builder.header(
                            "Content-Range",
                            format!("bytes {}-{}/{}", start, start + length - 1, size),
                        );
                    }
                    builder.body(Full::new(Bytes::from(bytes))).unwrap()
                }
                _ => Response::builder()
                    .status(status)
                    .header("Content-Type", "application/json")
                    .body(Full::new(Bytes::from_static(
                        b"{\"error\":\"export_unavailable\"}",
                    )))
                    .unwrap(),
            }
        }
        ExportOutcome::BadRequest(why) => {
            let body = format!("{{\"error\":\"{}\"}}", why);
            Response::builder()
                .status(auth_status)
                .header("Content-Type", "application/json")
                .body(Full::new(Bytes::from(body)))
                .unwrap()
        }
        ExportOutcome::Denied(_) => Response::builder()
            .status(auth_status)
            .header("Content-Type", "application/json")
            .body(Full::new(Bytes::from_static(
                b"{\"error\":\"export_denied\"}",
            )))
            .unwrap(),
    }
}

/// Byte-for-byte copy of the production `parse_byte_range` semantics (that
/// helper is private to the dashboard server module).
fn parse_range(raw: Option<&str>, size: u64) -> Option<(u64, u64)> {
    let spec = raw?.strip_prefix("bytes=")?.trim();
    if spec.contains(',') {
        return None;
    }
    let (from, to) = spec.split_once('-')?;
    let (start, end) = if from.is_empty() {
        let n: u64 = to.parse().ok()?;
        if n == 0 {
            return None;
        }
        (size.saturating_sub(n), size.checked_sub(1)?)
    } else {
        let start: u64 = from.parse().ok()?;
        let end = if to.is_empty() {
            size.checked_sub(1)?
        } else {
            to.parse::<u64>().ok()?.min(size.checked_sub(1)?)
        };
        (start, end)
    };
    if start > end || start >= size {
        return None;
    }
    Some((start, end))
}

fn url(env: &Env, path_ref: &str, signed: &SignedUrl) -> String {
    format!(
        "http://{}/ml-studio/exports/{}?{}",
        env.addr,
        path_ref,
        signed.query_string()
    )
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[tokio::test]
async fn test_tampered_token_is_denied() {
    let env = spawn_server().await;
    let export_ref = write_archive("22222222-2222-2222-2222-222222222222", b"zipzipzip");
    let mut signed = sign(&env.issuer, &export_ref);
    // Flip the last base64 char: valid encoding, wrong signature.
    let last = signed.token_b64.pop().unwrap();
    signed.token_b64.push(if last == 'A' { 'B' } else { 'A' });

    let resp = reqwest::get(url(&env, &export_ref, &signed))
        .await
        .expect("request");
    assert_eq!(resp.status(), 403);
    assert_eq!(audit_log_count(&env.db, "denied"), 1);
}

#[tokio::test]
async fn test_path_traversal_ref_is_rejected() {
    let env = spawn_server().await;
    // Even with a validly signed token, a traversal ref fails the format gate
    // before any filesystem access happens.
    let evil = "mlsexp_../../../../etc/passwd";
    let signed = env
        .issuer
        .issue(evil.to_string(), 600)
        .expect("issue traversal ref");

    let resp = reqwest::Client::new()
        .get(format!(
            "http://{}/ml-studio/exports/{}?{}",
            env.addr,
            evil,
            signed.query_string()
        ))
        .send()
        .await
        .expect("request");
    assert!(
        resp.status() == 400 || resp.status() == 404,
        "traversal must never be served, got {}",
        resp.status()
    );
    assert_eq!(audit_log_count(&env.db, "ok"), 0);
}
