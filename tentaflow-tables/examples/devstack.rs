//! Runs the programs of "Tabele i zapytania" over a store of its own, to try
//! them without TentaFlow. Linux with Docker 28 or newer.
//!
//! ```text
//! cargo run --example devstack -- <project> <directory>
//! ```
//!
//! Then one command a line on the standard input:
//!
//! ```text
//! status | copy | copies | restore <copy> | take <schema> <table> | leave-newer
//! read <file of the bucket> | sql <user> <statement> | raw <user> <statement> | schema <name>
//! grant <user> | revoke <user> | store off|on | wait | sleep <seconds> | leave | stop
//! ```
//!
//! `wait` until everything works; `leave` ends and keeps the containers.
//! `grant` lets a person do everything a query may do, `revoke` takes it back;
//! nobody has it at the start. `raw` asks Trino without weighing the person
//! first, so what refuses is the answer Trino got from us. `DEVSTACK_QUERIES`
//! names another image of Trino, to see what happens when a new version does
//! not start.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use parking_lot::RwLock;
use tentaflow_s3::store::engine::GetParams;
use tentaflow_s3::store::{Engine, EngineConfig};
use tentaflow_s3::{Principal, StaticPlatform};
use tentaflow_tables::runs::{self, Limits, Piece};
use tentaflow_tables::secrets::{Secrets, StoreKey, StoreKeys};
use tentaflow_tables::service::{self, Config, Service, Store};
use tentaflow_tables::stack::{Images, Memory};
use tentaflow_tables::trino::{new_numbers, Asker};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

const BUCKET: &str = "tables";
const OWNER: &str = "tables-owner";

fn secrets(file: &std::path::Path) -> Secrets {
    if let Ok(text) = std::fs::read_to_string(file) {
        return serde_json::from_str(&text).expect("secrets");
    }
    let key = |name: &str| {
        let mut raw = [0u8; 20];
        getrandom::fill(&mut raw).expect("random");
        StoreKey {
            id: format!("DEV{name}"),
            secret: hex::encode(raw),
        }
    };
    let new = Secrets::new(StoreKeys {
        catalog: key("CATALOG"),
        queries: key("QUERIES"),
        jobs: key("JOBS"),
    })
    .expect("secrets");
    std::fs::write(file, serde_json::to_string(&new).expect("json")).expect("write");
    new
}

async fn ask(service: &Service, may: impl Fn() -> bool, user: &str, sql: &str) {
    let began = Instant::now();
    let (run, trace) = new_numbers().expect("numbers");
    let who = Asker {
        user: user.into(),
        run,
        trace,
    };
    let limits = Limits {
        rows: 100_000,
        time: Duration::from_secs(3600),
    };
    let (to, mut from) = mpsc::channel(4);
    let show = async {
        let mut shown = 0;
        while let Some(piece) = from.recv().await {
            let Piece::Rows(rows) = piece else {
                continue;
            };
            for row in rows {
                shown += 1;
                if shown <= 10 {
                    println!("  {}", serde_json::to_string(&row).expect("json"));
                }
            }
        }
    };
    let asked = async {
        let told = runs::run(&service.trino, &who, sql, &limits, may, &to).await;
        drop(to);
        told
    };
    let (told, ()) = tokio::join!(asked, show);
    println!(
        "{told:?} after {:.2?}, trace {}",
        began.elapsed(),
        who.trace
    );
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter("info,s3s=warn")
        .with_writer(std::io::stderr)
        .init();
    let mut args = std::env::args().skip(1);
    let project = args.next().expect("project");
    let dir = PathBuf::from(args.next().expect("directory"));
    let volume = dir.join("volume");
    std::fs::create_dir_all(&volume).expect("directory");
    let secrets = secrets(&dir.join("secrets.json"));
    let s = &secrets.store;
    let keys = [&s.catalog, &s.queries, &s.jobs].map(|k| (k.id.clone(), k.secret.clone()));
    let registry = volume.join(".tfs3").join("registry.json");
    let platform = StaticPlatform::new(keys, Some(registry)).expect("platform");
    let engine = Engine::open(EngineConfig::new(&volume), Arc::new(platform)).expect("engine");
    let owner = Principal {
        owner_id: OWNER.into(),
        ..Default::default()
    };
    if engine.head_bucket(BUCKET).await.is_err() {
        let made = engine.create_bucket(BUCKET, &owner, false).await;
        made.expect("bucket");
    }
    let store = Store {
        service: tentaflow_s3::service::s3_service(engine.clone()),
        engine: engine.clone(),
    };
    let mut images = Images::current();
    if let Ok(other) = std::env::var("DEVSTACK_QUERIES") {
        images.queries = other;
    }
    let there = Arc::new(AtomicBool::new(true));
    let granted: Arc<RwLock<HashSet<String>>> = Arc::default();
    let config = Config {
        project,
        data: dir.join("data"),
        memory: Memory::default(),
        images,
        bucket: BUCKET.into(),
        owner: OWNER.into(),
        keep_copies: 3,
        store: {
            let there = there.clone();
            Arc::new(move || there.load(Ordering::Relaxed).then(|| store.clone()))
        },
        rights: {
            let granted = granted.clone();
            Arc::new(move |q| {
                let user = &q.context.identity.user;
                let yes = granted.read().contains(user) && q.action.needs().is_some();
                tracing::info!("{user} {}: {yes}", q.action.operation);
                yes
            })
        },
    };
    let service = Arc::new(service::start(config, secrets, None).expect("start"));
    let mut changes = service.changes();
    let began = Instant::now();
    tokio::spawn(async move {
        while changes.changed().await.is_ok() {
            let now = changes.borrow_and_update().clone();
            println!("[{:.1?}] {now:?}", began.elapsed());
        }
    });
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let (command, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        match command {
            "status" => println!("{:?}", service.status()),
            "copy" => println!("{:?}", service.copy_now().await),
            "copies" => println!("{:?}", service.copies().await),
            "restore" => {
                let done = service.restore(rest.to_string()).await;
                println!("{done:?} {:?}", service.status().newer);
            }
            "take" => {
                let (schema, table) = rest.split_once(' ').expect("schema and table");
                let done = service.take_newer(schema.into(), table.into()).await;
                println!("{done:?} {:?}", service.status().newer);
            }
            "leave-newer" => println!("{:?}", service.leave_newer().await),
            "read" => {
                let got = engine.get_object(BUCKET, rest, GetParams::default()).await;
                let mut body = got.expect("no such file").body.expect("body");
                while let Some(part) = body.next().await {
                    print!("{}", String::from_utf8_lossy(&part.expect("part")));
                }
                println!();
            }
            "wait" => {
                let mut changes = service.changes();
                let _ = changes.wait_for(|s| s.works).await;
            }
            "schema" => println!("{:?}", service.catalog.add_schema(rest).await),
            "sql" | "raw" => {
                let (user, sql) = rest.split_once(' ').unwrap_or((rest, "SELECT 1"));
                let (user, sql) = (user.to_string(), sql.to_string());
                let (service, granted) = (service.clone(), granted.clone());
                let raw = command == "raw";
                // Beside the next commands: a right is taken away meanwhile.
                tokio::spawn(async move {
                    let may = || raw || granted.read().contains(&user);
                    ask(&service, may, &user, &sql).await
                });
            }
            "grant" => {
                granted.write().insert(rest.to_string());
            }
            "revoke" => {
                granted.write().remove(rest);
            }
            "store" => there.store(rest == "on", Ordering::Relaxed),
            "sleep" => {
                let secs = rest.parse().expect("seconds");
                tokio::time::sleep(Duration::from_secs_f64(secs)).await;
            }
            "leave" | "stop" => {
                service.end(command == "stop");
                println!("{:?}", service.ended().await);
                return;
            }
            "" => {}
            other => println!("unknown command {other}"),
        }
    }
}
