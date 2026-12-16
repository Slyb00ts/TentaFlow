//! Development and measurement server.
//!
//! ```text
//! cargo run --example devserver -- --volume /tmp/s3vol --bind 127.0.0.1:9000 \
//!     --key AK:SK [--tls-cert cert.pem --tls-key key.pem]
//!     [--durability strict|relaxed] [--provider ring|aws-lc] [--threads N]
//!     [--plain-bind 127.0.0.1:9001] [--sweep-interval-secs N] [--sweep-min-age-secs N]
//!     [--bucket-quota NAME=BYTES] [--block-public-access on|off] [--sts on|off]
//!     [--sts-max-session-secs N]
//! ```
//!
//! `--block-public-access off` lets bucket policies open buckets to everyone
//! (the conformance suites need it; the product default is on).
//!
//! `--plain-bind` adds a second, plain-HTTP listener on the same engine (the
//! S3 gates use it: over HTTP the SDKs send signed aws-chunked bodies, a code
//! path TLS clients never take).

use std::path::PathBuf;
use std::sync::Arc;

use tentaflow_s3::server::{self, ServerOptions, TlsProvider};
use tentaflow_s3::store::quota::QuotaLimits;
use tentaflow_s3::store::volume::Durability;
use tentaflow_s3::store::{Engine, EngineConfig};
use tentaflow_s3::StaticPlatform;

struct Args {
    volume: PathBuf,
    bind: String,
    keys: Vec<(String, String)>,
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
    durability: Durability,
    provider: String,
    threads: Option<usize>,
    plain_bind: Option<String>,
    sweep_interval: std::time::Duration,
    sweep_min_age: std::time::Duration,
    quotas: Vec<(String, u64)>,
    security: tentaflow_s3::SecuritySettings,
}

fn parse() -> Args {
    let mut a = Args {
        volume: PathBuf::from("/tmp/tfs3-vol"),
        bind: "127.0.0.1:9000".into(),
        keys: Vec::new(),
        cert: None,
        key: None,
        durability: Durability::Strict,
        provider: "ring".into(),
        threads: None,
        plain_bind: None,
        sweep_interval: std::time::Duration::from_secs(3600),
        sweep_min_age: std::time::Duration::from_secs(24 * 3600),
        quotas: Vec::new(),
        security: Default::default(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut val = || it.next().unwrap_or_else(|| panic!("{flag} needs a value"));
        match flag.as_str() {
            "--volume" => a.volume = val().into(),
            "--bind" => a.bind = val(),
            "--key" => {
                let v = val();
                let (ak, sk) = v.split_once(':').expect("--key AK:SK");
                a.keys.push((ak.into(), sk.into()));
            }
            "--tls-cert" => a.cert = Some(val().into()),
            "--tls-key" => a.key = Some(val().into()),
            "--durability" => {
                a.durability = match val().as_str() {
                    "relaxed" => Durability::Relaxed,
                    _ => Durability::Strict,
                }
            }
            "--provider" => a.provider = val(),
            "--threads" => a.threads = Some(val().parse().expect("--threads N")),
            "--plain-bind" => a.plain_bind = Some(val()),
            "--sweep-interval-secs" => {
                a.sweep_interval =
                    std::time::Duration::from_secs(val().parse().expect("--sweep-interval-secs N"))
            }
            "--sweep-min-age-secs" => {
                a.sweep_min_age =
                    std::time::Duration::from_secs(val().parse().expect("--sweep-min-age-secs N"))
            }
            "--bucket-quota" => {
                let v = val();
                let (b, n) = v.split_once('=').expect("--bucket-quota NAME=BYTES");
                a.quotas
                    .push((b.into(), n.parse().expect("--bucket-quota NAME=BYTES")));
            }
            "--block-public-access" => a.security.block_public_access = on_off(&val()),
            "--sts" => a.security.sts_enabled = on_off(&val()),
            "--sts-max-session-secs" => {
                a.security.sts_max_session_secs = val().parse().expect("--sts-max-session-secs N")
            }
            other => panic!("unknown flag {other}"),
        }
    }
    if a.keys.is_empty() {
        a.keys
            .push(("tfs3-dev".into(), "tfs3-dev-secret-key".into()));
    }
    a
}

fn on_off(v: &str) -> bool {
    match v {
        "on" => true,
        "off" => false,
        other => panic!("expected on or off, got {other}"),
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args = parse();
    let mut rt = tokio::runtime::Builder::new_multi_thread();
    rt.enable_all();
    if let Some(n) = args.threads {
        rt.worker_threads(n);
    }
    rt.build().expect("runtime").block_on(run(args));
}

async fn run(args: Args) {
    std::fs::create_dir_all(&args.volume).expect("volume dir");
    let mut platform = StaticPlatform::new(
        args.keys.clone(),
        Some(args.volume.join(".tfs3").join("registry.json")),
    )
    .expect("platform");
    args.security.validate().expect("security settings");
    platform = platform.with_security(args.security);
    for (b, bytes) in &args.quotas {
        platform = platform.with_bucket_quota(
            b,
            QuotaLimits {
                bytes: Some(*bytes),
                objects: None,
            },
        );
    }
    let platform = Arc::new(platform);
    let mut cfg = EngineConfig::new(&args.volume);
    cfg.durability = args.durability;
    let engine = Engine::open(cfg, platform).expect("engine");
    engine.spawn_sweeper(args.sweep_interval, args.sweep_min_age);
    let service = tentaflow_s3::service::s3_service(engine.clone());

    let provider = match args.provider.as_str() {
        "ring" => TlsProvider::Ring,
        #[cfg(feature = "bench-aws-lc")]
        "aws-lc" => TlsProvider::AwsLc,
        other => panic!("unsupported provider {other}"),
    };
    let tls = match (&args.cert, &args.key) {
        (Some(c), Some(k)) => Some(server::tls_config(c, k, provider).expect("tls config")),
        _ => None,
    };
    let listener = tokio::net::TcpListener::bind(&args.bind)
        .await
        .expect("bind");
    tracing::info!(
        bind = %args.bind,
        tls = tls.is_some(),
        provider = %args.provider,
        durability = ?args.durability,
        "tentaflow-s3 dev server listening"
    );
    let (_tx, rx) = tokio::sync::watch::channel(false);
    if let Some(plain) = &args.plain_bind {
        let listener = tokio::net::TcpListener::bind(plain)
            .await
            .expect("bind plain");
        tracing::info!(bind = %plain, "plain HTTP listener on the same engine");
        let (service, engine, rx) = (service.clone(), engine.clone(), rx.clone());
        tokio::spawn(async move {
            server::serve(listener, service, engine, ServerOptions::default(), rx)
                .await
                .expect("serve plain")
        });
    }
    server::serve(
        listener,
        service,
        engine,
        ServerOptions {
            tls,
            ..Default::default()
        },
        rx,
    )
    .await
    .expect("serve");
}
