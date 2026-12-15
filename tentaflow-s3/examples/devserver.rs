//! Development and measurement server.
//!
//! ```text
//! cargo run --example devserver -- --volume /tmp/s3vol --bind 127.0.0.1:9000 \
//!     --key AK:SK [--tls-cert cert.pem --tls-key key.pem] [--mode spike|engine]
//!     [--durability strict|relaxed] [--provider ring|aws-lc] [--threads N]
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use s3s::service::S3ServiceBuilder;
use tentaflow_s3::server::{self, ServerOptions, TlsProvider};
use tentaflow_s3::store::volume::{Durability, Volume};
use tentaflow_s3::store::{Engine, EngineConfig};
use tentaflow_s3::StaticPlatform;

struct Args {
    volume: PathBuf,
    bind: String,
    keys: Vec<(String, String)>,
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
    mode: String,
    durability: Durability,
    provider: String,
    threads: Option<usize>,
}

fn parse() -> Args {
    let mut a = Args {
        volume: PathBuf::from("/tmp/tfs3-vol"),
        bind: "127.0.0.1:9000".into(),
        keys: Vec::new(),
        cert: None,
        key: None,
        mode: "engine".into(),
        durability: Durability::Strict,
        provider: "ring".into(),
        threads: None,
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
            "--mode" => a.mode = val(),
            "--durability" => {
                a.durability = match val().as_str() {
                    "relaxed" => Durability::Relaxed,
                    _ => Durability::Strict,
                }
            }
            "--provider" => a.provider = val(),
            "--threads" => a.threads = Some(val().parse().expect("--threads N")),
            other => panic!("unknown flag {other}"),
        }
    }
    if a.keys.is_empty() {
        a.keys
            .push(("tfs3-dev".into(), "tfs3-dev-secret-key".into()));
    }
    a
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
    let platform = Arc::new(
        StaticPlatform::new(
            args.keys.clone(),
            Some(args.volume.join(".tfs3").join("registry.json")),
        )
        .expect("platform"),
    );
    let mut b = match args.mode.as_str() {
        "spike" => {
            let vol = Volume::open(&args.volume, args.durability, None).expect("volume");
            S3ServiceBuilder::new(tentaflow_s3::spike::FlatS3::new(vol))
        }
        "engine" => {
            let mut cfg = EngineConfig::new(&args.volume);
            cfg.durability = args.durability;
            let engine = Engine::open(cfg, platform.clone()).expect("engine");
            S3ServiceBuilder::new(tentaflow_s3::service::S3Engine::new(engine))
        }
        other => panic!("unknown mode {other}"),
    };
    b.set_config(Arc::new(s3s::config::StaticConfigProvider::new(Arc::new(
        tentaflow_s3::service::s3_config(),
    ))));
    b.set_auth(tentaflow_s3::auth::PlatformAuth::new(platform.clone()));
    b.set_access(tentaflow_s3::access::PlatformAccess::new(platform.clone()));
    let service = b.build();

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
        mode = %args.mode,
        durability = ?args.durability,
        "tentaflow-s3 dev server listening"
    );
    let (_tx, rx) = tokio::sync::watch::channel(false);
    server::serve(
        listener,
        service,
        ServerOptions {
            tls,
            ..Default::default()
        },
        rx,
    )
    .await
    .expect("serve");
}
