// =============================================================================
// File: service.rs - keeps the programs running and says how they are.
//
//       One task owns the containers. It brings them up in order (the store
//       and `gate.rs` have to answer before the catalog and Trino ask), looks
//       after them, and starts again whatever somebody or something stopped.
//       Copies and restores go through the same task, so nothing is started
//       while a list of tables is being replaced.
//
//       When TentaFlow stops, the containers stay: they refuse everything
//       without it, and are there at once when it comes back.
// =============================================================================

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures::{Stream, StreamExt as _};
use tentaflow_s3::forward::S3Service;
use tentaflow_s3::server::{self, ServerOptions};
use tentaflow_s3::store::Engine;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::catalog::{self, Catalog, Place, Table};
use crate::copies::{Bucket, Copy, Newer};
use crate::decide::{Rights, CATALOG};
use crate::door::{Alive, Door, Listening};
use crate::gate::Gate;
use crate::issuer::{Issuer, OURSELVES};
use crate::jobs::{self, Append, Ended};
use crate::secrets::Secrets;
use crate::stack::{said, Images, Memory, Stack, ALWAYS};
use crate::trino::{self, Asker, Trino};
use crate::trouble::{Because, Trouble};

const GATE_PORT: u16 = 8080;
const STORE_PORT: u16 = 9000;
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How long a program may take to answer after its container started.
const ANSWERS_WITHIN: Duration = Duration::from_secs(180);
/// Looks in a row without an answer after which a program is started anew.
const SILENT_LOOKS: u32 = 6;
const FIRST_WAIT: Duration = Duration::from_secs(2);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const STORE_OFF: &str = "store_off";
const DAY_MS: i64 = 24 * 3600 * 1000;
/// The versions of the programs that worked here last, beside the database.
const INSTALLED: &str = "installed.json";
/// It is there from the moment the list is put back from a copy until
/// somebody decided about every table with newer changes.
const PUT_BACK: &str = "put-back";
/// A file of several GB on a slow disk; and a job that hangs ends some time.
const JOB_WITHIN: Duration = Duration::from_secs(6 * 3600);

/// The store as long as it serves on this node.
#[derive(Clone)]
pub struct Store {
    pub engine: Arc<Engine>,
    pub service: S3Service,
}

pub struct Config {
    /// Names the containers and their directory in memory.
    pub project: String,
    /// Where the catalog's database is.
    pub data: PathBuf,
    pub memory: Memory,
    pub images: Images,
    /// The bucket of the tables and its owner in the store.
    pub bucket: String,
    pub owner: String,
    pub keep_copies: usize,
    pub store: Arc<dyn Fn() -> Option<Store> + Send + Sync>,
    pub rights: Rights,
}

impl Config {
    fn bucket(&self, store: &Store) -> Bucket {
        Bucket {
            engine: store.engine.clone(),
            name: self.bucket.clone(),
            owner: self.owner.clone(),
        }
    }
}

/// What is being started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Images,
    Database,
    Catalog,
    Queries,
    Restore,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub works: bool,
    /// Why it does not work, or did not at the last try.
    pub trouble: Option<Trouble>,
    pub step: Option<Step>,
    /// The programs of this version did not start and the earlier ones work.
    pub kept_earlier: Option<Trouble>,
    /// The list of tables is empty, but there are copies of one.
    pub list_lost: bool,
    pub last_copy: Option<Copy>,
    /// Why the last daily copy was not made.
    pub copy_trouble: Option<Trouble>,
    /// Why the list was not put back from a copy.
    pub restore_trouble: Option<Trouble>,
    /// After it was: the tables whose files know more than the list.
    pub newer: Vec<Newer>,
}

enum Order {
    Copy(oneshot::Sender<Result<Copy, Trouble>>),
    Words(oneshot::Sender<Result<(), Trouble>>),
    Restore(String, oneshot::Sender<Result<(), Trouble>>),
    Take(String, String, oneshot::Sender<Result<(), Trouble>>),
    Leave(oneshot::Sender<Result<(), Trouble>>),
    /// The programs as they were brought up, for a job.
    Job(oneshot::Sender<Result<(Images, String), Trouble>>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Not,
    /// The containers stay.
    Leave,
    Remove,
}

/// The programs of one installation, from `start` to `stop`.
pub struct Service {
    config: Arc<Config>,
    status: watch::Receiver<Status>,
    orders: mpsc::Sender<Order>,
    end: watch::Sender<End>,
    /// How it ended, once it did.
    over: watch::Receiver<Option<Result<(), Trouble>>>,
    pub trino: Arc<Trino>,
    pub catalog: Arc<Catalog>,
    /// Held while a job runs: one at a time, and no list is put back meanwhile.
    job: Arc<tokio::sync::Mutex<()>>,
    secrets: Arc<Secrets>,
}

/// `before`: the service whose place this one takes; it ends first.
pub fn start(
    config: Config,
    secrets: Secrets,
    before: Option<Arc<Service>>,
) -> anyhow::Result<Service> {
    let stack = Stack::new(&config.project, config.data.clone(), config.memory);
    let door = Door::new(stack.socket());
    let issuer = Arc::new(Issuer::new(&secrets)?);
    let trino = Arc::new(Trino::new(door.clone(), issuer.clone(), &secrets)?);
    let (tell, status) = watch::channel(Status::default());
    let (orders, asked) = mpsc::channel(8);
    let (end, ended) = watch::channel(End::Not);
    let catalog = Arc::new(Catalog::new(door.clone(), issuer.clone()));
    let secrets = Arc::new(secrets);
    let config = Arc::new(config);
    let job = Arc::new(tokio::sync::Mutex::new(()));
    let keeper = Keeper {
        gate: Arc::new(Gate {
            secrets: secrets.clone(),
            issuer,
            rights: config.rights.clone(),
        }),
        catalog: catalog.clone(),
        trino: trino.clone(),
        config: config.clone(),
        secrets: secrets.clone(),
        stack,
        door,
        tell,
        job: job.clone(),
    };
    let (tell_over, over) = watch::channel(None);
    tokio::spawn(async move {
        if let Some(before) = before {
            before.end(false);
            if let Err(t) = before.ended().await {
                tracing::warn!("tables: the end of the service before: {t}");
            }
        }
        let how = keeper.keep(asked, ended).await;
        tell_over.send_replace(Some(how));
    });
    Ok(Service {
        config,
        status,
        orders,
        end,
        over,
        trino,
        catalog,
        job,
        secrets,
    })
}

impl Service {
    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    /// What the programs were started with.
    pub fn memory(&self) -> Memory {
        self.config.memory
    }

    /// Ends with the next change of the status.
    pub fn changes(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }

    pub async fn copy_now(&self) -> Result<Copy, Trouble> {
        self.order(Order::Copy).await
    }

    /// Writes the list of tables in words as the catalog has it now. A copy
    /// writes it too, once a day; a table made since then is not in it.
    pub async fn write_words(&self) -> Result<(), Trouble> {
        self.order(Order::Words).await
    }

    /// The copies of the list, the newest first; also while the programs do
    /// not work.
    pub async fn copies(&self) -> Result<Vec<Copy>, Trouble> {
        let store = (self.config.store)().ok_or_else(|| Trouble::new(STORE_OFF, ""))?;
        self.config.bucket(&store).copies().await
    }

    /// Puts the list of tables back from a copy. The status then has the
    /// tables whose files know more than it.
    pub async fn restore(&self, copy: String) -> Result<(), Trouble> {
        self.order(|reply| Order::Restore(copy, reply)).await
    }

    /// Makes a table of [`Status::newer`] show its last state in the store.
    pub async fn take_newer(&self, schema: String, table: String) -> Result<(), Trouble> {
        self.order(|reply| Order::Take(schema, table, reply)).await
    }

    /// Leaves the tables as the list shows them.
    pub async fn leave_newer(&self) -> Result<(), Trouble> {
        self.order(Order::Leave).await
    }

    /// Adds the rows of a file to a table with Spark, one file at a time. The
    /// file comes whole beside the database of the list before Spark starts,
    /// and goes with the job.
    pub async fn append<S, E>(&self, append: &Append, file: S) -> Result<Ended, Trouble>
    where
        S: Stream<Item = Result<Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        let status = self.status();
        if !status.works {
            return Err(status
                .trouble
                .unwrap_or_else(|| Trouble::new("starting", "")));
        }
        let Ok(_one) = self.job.clone().try_lock_owned() else {
            return Err(Trouble::new("job_busy", ""));
        };
        let stack = Stack::new(
            &self.config.project,
            self.config.data.clone(),
            self.config.memory,
        );
        let (id, _) = trino::new_numbers().because("files")?;
        let staged = stack.stage(&id).because("files")?;
        let into = stack.create_in(&staged, &append.file_name());
        let into = tokio::fs::File::from_std(into.because("files")?);
        stage(file, into).await?;
        let (images, settings) = self.order(Order::Job).await?;
        let run = stack.job(&images, &settings, &append.args(&id));
        let (code, out, err) = stack.run_job(run, JOB_WITHIN).await?;
        Ok(match jobs::ended(code, &out, &err) {
            Ended::Failed(t) => Ended::Failed(Trouble::new(t.code, self.secrets.hide(&t.detail))),
            ended => ended,
        })
    }

    async fn order<T>(
        &self,
        order: impl FnOnce(oneshot::Sender<Result<T, Trouble>>) -> Order,
    ) -> Result<T, Trouble> {
        let status = self.status();
        if !status.works {
            return Err(status
                .trouble
                .unwrap_or_else(|| Trouble::new("starting", "")));
        }
        let (reply, answer) = oneshot::channel();
        let gone = |_| Trouble::new("stopped", "");
        self.orders.send(order(reply)).await.map_err(|_| gone(()))?;
        answer.await.map_err(|_| gone(()))?
    }

    /// Asks the work to end. `remove`: a copy of the list is made and the
    /// containers go; the database and the bucket stay. The first who asks
    /// says how.
    pub fn end(&self, remove: bool) {
        self.end.send_if_modified(|end| {
            let first = *end == End::Not;
            if first {
                *end = if remove { End::Remove } else { End::Leave };
            }
            first
        });
    }

    /// Somebody asked it to end.
    pub fn ending(&self) -> bool {
        *self.end.borrow() != End::Not
    }

    /// It ended; a trouble in the status then says what is left behind.
    pub fn over(&self) -> bool {
        self.over.borrow().is_some() || self.over.has_changed().is_err()
    }

    /// Waits for the end that was asked for.
    pub async fn ended(&self) -> Result<(), Trouble> {
        let mut over = self.over.clone();
        let how = over.wait_for(Option::is_some).await.because("stopped")?;
        how.clone().unwrap_or(Ok(()))
    }
}

struct Keeper {
    config: Arc<Config>,
    secrets: Arc<Secrets>,
    stack: Stack,
    door: Door,
    gate: Arc<Gate>,
    catalog: Arc<Catalog>,
    trino: Arc<Trino>,
    tell: watch::Sender<Status>,
    job: Arc<tokio::sync::Mutex<()>>,
}

/// Writes a file of a job to its end. Neither the store nor the disk may cut
/// it short without saying so.
async fn stage<S, E>(mut file: S, mut into: tokio::fs::File) -> Result<(), Trouble>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    while let Some(part) = file.next().await {
        let part = part.because("file_unread")?;
        if let Err(e) = into.write_all(&part).await {
            let full = e.kind() == std::io::ErrorKind::StorageFull;
            return Err(Trouble::new(if full { "no_space" } else { "files" }, e));
        }
    }
    into.flush().await.because("files")?;
    into.sync_all().await.because("files")
}

/// Aborts the task it holds when dropped.
struct Held(JoinHandle<()>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The programs as brought up: dropped, they are refused at once.
struct Up {
    images: Images,
    settings: String,
    bucket: Bucket,
    door: Alive,
    _gate: Held,
    _store: Held,
}

impl Keeper {
    async fn keep(
        self,
        mut orders: mpsc::Receiver<Order>,
        mut end: watch::Receiver<End>,
    ) -> Result<(), Trouble> {
        let mut wait = FIRST_WAIT;
        loop {
            let mut watched = end.clone();
            let tried = async {
                let mut up = self.bring_up().await?;
                self.now(|s| {
                    s.works = true;
                    s.step = None;
                    s.trouble = None;
                });
                let since = Instant::now();
                let trouble = self.look_after(&mut up, &mut orders).await;
                Err::<(), _>((trouble, since.elapsed() > LONGEST_WAIT))
            };
            let trouble = tokio::select! {
                t = tried => t.err(),
                () = asked_to_end(&mut watched) => None,
            };
            let Some((trouble, lasted)) = trouble else {
                let how = *end.borrow();
                return self.finish(how).await;
            };
            tracing::warn!("tables: {trouble}");
            let detail = self.secrets.hide(&trouble.detail);
            self.now(|s| {
                s.works = false;
                s.step = None;
                s.trouble = Some(Trouble::new(trouble.code, detail));
            });
            if lasted {
                wait = FIRST_WAIT;
            }
            let store_off = trouble.code == STORE_OFF;
            let pause = async {
                if !store_off {
                    return tokio::time::sleep(wait).await;
                }
                // Nothing failed here: on as soon as the store is.
                while (self.config.store)().is_none() {
                    tokio::time::sleep(FIRST_WAIT).await;
                }
            };
            tokio::select! {
                () = pause => {}
                () = asked_to_end(&mut end) => {
                    let how = *end.borrow();
                    return self.finish(how).await;
                }
            }
            if !store_off {
                wait = (wait * 2).min(LONGEST_WAIT);
            }
        }
    }

    fn now(&self, change: impl FnOnce(&mut Status)) {
        self.tell.send_modify(change);
    }

    fn step(&self, step: Step) {
        self.now(|s| s.step = Some(step));
    }

    async fn finish(&self, end: End) -> Result<(), Trouble> {
        let works = self.tell.borrow().works;
        self.now(|s| *s = Status::default());
        if end != End::Remove {
            return Ok(());
        }
        let gone = self.remove(works).await;
        self.now(|s| s.trouble = gone.as_ref().err().cloned());
        gone
    }

    /// The containers, after a copy of the list when it can be read.
    async fn remove(&self, works: bool) -> Result<(), Trouble> {
        // Everything the list knows is worth more than a quick end; but a
        // copy that cannot be made must not keep the programs running.
        if works && !self.still_lost().await {
            if let Some(store) = (self.config.store)() {
                let bucket = self.config.bucket(&store);
                let settings = self
                    .stack
                    .write_files(&self.secrets, store.engine.region())?;
                let images = &self.config.images;
                if let Err(t) = self.copy_with_words(&bucket, images, &settings).await {
                    tracing::warn!("tables: no whole copy of the list at the end: {t}");
                }
            }
        }
        self.stack.down().await
    }

    // ---- bringing up --------------------------------------------------------

    async fn bring_up(&self) -> Result<Up, (Trouble, bool)> {
        self.brought_up().await.map_err(|t| (t, false))
    }

    async fn brought_up(&self) -> Result<Up, Trouble> {
        let store = (self.config.store)().ok_or_else(|| Trouble::new(STORE_OFF, ""))?;
        self.step(Step::Images);
        self.stack.check_docker().await?;
        let settings = self
            .stack
            .write_files(&self.secrets, store.engine.region())?;
        if let Ok(_none) = self.job.try_lock() {
            self.stack.forget_jobs().because("files")?;
        }
        let wanted = &self.config.images;
        if !self.stack.images_there(wanted).await? {
            self.stack.fetch_images(wanted, &settings).await?;
        }

        self.step(Step::Database);
        self.stack.thaw().await?;
        let first = ["up", "-d", "door", "database"];
        self.stack.run(wanted, &settings, &first).await?;
        let gate = self.listen(GATE_PORT).await?;
        let gate_task = Held(tokio::spawn(self.gate.clone().serve(gate.listener)));
        let store_door = self.listen(STORE_PORT).await?;
        let mut up = Up {
            images: wanted.clone(),
            settings,
            bucket: self.config.bucket(&store),
            door: gate.alive,
            _gate: gate_task,
            _store: Held(tokio::spawn(serve_store(store_door, store.clone()))),
        };

        self.until_database(&up).await?;
        self.whole_database(&up).await?;
        let earlier = self.installed().filter(|e| e != wanted);
        let Some(earlier) = earlier else {
            self.rise(&up).await?;
            self.remember(wanted)?;
            return Ok(up);
        };
        // The new catalog changes its database to its own shape; the copy is
        // the way back.
        let copy = self.copy(&up.bucket, &up.images, &up.settings).await?;
        match self.rise(&up).await {
            Ok(()) => {
                self.remember(wanted)?;
                self.now(|s| s.kept_earlier = None);
            }
            Err(why) => {
                tracing::error!("tables: the new programs do not work, back to the earlier: {why}");
                up.images = earlier;
                self.replace_list(&up, &copy.id).await?;
                self.rise(&up).await?;
                let why = Trouble::new(why.code, self.secrets.hide(&why.detail));
                self.now(|s| s.kept_earlier = Some(why));
            }
        }
        Ok(up)
    }

    /// The catalog and Trino, to the first answered query.
    async fn rise(&self, up: &Up) -> Result<(), Trouble> {
        self.step(Step::Catalog);
        self.start_catalog(up).await?;
        self.step(Step::Queries);
        let queries = ["up", "-d", trino::NAME];
        self.stack.run(&up.images, &up.settings, &queries).await?;
        let ready = || async {
            match self.trino.ready().await {
                Ok(true) => Ok(()),
                Ok(false) => Err(anyhow::anyhow!("still starting")),
                Err(e) => Err(e),
            }
        };
        self.until(up, trino::NAME, ready).await?;
        let (run, trace) = trino::new_numbers().because("queries")?;
        let us = Asker {
            user: OURSELVES.into(),
            run,
            trace,
        };
        let sql = format!("SHOW SCHEMAS FROM {CATALOG}");
        self.trino.all(&us, &sql).await.because("queries")?;
        Ok(())
    }

    async fn start_catalog(&self, up: &Up) -> Result<(), Trouble> {
        let catalog = ["up", "-d", catalog::NAME];
        self.stack.run(&up.images, &up.settings, &catalog).await?;
        self.until(up, catalog::NAME, || self.catalog.healthy())
            .await?;
        let place = Place {
            bucket: &up.bucket.name,
            region: up.bucket.engine.region(),
            key: &self.secrets.store.catalog,
        };
        self.catalog.set_up(&place).await.because("catalog")?;
        Ok(())
    }

    async fn listen(&self, port: u16) -> Result<Listening, Trouble> {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            match self.door.listen(port).await {
                Ok(l) => return Ok(l),
                Err(e) if Instant::now() > end => return Err(Trouble::new("door", e)),
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    }

    /// Waits for `service` to answer, as long as its container runs.
    async fn until<F, A>(&self, up: &Up, service: &'static str, asks: F) -> Result<(), Trouble>
    where
        F: Fn() -> A,
        A: std::future::Future<Output = anyhow::Result<()>>,
    {
        let end = Instant::now() + ANSWERS_WITHIN;
        loop {
            let why = match asks().await {
                Ok(()) => return Ok(()),
                Err(e) => format!("{e:#}"),
            };
            let all = self.stack.containers().await?;
            let mine = all.iter().find(|c| c.service == service);
            if let Some(c) = mine.filter(|c| !c.running) {
                return Err(self.stopped(up, service, c.exit_code).await);
            }
            if Instant::now() > end {
                return Err(Trouble::new("silent", format!("{service}: {why}")));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Why a program ended, with its last words.
    async fn stopped(&self, up: &Up, service: &str, exit_code: i64) -> Trouble {
        let logs = ["logs", "--no-log-prefix", "--tail", "30", service];
        let last = self.stack.run(&up.images, &up.settings, &logs).await;
        let last = last.unwrap_or_else(|t| t.detail);
        // Java ends with 3 when its own part of the memory is not enough.
        let full = (service == trino::NAME && exit_code == 3)
            || self.stack.out_of_memory(service).await.unwrap_or(false);
        let code = if full { "no_memory" } else { "ended" };
        Trouble::new(code, format!("{service} ({exit_code}): {last}"))
    }

    /// Until the database takes questions. On its first start the image runs
    /// a server of its own on the socket alone, makes the database `tables`
    /// in it and stops it: a question in that time made the same database and
    /// the start failed. The server that stays is the one on 127.0.0.1.
    async fn until_database(&self, up: &Up) -> Result<(), Trouble> {
        let ready = ["pg_isready", "-q", "-h", "127.0.0.1", "-U", "tables"];
        let end = Instant::now() + ANSWERS_WITHIN;
        loop {
            let mut c = self.database((&up.images, &up.settings), &ready);
            c.stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            let answer = match c.output().await.because("docker") {
                Ok(out) => said(&out).map(|_| ()),
                Err(t) => Err(t),
            };
            match answer {
                Ok(()) => return Ok(()),
                Err(t) if Instant::now() > end => return Err(t),
                Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
            }
        }
    }

    /// Finishes a [`Self::replace_list`] that was cut off between its two
    /// last steps, and gives a list that somebody deleted an empty place.
    async fn whole_database(&self, up: &Up) -> Result<(), Trouble> {
        let there =
            |name: &str| format!("EXISTS (SELECT FROM pg_database WHERE datname = '{name}')");
        let script = format!(
            "SELECT 'ALTER DATABASE tables_new RENAME TO tables' WHERE NOT {} AND {}\\gexec\n\
             SELECT 'CREATE DATABASE tables' WHERE NOT {}\\gexec\n",
            there("tables"),
            there("tables_new"),
            there("tables"),
        );
        self.sql(up, &script).await
    }

    fn installed(&self) -> Option<Images> {
        let text = std::fs::read_to_string(self.config.data.join(INSTALLED)).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn remember(&self, images: &Images) -> Result<(), Trouble> {
        if self.installed().as_ref() == Some(images) {
            return Ok(());
        }
        let text = serde_json::to_string(images).because("files")?;
        std::fs::write(self.config.data.join(INSTALLED), text).because("files")
    }

    // ---- looking after ------------------------------------------------------

    /// Until something is wrong.
    async fn look_after(&self, up: &mut Up, orders: &mut mpsc::Receiver<Order>) -> Trouble {
        if let Err(t) = self.first_look(up).await {
            return t;
        }
        let mut silent = 0;
        let mut copy_after = Instant::now();
        loop {
            tokio::select! {
                () = up.door.ended() => return Trouble::new("door", "the helper ended"),
                order = orders.recv() => match order {
                    Some(order) => self.carry_out(up, order).await,
                    None => std::future::pending().await,
                },
                () = tokio::time::sleep(LOOK_EVERY) => {
                    match self.look(up).await {
                        Ok(true) => silent = 0,
                        Ok(false) => silent += 1,
                        Err(t) => return t,
                    }
                    if silent >= SILENT_LOOKS {
                        let again = ["restart", "door", catalog::NAME, trino::NAME];
                        let _ = self.stack.run(&up.images, &up.settings, &again).await;
                        return Trouble::new("silent", "no answer for half a minute");
                    }
                    if Instant::now() > copy_after && self.copy_due() {
                        // A copy that fails is tried again in an hour.
                        copy_after = Instant::now() + Duration::from_secs(3600);
                        if self.still_lost().await {
                            continue;
                        }
                        let made = self
                            .copy_with_words(&up.bucket, &up.images, &up.settings)
                            .await;
                        self.now(|s| s.copy_trouble = made.err());
                    }
                }
            }
        }
    }

    async fn first_look(&self, up: &Up) -> Result<(), Trouble> {
        let copies = up.bucket.copies().await?;
        let lost = !copies.is_empty() && self.catalog.tables().await.because("catalog")?.is_empty();
        self.now(|s| {
            s.last_copy = copies.into_iter().next();
            s.list_lost = lost;
        });
        if self.put_back().exists() {
            self.compare(up).await?;
        }
        Ok(())
    }

    fn put_back(&self) -> PathBuf {
        self.config.data.join(PUT_BACK)
    }

    /// Finds the tables whose files know more than the list.
    async fn compare(&self, up: &Up) -> Result<(), Trouble> {
        let list = self.catalog.tables().await.because("catalog")?;
        let dropped = self.catalog.dropped().await.because("catalog")?;
        let dropped = dropped.into_iter().map(|d| d.id).collect();
        let newer = up.bucket.newer(&list, &dropped).await?;
        if newer.is_empty() {
            self.all_decided()?;
        }
        self.now(|s| s.newer = newer);
        Ok(())
    }

    fn all_decided(&self) -> Result<(), Trouble> {
        match std::fs::remove_file(self.put_back()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Trouble::new("files", e)),
            _ => Ok(()),
        }
    }

    /// Whether the list is empty although there are copies of one. A copy of
    /// it every day would push out the ones that have the tables.
    async fn still_lost(&self) -> bool {
        if !self.tell.borrow().list_lost {
            return false;
        }
        let tables = self.catalog.tables().await;
        let lost = tables.map_or(true, |t| t.is_empty());
        self.now(|s| s.list_lost = lost);
        lost
    }

    fn copy_due(&self) -> bool {
        let last = self.tell.borrow().last_copy.as_ref().map(|c| c.made_ms);
        let now = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
        last.is_none_or(|last| now - last >= DAY_MS)
    }

    /// `Ok(false)`: a program runs and does not answer.
    async fn look(&self, up: &Up) -> Result<bool, Trouble> {
        match (self.config.store)() {
            Some(s) if Arc::ptr_eq(&s.engine, &up.bucket.engine) => {}
            Some(_) => return Err(Trouble::new("store_restarted", "")),
            None => return Err(Trouble::new(STORE_OFF, "")),
        }
        let all = self.stack.containers().await?;
        for service in ALWAYS {
            match all.iter().find(|c| c.service == service) {
                Some(c) if c.running && !c.unhealthy => {}
                Some(c) if c.running => return Ok(false),
                Some(c) => return Err(self.stopped(up, service, c.exit_code).await),
                None => return Err(Trouble::new("ended", format!("{service} is gone"))),
            }
        }
        Ok(self.trino.ready().await.unwrap_or(false))
    }

    async fn carry_out(&self, up: &Up, order: Order) {
        match order {
            Order::Copy(reply) => {
                let made = self
                    .copy_with_words(&up.bucket, &up.images, &up.settings)
                    .await;
                let _ = reply.send(made);
            }
            Order::Words(reply) => {
                let _ = reply.send(self.words(&up.bucket).await);
            }
            Order::Restore(id, reply) => {
                let _ = reply.send(self.restore(up, &id).await);
            }
            Order::Take(schema, table, reply) => {
                let _ = reply.send(self.take(up, &schema, &table).await);
            }
            Order::Leave(reply) => {
                self.now(|s| s.newer.clear());
                let _ = reply.send(self.all_decided());
            }
            Order::Job(reply) => {
                let _ = reply.send(Ok((up.images.clone(), up.settings.clone())));
            }
        }
    }

    async fn take(&self, up: &Up, schema: &str, table: &str) -> Result<(), Trouble> {
        let named = |n: &Newer| n.schema == schema && n.name == table;
        let find = || self.tell.borrow().newer.iter().find(|n| named(n)).cloned();
        let seen = find();
        // Somebody may have written to the table since the list was shown.
        self.compare(up).await?;
        let Some(now) = find().filter(|now| Some(now) == seen.as_ref()) else {
            return Err(Trouble::new("newer_changed", format!("{schema}.{table}")));
        };
        let last = Table {
            schema: now.schema,
            name: now.name,
            state: now.state,
        };
        self.catalog.point(&last).await.because("catalog")?;
        self.compare(up).await
    }

    // ---- the list of tables -------------------------------------------------

    /// A command of PostgreSQL in its container.
    fn database(&self, up: (&Images, &str), args: &[&str]) -> tokio::process::Command {
        let mut all = vec!["exec", "-T", "database"];
        all.extend(args);
        self.stack.compose(up.0, up.1, &all)
    }

    async fn sql(&self, up: &Up, script: &str) -> Result<(), Trouble> {
        let args = [
            "psql",
            "-U",
            "tables",
            "-d",
            "postgres",
            "-qX",
            "-v",
            "ON_ERROR_STOP=1",
        ];
        let mut c = self.database((&up.images, &up.settings), &args);
        c.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = c.spawn().because("docker")?;
        if let Some(mut to) = child.stdin.take() {
            let _ = to.write_all(script.as_bytes()).await;
        }
        said(&child.wait_with_output().await.because("docker")?).map(|_| ())
    }

    async fn copy(
        &self,
        bucket: &Bucket,
        images: &Images,
        settings: &str,
    ) -> Result<Copy, Trouble> {
        let args = ["pg_dump", "-U", "tables", "-Fc", "tables"];
        let dump = self.database((images, settings), &args);
        let made_by = self.installed().unwrap_or_else(|| images.clone()).catalog;
        let copy = bucket
            .store_copy(dump, &made_by, self.config.keep_copies)
            .await?;
        self.now(|s| {
            s.last_copy = Some(copy.clone());
            s.copy_trouble = None;
        });
        Ok(copy)
    }

    /// A copy while the catalog works, and beside it the list in words that
    /// any program reads.
    async fn copy_with_words(
        &self,
        bucket: &Bucket,
        images: &Images,
        settings: &str,
    ) -> Result<Copy, Trouble> {
        let copy = self.copy(bucket, images, settings).await?;
        self.words(bucket).await?;
        Ok(copy)
    }

    /// The list in words, as the catalog has it now.
    async fn words(&self, bucket: &Bucket) -> Result<(), Trouble> {
        let tables = self.catalog.tables().await.because("catalog")?;
        let dropped = self.catalog.dropped().await.because("catalog")?;
        bucket.write_words(&tables, &dropped).await
    }

    async fn restore(&self, up: &Up, id: &str) -> Result<(), Trouble> {
        // Spark would write into the list that is being replaced.
        let Ok(_no_job) = self.job.try_lock() else {
            return Err(Trouble::new("job_runs", ""));
        };
        self.now(|s| {
            s.works = false;
            s.step = Some(Step::Restore);
            s.restore_trouble = None;
        });
        // What is there now is worth a copy too, unless it does not read.
        if !self.still_lost().await {
            if let Err(t) = self.copy(&up.bucket, &up.images, &up.settings).await {
                tracing::warn!("tables: no copy of the list before it is replaced: {t}");
            }
        }
        let replaced = async {
            // First: a list replaced just before a power cut is compared too.
            std::fs::write(self.put_back(), "").because("files")?;
            self.replace_list(up, id).await?;
            self.rise(up).await?;
            self.compare(up).await
        };
        let done = replaced.await;
        // A copy that does not read leaves the list as it was.
        let works = done.is_ok() || matches!(self.look(up).await, Ok(true));
        self.now(|s| {
            s.works = works;
            s.step = None;
            s.list_lost &= done.is_err();
            s.restore_trouble = done.as_ref().err().map(|t| {
                let detail = self.secrets.hide(&t.detail);
                Trouble::new(t.code, detail)
            });
        });
        done
    }

    /// Puts the copy in the place of the list. The list there now goes only
    /// when the copy has been read whole.
    async fn replace_list(&self, up: &Up, id: &str) -> Result<(), Trouble> {
        self.sql(
            up,
            "DROP DATABASE IF EXISTS tables_new WITH (FORCE);\nCREATE DATABASE tables_new;\n",
        )
        .await?;
        let args = [
            "pg_restore",
            "-U",
            "tables",
            "--exit-on-error",
            "--single-transaction",
            "-d",
            "tables_new",
        ];
        let restore = self.database((&up.images, &up.settings), &args);
        up.bucket.read_copy(id, restore).await?;
        // Removed, not stopped: with its one-shot `catalog-shape` it has to
        // go through the start again. Trino keeps the number the catalog gave
        // the tables' place when it first asked, and another list has another.
        let gone = ["rm", "-sf", catalog::NAME, "catalog-shape", trino::NAME];
        self.stack.run(&up.images, &up.settings, &gone).await?;
        self.sql(
            up,
            "DROP DATABASE IF EXISTS tables WITH (FORCE);\n\
             ALTER DATABASE tables_new RENAME TO tables;\n",
        )
        .await
    }
}

async fn asked_to_end(end: &mut watch::Receiver<End>) {
    if end.wait_for(|e| *e != End::Not).await.is_err() {
        // Nobody can ask any more: the service itself was dropped.
        std::future::pending::<()>().await;
    }
}

async fn serve_store(door: Listening, store: Store) {
    let (_go_on, stop) = watch::channel(false);
    let options = ServerOptions::default();
    let served = server::serve(door.listener, store.service, store.engine, options, stop);
    if let Err(e) = served.await {
        tracing::error!("tables: the store's door stopped: {e}");
    }
}
