// =============================================================================
// File: stack.rs - the containers: their files, their versions, their states.
//
//       Everything is written out from this program into a directory in memory
//       (`/dev/shm`), so no password of a program lies on a disk, and the
//       containers always fit the version of TentaFlow that started them.
//       The commands go to the `docker` program of the host.
// =============================================================================

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::decide::CATALOG;
use crate::gate::{JOBS, QUERIES};
use crate::issuer::{FOR_QUERIES, ISSUER};
use crate::secrets::{Secrets, StoreKey};
use crate::trouble::{Because, Trouble};
use crate::{catalog, jobs, trino};

const STACK: &str = include_str!("../../tentaflow-containers/tools/docker/tables/stack.yml");
const DOOR: &str = include_str!("../../tentaflow-containers/tools/docker/tables/door.py");
const JOBS_IMAGE: &str = include_str!("../../tentaflow-containers/tools/docker/tables/Dockerfile");

/// Docker can keep a bridge without an address of the host only since then.
const DOCKER_AT_LEAST: u32 = 28;
const COMMAND_WITHIN: Duration = Duration::from_secs(5 * 60);
/// Six gigabytes over a slow line.
const IMAGES_WITHIN: Duration = Duration::from_secs(2 * 3600);
/// Whose files and processes these are when TentaFlow runs as root: nobody's.
const NOBODY: (u32, u32) = (65532, 65532);
/// The directories of the jobs, beside the database of the list.
const INCOMING: &str = "incoming";
/// The service of the jobs.
const JOBS_SERVICE: &str = "jobs";
/// Spark tells only what goes wrong; what it does would fill the memory of a
/// long job.
const SPARK_LOG: &str = "rootLogger.level = warn\n\
                         rootLogger.appenderRef.stderr.ref = console\n\
                         appender.console.type = Console\n\
                         appender.console.name = console\n\
                         appender.console.target = SYSTEM_ERR\n\
                         appender.console.layout.type = PatternLayout\n\
                         appender.console.layout.pattern = %d{HH:mm:ss} %p %c{1}: %m%n%ex\n";

/// The programs, by version and digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Images {
    pub spark: String,
    pub database: String,
    pub catalog: String,
    pub queries: String,
    pub jobs: String,
}

impl Images {
    /// Of this version of TentaFlow.
    pub fn current() -> Self {
        Self {
            spark: "apache/spark:4.1.4-scala2.13-java21-python3-ubuntu@sha256:847f91f8bb2f28d632064dfe632d423020f8fd60b27c7704c0e5bf5b0c6432c7".into(),
            database: "postgres:17@sha256:97fb53376be3e4fb1a8a61421daa69dcc3bf2fa39bda3259f5245f9a455af1a9".into(),
            catalog: "quay.io/lakekeeper/catalog:v0.15.3@sha256:44c71546537d905e6b0a4c4e0b754998e0f8c65b6eab0b7b3c40849082dfb628".into(),
            queries: "trinodb/trino:484@sha256:0d22d9d4333a49dbb3194118d9a14e6726ed90f7eb76afdfe883df90a8b6ece1".into(),
            jobs: "tentaflow/tables-jobs:4.1.4-iceberg1.12.0".into(),
        }
    }

    fn fetched(&self) -> [&str; 4] {
        [&self.database, &self.catalog, &self.queries, &self.spark]
    }

    /// Name and version of each program.
    pub fn programs(&self) -> [(&'static str, String); 4] {
        // "quay.io/lakekeeper/catalog:v0.15.3@sha256:..."
        let version = |image: &str| {
            let tag = image.split('@').next().unwrap_or(image).rsplit(':').next();
            let tag = tag.unwrap_or_default().trim_start_matches('v');
            tag.split('-').next().unwrap_or_default().to_string()
        };
        [
            ("Trino", version(&self.queries)),
            ("Spark", version(&self.spark)),
            ("Lakekeeper", version(&self.catalog)),
            ("PostgreSQL", version(&self.database)),
        ]
    }
}

/// What the images take on the disk of Docker, unpacked and while they are
/// being unpacked.
pub const IMAGES_BYTES: u64 = 8 << 30;

/// How much memory each program may take, in MB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub queries: u32,
    pub jobs: u32,
}

impl Memory {
    /// Of all the programs together, in bytes.
    pub fn total(&self) -> u64 {
        const THE_OTHERS_MB: u64 = 1152;
        (u64::from(self.queries) + u64::from(self.jobs) + THE_OTHERS_MB) << 20
    }
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            queries: 8192,
            jobs: 6144,
        }
    }
}

/// A container as Docker sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub service: String,
    pub running: bool,
    /// Its own check says it is not well.
    pub unhealthy: bool,
    pub exit_code: i64,
}

pub struct Stack {
    project: String,
    /// Settings, secrets and the socket of `door.rs`; in memory.
    run: PathBuf,
    /// The database of the catalog.
    data: PathBuf,
    user: (u32, u32),
    memory: Memory,
}

impl Stack {
    /// `project` names the containers and the directory in memory.
    pub fn new(project: &str, data: PathBuf, memory: Memory) -> Self {
        // SAFETY: both only read the identity of the process.
        let me = unsafe { (libc::geteuid(), libc::getegid()) };
        Self {
            project: project.to_string(),
            run: PathBuf::from("/dev/shm").join(project),
            data,
            user: if me.0 == 0 { NOBODY } else { me },
            memory,
        }
    }

    pub fn socket(&self) -> PathBuf {
        self.run.join("door/door.sock")
    }

    /// Writes the files of the programs. Returns what changes with them: the
    /// containers whose settings are older start anew.
    pub fn write_files(&self, secrets: &Secrets, region: &str) -> Result<String, Trouble> {
        self.write_all(&self.files(secrets, region))
            .because("files")
    }

    fn write_all(&self, files: &BTreeMap<&'static str, String>) -> std::io::Result<String> {
        for dir in [&self.run, &self.data] {
            self.own_dir(dir)?;
        }
        for sub in [
            "door",
            "build",
            "queries",
            "queries/catalog",
            "jobs",
            "database",
        ] {
            self.own_dir(&self.run.join(sub))?;
        }
        self.own_dir(&self.data.join("database"))?;
        self.own_dir(&self.data.join(INCOMING))?;
        let mut all = Sha256::new();
        for (name, text) in files {
            all.update(name.as_bytes());
            all.update(text.as_bytes());
            let path = self.run.join(name);
            if fs::read_to_string(&path).is_ok_and(|now| now == *text) {
                continue;
            }
            // A new file: a container still reads the old one.
            let new = self.run.join("new");
            let _ = fs::remove_file(&new);
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            file.write_all(text.as_bytes())?;
            self.give(&new)?;
            fs::rename(&new, &path)?;
        }
        Ok(hex::encode(&all.finalize()[..8]))
    }

    /// A directory only we can enter. Anybody may make one in `/dev/shm`, so
    /// one that is there already has to be ours.
    fn own_dir(&self, dir: &Path) -> std::io::Result<()> {
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => return self.give(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let found = fs::symlink_metadata(dir)?;
        if !found.is_dir() || found.uid() != self.user.0 {
            return Err(std::io::Error::other(format!(
                "{} is there and belongs to somebody else",
                dir.display()
            )));
        }
        if found.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    fn give(&self, path: &Path) -> std::io::Result<()> {
        // SAFETY: only reads the identity of the process.
        if unsafe { libc::geteuid() } != 0 {
            return Ok(());
        }
        std::os::unix::fs::chown(path, Some(self.user.0), Some(self.user.1))
    }

    fn files(&self, secrets: &Secrets, region: &str) -> BTreeMap<&'static str, String> {
        let s = secrets;
        BTreeMap::from([
            ("stack.yml", STACK.to_string()),
            ("door.py", DOOR.to_string()),
            ("build/Dockerfile", JOBS_IMAGE.to_string()),
            ("database/database", s.database.clone()),
            ("catalog.env", catalog::environment(&s.database, &s.catalog)),
            ("queries/config.properties", self.trino_config(s)),
            ("queries/jvm.config", self.trino_jvm()),
            (
                "queries/node.properties",
                "node.environment=tables\nnode.data-dir=/data/trino\n".into(),
            ),
            // Trino passes the number of a query on to the store only as a part
            // of its tracing, and nobody is there to take the traces.
            ("queries/log.properties", "io.opentelemetry=OFF\n".into()),
            (
                "queries/access-control.properties",
                format!(
                    "access-control.name=opa\n\
                     opa.policy.uri={ISSUER}/decide/{}\n\
                     opa.identity.extra-credentials-keys=run\n",
                    s.decisions
                ),
            ),
            ("queries/catalog/dane.properties", trino_tables(s, region)),
            (
                "queries/tls.pem",
                format!("{}{}", s.certificate_key, s.certificate),
            ),
            ("jobs/spark-defaults.conf", self.spark_defaults(s, region)),
            ("jobs/log4j2.properties", SPARK_LOG.to_string()),
            ("jobs/append.py", jobs::SCRIPT.to_string()),
            // Spark does not run as a user without a name.
            (
                "jobs/passwd",
                format!(
                    "spark:x:{}:{}::/tmp:/usr/sbin/nologin\n",
                    self.user.0, self.user.1
                ),
            ),
        ])
    }

    fn trino_config(&self, s: &Secrets) -> String {
        let query = self.heap() / 2;
        format!(
            "coordinator=true\n\
             node-scheduler.include-coordinator=true\n\
             http-server.http.enabled=false\n\
             http-server.https.enabled=true\n\
             http-server.https.port=8443\n\
             http-server.https.keystore.path=/etc/trino/tls.pem\n\
             discovery.uri=https://localhost:8443\n\
             internal-communication.https.required=true\n\
             internal-communication.shared-secret={}\n\
             http-server.authentication.type=JWT\n\
             http-server.authentication.jwt.key-file={ISSUER}/keys\n\
             http-server.authentication.jwt.required-issuer={ISSUER}\n\
             http-server.authentication.jwt.required-audience={FOR_QUERIES}\n\
             web-ui.enabled=false\n\
             catalog.management=static\n\
             query.max-memory={query}MB\n\
             query.max-memory-per-node={query}MB\n\
             query.max-run-time=1h\n\
             query.max-length=200000\n\
             query.client.timeout=2m\n\
             tracing.enabled=true\n\
             tracing.exporter.endpoint=http://127.0.0.1:1\n",
            s.inside_queries
        )
    }

    /// Trino's heap in MB: the rest of its memory is for what Java keeps
    /// beside it.
    fn heap(&self) -> u32 {
        self.memory.queries / 4 * 3
    }

    fn trino_jvm(&self) -> String {
        format!(
            "-server\n-Xmx{}M\n-XX:+ExitOnOutOfMemoryError\n\
             -XX:-OmitStackTraceInFastThrow\n-XX:ReservedCodeCacheSize=256M\n\
             -Djdk.attach.allowAttachSelf=true\n",
            self.heap()
        )
    }

    fn spark_defaults(&self, s: &Secrets, region: &str) -> String {
        let c = format!("spark.sql.catalog.{CATALOG}");
        format!(
            "spark.master local[4]\n\
             spark.driver.memory {}m\n\
             spark.ui.enabled false\n\
             spark.sql.extensions org.apache.iceberg.spark.extensions.IcebergSparkSessionExtensions\n\
             spark.sql.defaultCatalog {CATALOG}\n\
             {c} org.apache.iceberg.spark.SparkCatalog\n\
             {c}.type rest\n\
             {c}.uri http://{}:8181/catalog\n\
             {c}.warehouse {CATALOG}\n\
             {c}.rest.auth.type oauth2\n\
             {c}.oauth2-server-uri {ISSUER}/token\n\
             {c}.credential {JOBS}:{}\n\
             {c}.scope catalog\n\
             {c}.io-impl org.apache.iceberg.aws.s3.S3FileIO\n\
             {c}.s3.endpoint http://tentaflow:9000\n\
             {c}.s3.path-style-access true\n\
             {c}.s3.access-key-id {}\n\
             {c}.s3.secret-access-key {}\n\
             {c}.client.region {region}\n",
            self.memory.jobs / 4 * 3,
            catalog::NAME,
            s.jobs,
            s.store.jobs.id,
            s.store.jobs.secret,
        )
    }

    // ---- docker -------------------------------------------------------------

    /// Docker is there, lets us in and is new enough.
    pub async fn check_docker(&self) -> Result<(), Trouble> {
        let mut c = Command::new("docker");
        c.args(["version", "--format", "{{.Server.Version}}"]);
        let version = finished(c, COMMAND_WITHIN).await?;
        let major = version
            .split('.')
            .next()
            .and_then(|m| m.parse::<u32>().ok());
        match major {
            Some(m) if m >= DOCKER_AT_LEAST => Ok(()),
            _ => Err(Trouble::new("docker_too_old", version)),
        }
    }

    pub async fn images_there(&self, images: &Images) -> Result<bool, Trouble> {
        let mut all = images.fetched().to_vec();
        all.push(&images.jobs);
        for image in all {
            let mut c = Command::new("docker");
            c.args(["image", "inspect", "--format", "{{.Id}}", image]);
            match finished(c, COMMAND_WITHIN).await {
                Ok(_) => {}
                Err(t) if t.detail.to_ascii_lowercase().contains("no such image") => {
                    return Ok(false)
                }
                Err(t) => return Err(t),
            }
        }
        Ok(true)
    }

    /// Downloads the programs and adds the files of Iceberg to Spark.
    pub async fn fetch_images(&self, images: &Images, settings: &str) -> Result<(), Trouble> {
        for image in images.fetched() {
            let mut c = Command::new("docker");
            c.args(["pull", "--quiet", image]);
            finished(c, IMAGES_WITHIN).await.map_err(no_images)?;
        }
        let c = self.compose(images, settings, &["build", "--quiet", "jobs"]);
        finished(c, IMAGES_WITHIN).await.map_err(no_images)?;
        Ok(())
    }

    /// `docker compose <args>` over our stack.
    pub fn compose(&self, images: &Images, settings: &str, args: &[&str]) -> Command {
        let mut c = Command::new("docker");
        c.args(["compose", "--ansi", "never", "--profile", "*", "-f"])
            .arg(self.run.join("stack.yml"))
            .args(["-p", &self.project])
            .args(args)
            .env("TABLES_USER", format!("{}:{}", self.user.0, self.user.1))
            .env("TABLES_RUN", &self.run)
            .env("TABLES_DATA", &self.data)
            .env("TABLES_SETTINGS", settings)
            .env("TABLES_IMAGE_SPARK_BASE", &images.spark)
            .env("TABLES_IMAGE_DATABASE", &images.database)
            .env("TABLES_IMAGE_CATALOG", &images.catalog)
            .env("TABLES_IMAGE_QUERIES", &images.queries)
            .env("TABLES_IMAGE_JOBS", &images.jobs)
            .env("TABLES_QUERIES_MEMORY", format!("{}m", self.memory.queries))
            .env("TABLES_JOBS_MEMORY", format!("{}m", self.memory.jobs));
        c
    }

    /// Runs `docker compose <args>` to its end.
    pub async fn run(
        &self,
        images: &Images,
        settings: &str,
        args: &[&str],
    ) -> Result<String, Trouble> {
        finished(self.compose(images, settings, args), COMMAND_WITHIN).await
    }

    /// The containers of the stack, also the stopped ones.
    pub async fn containers(&self) -> Result<Vec<Container>, Trouble> {
        #[derive(Deserialize)]
        struct Line {
            service: String,
            state: String,
            /// "Up 3 minutes (unhealthy)", "Exited (137) 5 seconds ago"
            status: String,
        }
        let label = format!("label=com.docker.compose.project={}", self.project);
        let mut c = Command::new("docker");
        // Not through Compose: it needs the file, which may be gone by now.
        c.args(["ps", "-a", "--no-trunc", "--filter", &label, "--format"])
            .arg(
                "{\"service\":{{json (.Label \"com.docker.compose.service\")}},\
                 \"state\":{{json .State}},\"status\":{{json .Status}}}",
            );
        let text = finished(c, COMMAND_WITHIN).await?;
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let line: Line = serde_json::from_str(l).because("docker")?;
                Ok(Container {
                    service: line.service,
                    running: line.state == "running",
                    unhealthy: line.status.contains("(unhealthy)"),
                    exit_code: exit_code(&line.status),
                })
            })
            .collect()
    }

    /// Goes on with containers that somebody paused: Docker starts no others
    /// beside them.
    pub async fn thaw(&self) -> Result<(), Trouble> {
        let paused = self.ids(&["--filter", "status=paused"]).await?;
        if paused.is_empty() {
            return Ok(());
        }
        let mut c = Command::new("docker");
        c.arg("unpause").args(paused);
        finished(c, COMMAND_WITHIN).await.map(|_| ())
    }

    /// Whether the system ended the container of `service` because it reached
    /// its limit of memory.
    pub async fn out_of_memory(&self, service: &str) -> Result<bool, Trouble> {
        let label = format!("label=com.docker.compose.service={service}");
        let mut c = Command::new("docker");
        c.args(["inspect", "--format", "{{.State.OOMKilled}}"])
            .args(self.ids(&["--filter", &label]).await?);
        Ok(finished(c, COMMAND_WITHIN).await?.contains("true"))
    }

    /// The containers of the stack that `docker ps` finds with `filter`.
    async fn ids(&self, filter: &[&str]) -> Result<Vec<String>, Trouble> {
        let label = format!("label=com.docker.compose.project={}", self.project);
        let mut c = Command::new("docker");
        c.args(["ps", "-aq", "--filter", &label]).args(filter);
        let found = finished(c, COMMAND_WITHIN).await?;
        Ok(found.split_whitespace().map(str::to_string).collect())
    }

    /// Stops and removes the containers and forgets their files. The database
    /// of the catalog stays.
    pub async fn down(&self) -> Result<(), Trouble> {
        let label = format!("label=com.docker.compose.project={}", self.project);
        for (list, remove) in [
            (vec!["ps", "-aq"], vec!["rm", "-f"]),
            (vec!["network", "ls", "-q"], vec!["network", "rm"]),
        ] {
            let mut c = Command::new("docker");
            c.args(list).args(["--filter", &label]);
            let found = finished(c, COMMAND_WITHIN).await?;
            let ids: Vec<&str> = found.split_whitespace().collect();
            if remove[0] == "rm" && !ids.is_empty() {
                // The database closes its files first.
                let mut c = Command::new("docker");
                c.args(["stop", "-t", "30"]).args(&ids);
                finished(c, COMMAND_WITHIN).await?;
            }
            if !ids.is_empty() {
                let mut c = Command::new("docker");
                c.args(remove).args(&ids);
                finished(c, COMMAND_WITHIN).await?;
            }
        }
        match fs::remove_dir_all(&self.run) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Trouble::new(
                "files",
                format!("{}: {e}", self.run.display()),
            )),
            _ => Ok(()),
        }
    }
}

/// The directory of one job beside the database of the list. It goes, with
/// what the job left in it, when this is dropped.
pub struct Staged {
    pub dir: PathBuf,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.dir) {
            tracing::warn!("tables: {} stays: {e}", self.dir.display());
        }
    }
}

impl Stack {
    /// A directory for the job `id`, with room for what Spark puts aside.
    pub fn stage(&self, id: &str) -> std::io::Result<Staged> {
        let incoming = self.data.join(INCOMING);
        for dir in [&self.data, &incoming] {
            self.own_dir(dir)?;
        }
        let staged = Staged {
            dir: incoming.join(id),
        };
        self.own_dir(&staged.dir)?;
        self.own_dir(&staged.dir.join("work"))?;
        Ok(staged)
    }

    /// A new file of the job, which only the job's container reads.
    pub fn create_in(&self, staged: &Staged, name: &str) -> std::io::Result<fs::File> {
        let path = staged.dir.join(name);
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        self.give(&path)?;
        Ok(file)
    }

    /// Takes away what jobs cut off by a stop left behind.
    pub fn forget_jobs(&self) -> std::io::Result<()> {
        let found = match fs::read_dir(self.data.join(INCOMING)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            found => found?,
        };
        for entry in found {
            let path = entry?.path();
            match fs::symlink_metadata(&path)?.is_dir() {
                true => fs::remove_dir_all(&path)?,
                false => fs::remove_file(&path)?,
            }
        }
        Ok(())
    }

    /// `docker compose run` of a job with these arguments of `spark-submit`.
    pub fn job(&self, images: &Images, settings: &str, args: &[String]) -> Command {
        let mut all = vec!["run", "--rm", "-T", "--no-deps", JOBS_SERVICE];
        all.extend(args.iter().map(String::as_str));
        self.compose(images, settings, &all)
    }

    /// Runs a job to its end: its exit code, and what it wrote out and to its
    /// errors. A job that takes too long is ended with its container.
    pub async fn run_job(
        &self,
        mut c: Command,
        within: Duration,
    ) -> Result<(i64, String, String), Trouble> {
        c.stdin(Stdio::null()).kill_on_drop(true);
        let out = match tokio::time::timeout(within, c.output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => return Err(Trouble::new("docker", e)),
            Err(_) => {
                // One job at a time: the container of the service is its own.
                let label = format!("label=com.docker.compose.service={JOBS_SERVICE}");
                let left = self.ids(&["--filter", &label]).await?;
                if !left.is_empty() {
                    let mut rm = Command::new("docker");
                    rm.args(["rm", "-f"]).args(left);
                    finished(rm, COMMAND_WITHIN).await?;
                }
                return Err(Trouble::new("too_long", "the job"));
            }
        };
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let code = out.status.code().map_or(-1, i64::from);
        Ok((code, text(&out.stdout), text(&out.stderr)))
    }
}

fn trino_tables(s: &Secrets, region: &str) -> String {
    let StoreKey { id, secret } = &s.store.queries;
    format!(
        "connector.name=iceberg\n\
         iceberg.catalog.type=rest\n\
         iceberg.rest-catalog.uri=http://{}:8181/catalog\n\
         iceberg.rest-catalog.warehouse={CATALOG}\n\
         iceberg.rest-catalog.security=OAUTH2\n\
         iceberg.rest-catalog.oauth2.credential={QUERIES}:{}\n\
         iceberg.rest-catalog.oauth2.server-uri={ISSUER}/token\n\
         iceberg.rest-catalog.oauth2.scope=catalog\n\
         iceberg.register-table-procedure.enabled=false\n\
         iceberg.add-files-procedure.enabled=false\n\
         fs.s3.enabled=true\n\
         s3.endpoint=http://tentaflow:9000\n\
         s3.region={region}\n\
         s3.path-style-access=true\n\
         s3.aws-access-key={id}\n\
         s3.aws-secret-key={secret}\n",
        catalog::NAME,
        s.queries,
    )
}

/// The standard output of a command that ended well.
async fn finished(mut c: Command, within: Duration) -> Result<String, Trouble> {
    c.stdin(Stdio::null()).kill_on_drop(true);
    let out = match tokio::time::timeout(within, c.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Trouble::new("no_docker", e))
        }
        Ok(Err(e)) => return Err(Trouble::new("docker", e)),
        Err(_) => return Err(Trouble::new("too_long", format!("{c:?}"))),
    };
    said(&out)
}

/// What a command said, or why it failed.
pub fn said(out: &Output) -> Result<String, Trouble> {
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
    // The end of a long text is where the reason is.
    let tail: String = {
        let chars: Vec<char> = text.chars().collect();
        chars[chars.len().saturating_sub(2000)..].iter().collect()
    };
    Err(Trouble::new(code_of(&text), tail))
}

fn exit_code(status: &str) -> i64 {
    let inside = status.strip_prefix("Exited (");
    let code = inside.and_then(|s| s.split_once(')'));
    code.and_then(|(n, _)| n.parse().ok()).unwrap_or(0)
}

fn code_of(text: &str) -> &'static str {
    let text = text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&["permission denied while trying to connect"]) {
        "docker_refused"
    } else if has(&[
        "cannot connect to the docker daemon",
        "failed to connect to the docker api",
    ]) {
        "docker_off"
    } else if has(&["no space left on device"]) {
        "no_space"
    } else {
        "docker"
    }
}

/// A download that failed for no reason of the host is the network's.
fn no_images(t: Trouble) -> Trouble {
    match t.code {
        "docker" | "too_long" => Trouble::new("no_images", t.detail),
        _ => t,
    }
}

/// Names of the services that work all the time.
pub const ALWAYS: [&str; 4] = ["door", "database", catalog::NAME, trino::NAME];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::StoreKeys;

    fn secrets() -> Secrets {
        let key = |id: &str| StoreKey {
            id: id.into(),
            secret: format!("secret-of-{id}"),
        };
        Secrets::new(StoreKeys {
            catalog: key("AKCATALOG"),
            queries: key("AKQUERIES"),
            jobs: key("AKJOBS"),
        })
        .unwrap()
    }

    fn stack(dir: &Path) -> Stack {
        let mut s = Stack::new("unused", dir.join("data"), Memory::default());
        s.run = dir.join("run");
        s
    }

    #[test]
    fn every_program_gets_its_own_secrets_and_nobody_elses() {
        let dir = tempfile::tempdir().unwrap();
        let (stack, s) = (stack(dir.path()), secrets());
        let files = stack.files(&s, "us-east-1");
        let seen = |secret: &str| -> Vec<&str> {
            let with = files.iter().filter(|(_, text)| text.contains(secret));
            with.map(|(name, _)| *name).collect()
        };
        assert_eq!(
            seen(&s.store.queries.secret),
            ["queries/catalog/dane.properties"]
        );
        assert_eq!(seen(&s.store.jobs.secret), ["jobs/spark-defaults.conf"]);
        // The catalog is told its key over its own API.
        assert!(seen(&s.store.catalog.secret).is_empty());
        assert_eq!(seen(&s.queries), ["queries/catalog/dane.properties"]);
        assert_eq!(seen(&s.jobs), ["jobs/spark-defaults.conf"]);
        assert_eq!(seen(&s.decisions), ["queries/access-control.properties"]);
        assert_eq!(seen(&s.database), ["catalog.env", "database/database"]);
        assert!(
            seen(&s.signing_key).is_empty(),
            "the signing key stays here"
        );
    }

    #[test]
    fn files_are_ours_alone_and_a_change_is_seen() {
        let dir = tempfile::tempdir().unwrap();
        let stack = stack(dir.path());
        let s = secrets();
        let first = stack.write_files(&s, "us-east-1").unwrap();
        assert_eq!(first, stack.write_files(&s, "us-east-1").unwrap());
        for name in ["queries/tls.pem", "catalog.env", "queries", ""] {
            let mode = fs::metadata(stack.run.join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "{name}");
        }
        assert_ne!(first, stack.write_files(&s, "eu-central-1").unwrap());
        assert_ne!(first, stack.write_files(&secrets(), "us-east-1").unwrap());
    }

    #[test]
    fn the_stack_opens_no_port_and_keeps_every_limit() {
        for (at, line) in STACK.lines().enumerate() {
            let word = line.trim();
            assert!(!word.starts_with("ports:"), "line {at}: a port on the host");
            assert!(!word.starts_with("privileged"), "line {at}");
            assert!(!word.starts_with("network_mode"), "line {at}");
            assert!(!word.contains("docker.sock"), "line {at}");
        }
        assert!(STACK.contains("internal: true"));
        assert!(STACK.contains("gateway_mode_ipv4: isolated"));
        for image in Images::current().fetched() {
            assert!(image.contains("@sha256:"), "{image}");
        }
    }

    #[test]
    fn spark_gets_our_job_and_nothing_a_person_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let (stack, s) = (stack(dir.path()), secrets());
        let files = stack.files(&s, "us-east-1");
        assert_eq!(files["jobs/append.py"], jobs::SCRIPT);
        assert!(files["jobs/log4j2.properties"].contains("rootLogger.level = warn"));
        let args = ["--conf".to_string(), "x".to_string()];
        let c = stack.job(&Images::current(), "s", &args);
        let args: Vec<String> = c
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let at = args.iter().position(|a| a == "run").expect("run");
        assert_eq!(
            args[at..],
            ["run", "--rm", "-T", "--no-deps", "jobs", "--conf", "x"]
        );
        assert!(STACK.contains("${TABLES_DATA}/incoming:/in:Z"));
    }

    #[test]
    fn a_job_has_a_directory_of_its_own_that_goes_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut stack = stack(dir.path());
        // Root in a namespace of one user can give nobody else anything, so
        // what the job gets stays with whoever runs the test.
        // SAFETY: both only read the identity of the process.
        stack.user = unsafe { (libc::geteuid(), libc::getegid()) };
        let incoming = dir.path().join("data/incoming");
        let staged = stack.stage("j1").unwrap();
        assert_eq!(staged.dir, incoming.join("j1"));
        assert!(staged.dir.join("work").is_dir());
        for at in [&incoming, &staged.dir] {
            let mode = fs::metadata(at).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{}", at.display());
        }
        fs::write(staged.dir.join("source.csv"), "data;pacjent\n").unwrap();
        drop(staged);
        assert!(!incoming.join("j1").exists());

        // What a job cut off by a stop left behind.
        fs::create_dir_all(incoming.join("j2/work")).unwrap();
        fs::write(incoming.join("j2/source.csv"), "a").unwrap();
        stack.forget_jobs().unwrap();
        assert!(incoming.is_dir());
        assert_eq!(fs::read_dir(&incoming).unwrap().count(), 0);
    }

    #[test]
    fn the_versions_are_read_from_the_images() {
        let named = Images::current().programs();
        assert!(named
            .iter()
            .all(|(_, v)| v.starts_with(|c: char| c.is_ascii_digit())));
    }

    #[test]
    fn a_refusal_of_docker_has_its_own_words() {
        for (text, code) in [
            ("permission denied while trying to connect to the docker API at unix:///var/run/docker.sock", "docker_refused"),
            ("Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?", "docker_off"),
            ("write /var/lib/docker/tmp/x: no space left on device", "no_space"),
            ("Error response from daemon: something", "docker"),
        ] {
            assert_eq!(code_of(text), code, "{text}");
        }
    }
}
