// =============================================================================
// File: api/request_log/mod.rs - every request to the HTTP addresses of the node
//
// Who asked, when, from where, for what, how it ended and how long it took: the
// API (`/v1`), TentaBus and the addresses of the console that are not its own
// files. What was asked and answered is not kept, and an address is written as
// `route::written` says, without secrets. The S3 store has a log of its own
// (`s3::access_log`).
//
// The node writes to its file (`file.rs`). When a PostgreSQL database is chosen
// (`settings.rs`), the requests are moved there from the file every few seconds
// (`pg.rs`); while the database is away they wait in the file.
// =============================================================================

pub mod file;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod pg;
pub mod plan;
pub mod route;
pub mod settings;
#[cfg(test)]
mod tests;

use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Instant;

use hyper::body::{Body, Bytes, Frame, SizeHint};
use hyper::{Request, Response};
use parking_lot::Mutex;

use super::AnswerBody;
use crate::db::DbPool;
use file::RequestFile;
use settings::Settings;

/// The client left before the server had an answer.
const LEFT: u16 = 499;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub time_ms: i64,
    pub id: String,
    pub method: String,
    pub route: String,
    pub path: String,
    pub status: u16,
    pub duration_ms: i64,
    pub ip: Option<String>,
    /// The person, or the owner of the key.
    pub user_id: Option<String>,
    pub key_name: Option<String>,
}

/// A request and the node it came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub row: Row,
    pub node_id: String,
}

#[derive(Debug, thiserror::Error)]
#[error("there are too many requests to look through at once: choose a shorter time")]
pub struct TooLong;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// ---- taking a request down ----------------------------------------------------

#[derive(Debug, Default)]
struct Sender {
    user_id: Option<String>,
    key_name: Option<String>,
}

tokio::task_local! {
    static SENDER: Arc<Mutex<Sender>>;
}

/// A person of the console sent the request that is being served.
pub fn sent_by_person(user_id: &str) {
    let _ = SENDER.try_with(|sender| sender.lock().user_id = Some(user_id.to_string()));
}

/// The request that is being served came with an API key, one that opens
/// nothing any more included.
pub fn sent_with_key(key: &crate::db::models::DbApiKey) {
    let owner = key.subject_id.clone().filter(|_| key.key_type == "user");
    let _ = SENDER.try_with(|sender| {
        *sender.lock() = Sender {
            user_id: owner,
            key_name: Some(key.name.clone()),
        };
    });
}

/// A request that is being served. It is written down when it is dropped: the
/// answer was sent whole, or the client left.
pub struct Entry {
    log: Arc<RequestLog>,
    time_ms: i64,
    began: Instant,
    method: String,
    route: route::Route,
    status: u16,
    ip: Option<String>,
    sender: Arc<Mutex<Sender>>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        let sender = std::mem::take(&mut *self.sender.lock());
        self.log.file.put(Row {
            time_ms: self.time_ms,
            id: uuid::Uuid::new_v4().to_string(),
            method: std::mem::take(&mut self.method),
            route: std::mem::take(&mut self.route.route),
            path: std::mem::take(&mut self.route.path),
            status: self.status,
            duration_ms: self.began.elapsed().as_millis() as i64,
            ip: self.ip.take(),
            user_id: sender.user_id,
            key_name: sender.key_name,
        });
    }
}

/// `None` for a file of the console, and where or while requests are not kept.
pub fn begin<B>(req: &Request<B>, ip: &str) -> Option<Entry> {
    begin_in(LOG.get()?, req, ip)
}

fn begin_in<B>(log: &Arc<RequestLog>, req: &Request<B>, ip: &str) -> Option<Entry> {
    let method = req.method().as_str();
    let route = route::written(method, req.uri().path())?;
    log.is_kept.is_on().then(|| Entry {
        route,
        log: log.clone(),
        time_ms: now_ms(),
        began: Instant::now(),
        method: method.to_string(),
        status: LEFT,
        ip: Some(ip.to_string()).filter(|ip| !ip.is_empty()),
        sender: Arc::default(),
    })
}

/// Serves the request of `entry`, which ends with the last byte of the answer.
pub async fn recorded<E>(
    entry: Option<Entry>,
    served: impl std::future::Future<Output = Result<Response<AnswerBody>, E>>,
) -> Result<Response<AnswerBody>, E> {
    let Some(mut entry) = entry else {
        return served.await;
    };
    let answer = SENDER.scope(entry.sender.clone(), served).await?;
    entry.status = answer.status().as_u16();
    Ok(answer.map(|body| {
        AnswerBody::new(Recorded {
            body,
            _entry: entry,
        })
    }))
}

/// The body of an answer, with the entry that ends with it.
struct Recorded {
    body: AnswerBody,
    _entry: Entry,
}

impl Body for Recorded {
    type Data = Bytes;
    type Error = <AnswerBody as Body>::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

// ---- keeping the requests -----------------------------------------------------

static LOG: OnceLock<Arc<RequestLog>> = OnceLock::new();

pub struct RequestLog {
    pub file: RequestFile,
    db: DbPool,
    is_kept: crate::audit::data::Switch,
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub database: pg::Database,
}

/// The log of this node, once [`start`] has run.
pub fn log() -> Option<&'static Arc<RequestLog>> {
    LOG.get()
}

/// Starts to take requests down.
pub fn start(
    db: &DbPool,
    node_id: &str,
    cipher: Option<Arc<crate::crypto::SettingsCipher>>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let path = crate::paths::data_dir().join(file::FILE_NAME);
    let log = match RequestLog::open(db, path, node_id, cipher) {
        Ok(log) => LOG.get_or_init(|| Arc::new(log)),
        Err(e) => return tracing::error!("requests to the API are not written down: {e:#}"),
    };
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    tokio::spawn(log.clone().move_on(shutdown));
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let _ = (log, shutdown);
}

/// Has the last requests written before the process ends.
pub fn flush() {
    if let Some(log) = log() {
        log.file.flush();
    }
}

impl RequestLog {
    #[cfg_attr(any(target_os = "ios", target_os = "android"), allow(unused_variables))]
    fn open(
        db: &DbPool,
        path: std::path::PathBuf,
        node_id: &str,
        cipher: Option<Arc<crate::crypto::SettingsCipher>>,
    ) -> anyhow::Result<Self> {
        let settings = db.clone();
        let cutoff_ms = move || match Settings::load(&settings) {
            Ok(settings) => Some(settings.cutoff_ms(now_ms())),
            Err(e) => {
                tracing::warn!("for how long requests are kept was not read: {e:#}");
                None
            }
        };
        Ok(Self {
            file: RequestFile::open(path, cutoff_ms)?,
            db: db.clone(),
            is_kept: crate::audit::data::Switch::new(db.clone()),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            database: pg::Database::new(
                Arc::new(crate::metrics::traffic::ship::BridgeSource {
                    pool: db.clone(),
                    cipher,
                }),
                node_id.to_string(),
            ),
        })
    }

    pub fn settings(&self) -> anyhow::Result<Settings> {
        Settings::load(&self.db)
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod moving {
    use std::sync::Arc;
    use std::time::Duration;

    use super::{now_ms, RequestLog};
    use tokio::time::Instant;

    const EVERY: Duration = Duration::from_secs(2);
    const BATCH: usize = 2_000;
    const CLEANS: Duration = Duration::from_secs(3600);
    const CLEANS_AT_ONCE: i64 = 5_000;

    impl RequestLog {
        /// Moves the requests from the file to the database, while one is chosen.
        pub(super) async fn move_on(
            self: Arc<Self>,
            mut shutdown: tokio::sync::watch::Receiver<bool>,
        ) {
            let mut clean_at = Instant::now();
            let mut works = true;
            loop {
                tokio::select! {
                    _ = shutdown.changed() => return,
                    () = tokio::time::sleep(EVERY) => {}
                }
                let done = self.round(&mut clean_at).await;
                // Once, not every two seconds for as long as the database is away.
                if let (Err(e), true) = (&done, works) {
                    tracing::warn!("the database of the requests to the API: {e:#}");
                }
                works = done.is_ok();
            }
        }

        async fn round(self: &Arc<Self>, clean_at: &mut Instant) -> anyhow::Result<()> {
            let log = self.clone();
            let settings = tokio::task::spawn_blocking(move || log.settings()).await??;
            if let Some(database) = settings.goes_to() {
                loop {
                    let log = self.clone();
                    let rows =
                        tokio::task::spawn_blocking(move || log.file.oldest(BATCH)).await??;
                    if rows.is_empty() {
                        break;
                    }
                    let last = rows.len() < BATCH;
                    self.database.put(database, &rows).await?;
                    let log = self.clone();
                    tokio::task::spawn_blocking(move || log.file.moved(&rows)).await??;
                    if last {
                        break;
                    }
                }
            }
            let Some(database) = &settings.database else {
                return Ok(());
            };
            if Instant::now() >= *clean_at {
                *clean_at = Instant::now() + CLEANS;
                let cutoff = settings.cutoff_ms(now_ms());
                while self
                    .database
                    .clean(database, cutoff, CLEANS_AT_ONCE)
                    .await?
                {}
            }
            Ok(())
        }
    }
}
