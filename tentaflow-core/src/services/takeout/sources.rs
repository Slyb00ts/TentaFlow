// ===== File: services/takeout/sources.rs - what lies in the folders of the program, and what a takeout does with it =====
//
// Every folder and file the program keeps has a rule here, the way every table
// has one in `tables`. Something without a rule is not taken and is reported,
// so nothing is left behind in silence.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::buckets;
use super::databases;
use super::describe;
use super::files::{self, Named, Which};
use super::messages;
use super::place;
use super::processes;
use super::registers::{self, Kind};
use super::rows::Snapshot;
use super::run::Work;
use super::tables::{Group, Why};
use super::vectors;
use crate::bus::dlq::DLQ_TOPIC_PREFIX;
use crate::bus::topics::is_internal;
use crate::db::repository::tables::{TABLES_COPIES, TABLES_OWNER};
use crate::paths::{self, StorageCategory};
use crate::project_studio::ingest::VECTOR_NAMESPACE;
use crate::services::knowledge::scope::project_vector_scope;

/// What to do with one entry of a folder.
enum Rule {
    /// A database from the list in `tables`, and the folder of its tables.
    Database(&'static str, &'static str),
    /// The database of a module, with tables only the module knows.
    Module,
    /// Files under names of their own.
    Files(Group, &'static str, &'static str),
    /// A git repository.
    Code(Group, &'static str, &'static str),
    /// Files named by checksum. The list with their real names is in the
    /// database beside the folder, or in the main one.
    Stored(&'static [Listed], Option<&'static str>),
    /// A folder whose entries have rules.
    Inside(&'static [(&'static str, Rule)]),
    /// A folder of folders, one for every project, workspace or module.
    Each(&'static [(&'static str, Rule)]),
    /// A folder of databases of one kind.
    EachDatabase(&'static str),
    /// The log of a broker: a folder for every organization, topic and
    /// partition.
    Topics,
    /// Vectors. The main database says what is in there (`Found::vectors`).
    Vectors,
    Left(Why),
}

/// Which files, their group and folder in the takeout, and what they are.
type Listed = (Which, Group, &'static str, &'static str);

use Rule::*;

/// Directly in the folder of the program, beside the storage categories, which
/// may lie elsewhere.
const HOME: &[(&str, Rule)] = &[
    ("master.key", Left(Why::Secret)),
    ("tentanas-keys", Left(Why::Secret)),
    // Copies of settings of the module that manages disks.
    ("app-backups", Left(Why::Server)),
    ("config.toml", Left(Why::Server)),
    ("storage-paths.conf", Left(Why::Server)),
    ("storage-migration-pending.conf", Left(Why::Server)),
    ("logs", Left(Why::Working)),
    // Of the libraries the program works with, where its own folder is their home.
    (".cache", Left(Why::Working)),
    ("profiling", Left(Why::Working)),
    ("chromium", Left(Why::Program)),
    // Disks of virtual machines: whole files already, used while they run.
    ("tentavm", Left(Why::Apart)),
];

const DATA: &[(&str, Rule)] = &[
    ("tentaflow.db", Database("tentaflow.db", "")),
    ("projects.db", Database("projects.db", "")),
    ("projects", Each(PROJECT)),
    ("events.db", Database("events.db", "events")),
    ("ml_studio.db", Database("ml_studio.db", "ml-studio")),
    (
        "ml-studio",
        Inside(&[(
            "recog-datasets",
            Files(Group::Models, "datasets", "Images models were trained on"),
        )]),
    ),
    ("traffic-stats.db", Database("traffic-stats.db", "traffic")),
    (
        "api-requests.db",
        Database("api-requests.db", "api-requests"),
    ),
    // Results of jobs sent to flows, kept for a week for whoever sent them.
    ("flow-jobs", Left(Why::Working)),
    ("bus-log", EachDatabase("bus-log")),
    (
        "process-files",
        Stored(
            &[(
                Which::FormFiles,
                Group::Flows,
                "form-files",
                "Files added to forms",
            )],
            None,
        ),
    ),
    (
        "documents",
        Inside(&[(
            "generated",
            Stored(
                &[(
                    Which::Generated,
                    Group::Documents,
                    "generated",
                    "Generated documents",
                )],
                None,
            ),
        )]),
    ),
    (
        "legal",
        Files(Group::Documents, "legal", "Generated legal documents"),
    ),
    (
        "maps",
        Files(Group::Media, "maps", "Shapes of the scenes of maps"),
    ),
    ("code-studio", Each(WORKSPACE)),
    ("tls", Left(Why::Secret)),
    ("jobs.db", Left(Why::Working)),
    ("takeout.db", Left(Why::Working)),
    ("speech-training", Left(Why::Working)),
    ("packages", Left(Why::Program)),
    ("vision-workers.sock", Left(Why::Working)),
];

const PROJECT: &[(&str, Rule)] = &[
    ("project.db", Database("project.db", "")),
    (
        "files",
        Stored(
            &[
                (
                    Which::ProjectSources,
                    Group::Projects,
                    "sources",
                    "Sources of knowledge",
                ),
                (
                    Which::ProjectAttachments,
                    Group::Projects,
                    "attachments",
                    "Files added to tasks, tests and service reports",
                ),
            ],
            Some("project.db"),
        ),
    ),
    (
        "runs",
        Files(Group::Projects, "test-runs", "Files made by test runs"),
    ),
    ("vectors", Vectors),
];

const WORKSPACE: &[(&str, Rule)] = &[
    ("workspace.db", Database("workspace.db", "code")),
    (
        "repo",
        Code(
            Group::Projects,
            "code",
            "Code with its history, a git repository",
        ),
    ),
    // Of sessions, which only the person who runs them sees.
    ("worktrees", Left(Why::Private)),
    ("artifacts", Left(Why::Private)),
    ("vectors", Left(Why::Rebuilt)),
    ("toolchain-cache", Left(Why::Working)),
    ("tmp", Left(Why::Working)),
];

/// The folder of a module in an organization. One module has only some of these.
const MODULE: &[(&str, Rule)] = &[
    ("data.db", Module),
    ("tentabus.db", Database("tentabus.db", "")),
    ("tentanas.db", Database("tentanas.db", "")),
    ("tentavm.db", Database("tentavm.db", "")),
    ("tentaquant.db", Database("tentaquant.db", "")),
    ("benchmark.db", Database("benchmark.db", "")),
    ("code_studio.db", Database("code_studio.db", "")),
    ("access_log.db", Database("access_log.db", "")),
    ("token.key", Left(Why::Secret)),
    ("token.tmp", Left(Why::Secret)),
    // Made again from the files of the buckets.
    ("file_index.db", Left(Why::Rebuilt)),
    ("queries.db", Database("queries.db", "")),
    // The list of tables, with the secrets of the programs that use it. The
    // bucket of the tables has the same list in words.
    ("database", Left(Why::Secret)),
    ("installed.json", Left(Why::Working)),
    ("put-back", Left(Why::Working)),
    ("log", Topics),
    (
        "files",
        Inside(&[
            (
                "blobs",
                Stored(
                    &[(
                        Which::ModuleFiles,
                        Group::Addons,
                        "files",
                        "Files of the module",
                    )],
                    Some("../data.db"),
                ),
            ),
            ("files.db", Left(Why::Working)),
            ("staging", Left(Why::Working)),
            ("incoming", Left(Why::Working)),
            ("fetch", Left(Why::Working)),
        ]),
    ),
    (
        "documents",
        Inside(&[
            (
                "blobs",
                Stored(
                    &[(
                        Which::ModuleDocuments,
                        Group::Addons,
                        "documents",
                        "Files put into the module",
                    )],
                    Some("documents.db"),
                ),
            ),
            // Its rows are the list beside the files.
            ("documents.db", Left(Why::Working)),
            ("tmp", Left(Why::Working)),
        ]),
    ),
    ("vectors", Vectors),
    ("graph", Left(Why::Rebuilt)),
    ("knowledge", Left(Why::Rebuilt)),
];

const TEMPLATES: &[Listed] = &[(
    Which::Templates,
    Group::Documents,
    "templates",
    "Files of document templates",
)];

/// Everything a takeout of this server consists of.
pub struct Found {
    main: PathBuf,
    pub work: Vec<Work>,
    /// Paths without a rule.
    pub unknown: Vec<PathBuf>,
    /// Paths that stay, by reason.
    left: BTreeMap<Why, BTreeSet<PathBuf>>,
}

/// Looks through the folders of the program. `main` is the main database,
/// which the server may keep under another path, `node` is this server and
/// `user` is who takes everything out.
pub fn find(main: &Path, node: &str, user: &str) -> Result<Found> {
    let mut found = Found {
        main: main.to_path_buf(),
        work: Vec::new(),
        unknown: Vec::new(),
        left: BTreeMap::new(),
    };
    let home = paths::tentaflow_home();
    let data = paths::data_dir();
    let theirs: Vec<PathBuf> = paths::ALL_STORAGE_CATEGORIES
        .iter()
        .flat_map(|kind| [kind.default_dir(), paths::category_dir(*kind)])
        .collect();
    for (path, rule) in entries(home, HOME) {
        match rule {
            Some(rule) => found.entry(&path, rule, ""),
            None if theirs.contains(&path) => {}
            None => found.unknown.push(path),
        }
    }
    found.folder(&data, DATA, "");
    // It stays there also when the folder of data was moved.
    let training = StorageCategory::Data.default_dir().join("ml_studio.db");
    if data != StorageCategory::Data.default_dir() && training.is_file() {
        found.entry(&training, &Database("ml_studio.db", "ml-studio"), "");
    }
    if !place::same(main, &paths::database_path()) {
        found.entry(main, &Database("tentaflow.db", ""), "");
    }
    found.entry(&paths::blobs_dir(), &Stored(TEMPLATES, None), "");
    for (path, rule) in [
        (
            paths::recordings_dir(),
            Files(
                Group::Media,
                "recordings",
                "Recordings and images from cameras",
            ),
        ),
        (
            paths::ml_artifacts_dir(),
            Files(Group::Models, "trained", "Models trained here"),
        ),
        (paths::keys_dir(), Left(Why::Secret)),
        (paths::sync_dir(), Left(Why::Working)),
        (paths::cache_dir(), Left(Why::Working)),
        (paths::models_root(), Left(Why::Program)),
        (paths::containers_install_root(), Left(Why::Program)),
    ] {
        if path.exists() {
            found.entry(&path, &rule, "");
        }
    }
    let orgs = paths::orgs_dir();
    for org in folders(&orgs) {
        found.folder(&orgs.join(&org), &[("addons", Each(MODULE))], &org);
    }
    found.buckets(node)?;
    found.vectors()?;
    found.work.push(Work::Processes(processes::Source {
        database: main.to_path_buf(),
    }));
    found.registers(node, user)?;
    // First what the people of a new system need to sign in and start.
    found
        .work
        .sort_by_key(|work| !matches!(work, Work::Database(_)));
    Ok(found)
}

impl Found {
    /// What stays, for the description.
    pub fn left(&self) -> describe::Left {
        let shown = |path: &PathBuf| path.display().to_string();
        describe::Left {
            paths: self
                .left
                .iter()
                .map(|(why, paths)| (*why, paths.iter().map(shown).collect()))
                .collect(),
            unknown: self.unknown.iter().map(shown).collect(),
        }
    }

    fn folder(&mut self, dir: &Path, rules: &'static [(&'static str, Rule)], under: &str) {
        for (path, rule) in entries(dir, rules) {
            match rule {
                Some(rule) => self.entry(&path, rule, under),
                None => self.unknown.push(path),
            }
        }
    }

    fn entry(&mut self, path: &Path, rule: &Rule, under: &str) {
        match rule {
            Database(file, inside) => self.database(file, path, &join(under, inside)),
            Module => self.database(databases::MODULE, path, under),
            Files(group, inside, about) => {
                self.files(path, *group, &join(inside, under), about, Named::Folder);
            }
            Code(group, inside, about) => {
                self.files(path, *group, &join(inside, under), about, Named::Code);
            }
            Stored(lists, beside) => {
                let database = match beside {
                    Some(name) => path.with_file_name(name),
                    None => self.main.clone(),
                };
                for (which, group, inside, about) in *lists {
                    let named = Named::Table {
                        database: database.clone(),
                        which: *which,
                    };
                    self.files(path, *group, &join(under, inside), about, named);
                }
            }
            Inside(rules) => self.folder(path, rules, under),
            Each(rules) => {
                for name in folders(path) {
                    let inner = path.join(&name);
                    if name.starts_with('.') {
                        self.leave(Why::Working, &inner);
                    } else {
                        self.folder(&inner, rules, &join(under, &name));
                    }
                }
            }
            Topics => self.topics(path),
            EachDatabase(file) => {
                for (path, _) in entries(path, &[]) {
                    match path.file_stem().and_then(|name| name.to_str()) {
                        Some(name) if path.extension().is_some_and(|e| e == "db") => {
                            self.database(file, &path, &join(under, name));
                        }
                        _ => self.unknown.push(path),
                    }
                }
            }
            Vectors => {}
            Left(why) => self.leave(*why, path),
        }
    }

    fn leave(&mut self, why: Why, path: &Path) {
        self.left.entry(why).or_default().insert(path.to_path_buf());
    }

    /// Topics of the broker whose folder `log` is.
    fn topics(&mut self, log: &Path) {
        let instance = log.parent().and_then(Path::file_name);
        let Some(instance) = instance.and_then(|name| name.to_str()) else {
            return;
        };
        for org in folders(log) {
            for topic in folders(&log.join(&org)) {
                let folder = log.join(&org).join(&topic);
                // Messages nobody could take are somebody's data; the other
                // topics of this kind only serve the broker.
                if is_internal(&topic) && !topic.starts_with(DLQ_TOPIC_PREFIX) {
                    self.leave(Why::Working, &folder);
                    continue;
                }
                let partitions = folders(&folder)
                    .iter()
                    .filter_map(|name| name.strip_prefix('p')?.parse().ok())
                    .collect();
                self.work.push(Work::Messages(messages::Source {
                    under: format!("{instance}/{org}/{topic}"),
                    instance: instance.to_string(),
                    org: org.clone(),
                    topic,
                    partitions,
                    log: folder,
                }));
            }
        }
    }

    fn database(&mut self, file: &str, path: &Path, under: &str) {
        self.work.push(Work::Database(databases::Source {
            file: file.to_string(),
            path: path.to_path_buf(),
            under: under.to_string(),
        }));
    }

    fn files(&mut self, root: &Path, group: Group, under: &str, about: &str, named: Named) {
        self.work.push(Work::Files(files::Source {
            group,
            under: under.to_string(),
            about: about.to_string(),
            root: root.to_path_buf(),
            named,
        }));
    }

    /// The buckets this server keeps. Other servers of a cluster have theirs.
    fn buckets(&mut self, node: &str) -> Result<()> {
        let listed = Snapshot::open(&self.main)?.listed(
            "SELECT instance_id, bucket, home_node, owner_kind || ':' || owner_id \
             FROM s3_buckets ORDER BY 1, 2",
        )?;
        let stores: BTreeSet<&String> = listed.iter().map(|[store, ..]| store).collect();
        let many = stores.len() > 1;
        for [store, bucket, home, owner] in &listed {
            if home == node {
                let source = buckets::Source {
                    instance: store.clone(),
                    bucket: bucket.clone(),
                    under: if many {
                        format!("{store}/{bucket}")
                    } else {
                        bucket.clone()
                    },
                    without: (owner == TABLES_OWNER).then(|| format!("{TABLES_COPIES}/")),
                };
                if let Some(folder) = &source.without {
                    let folder = format!("{}/{folder}", source.place());
                    self.leave(Why::Secret, Path::new(folder.trim_end_matches('/')));
                }
                self.work.push(Work::Bucket(source));
            }
        }
        Ok(())
    }

    fn registers(&mut self, node: &str, user: &str) -> Result<()> {
        let listed = Snapshot::open(&self.main)?
            .listed("SELECT org_id, '', '', '' FROM organizations ORDER BY org_id")?;
        for [org, ..] in listed {
            self.work.extend(Kind::ALL.map(|kind| {
                Work::Register(registers::Source {
                    org: org.clone(),
                    kind,
                    user: user.to_string(),
                    node: node.to_string(),
                })
            }));
        }
        Ok(())
    }

    /// Search indexes of projects and modules. Those of entities, code and the
    /// like are made again from what is taken.
    fn vectors(&mut self) -> Result<()> {
        // About eleven signs for a number of a vector.
        let listed = Snapshot::open(&self.main)?.listed(
            "SELECT org_id, addon_id, namespace || char(10) || file_path, \
             CAST(count * dim * 11 AS TEXT) FROM addon_vector_namespaces ORDER BY 1, 2, 3",
        )?;
        let projects = paths::data_dir().join("projects");
        let of_projects: BTreeMap<String, String> = folders(&projects)
            .into_iter()
            .map(|id| (project_vector_scope(&id), id))
            .collect();
        for [org, scope, about, bytes] in listed {
            let (namespace, path) = about.split_once('\n').unwrap_or((&about, ""));
            let place = if namespace != VECTOR_NAMESPACE {
                None
            } else if let Some(project) = of_projects.get(&scope) {
                let database = projects.join(project).join("project.db");
                let place = (project.clone(), database);
                Some((Group::Projects, place, vectors::Named::Project))
            } else {
                let under = format!("{org}/{scope}");
                let database = paths::orgs_dir()
                    .join(&org)
                    .join("addons")
                    .join(&scope)
                    .join(databases::MODULE);
                numbers_vectors(&database).then_some((
                    Group::Addons,
                    (under, database),
                    vectors::Named::Module,
                ))
            };
            match place {
                Some((group, (under, database), named)) => {
                    self.work.push(Work::Vectors(vectors::Source {
                        group,
                        under,
                        namespace: namespace.to_string(),
                        org,
                        scope,
                        named,
                        database,
                        bytes: bytes.parse().unwrap_or(0),
                    }));
                }
                None => self.leave(Why::Rebuilt, Path::new(path)),
            }
        }
        Ok(())
    }
}

/// Whether a module keeps fragments with the numbers of their vectors.
fn numbers_vectors(database: &Path) -> bool {
    let columns = Snapshot::open(database).and_then(|snapshot| snapshot.columns("chunks"));
    columns.is_ok_and(|columns| {
        ["document_id", "chunk_index", "vector_ref"]
            .iter()
            .all(|wanted| columns.iter().any(|column| column.name == *wanted))
    })
}

/// What a folder holds, sorted, each with its rule. The side files of a
/// database belong to it.
fn entries(
    dir: &Path,
    rules: &'static [(&'static str, Rule)],
) -> Vec<(PathBuf, Option<&'static Rule>)> {
    let mut names: Vec<_> = match std::fs::read_dir(dir) {
        Ok(held) => held.flatten().map(|entry| entry.file_name()).collect(),
        Err(_) => return Vec::new(),
    };
    names.sort();
    names
        .into_iter()
        .filter(|name| {
            let name = name.to_string_lossy();
            !["-wal", "-shm", "-journal"].iter().any(|end| {
                name.strip_suffix(end)
                    .is_some_and(|name| dir.join(name).is_file())
            })
        })
        .map(|name| {
            let rule = rules.iter().find(|(known, _)| name == *known);
            (dir.join(&name), rule.map(|(_, rule)| rule))
        })
        .collect()
}

fn folders(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = match std::fs::read_dir(dir) {
        Ok(held) => held
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect(),
        Err(_) => return Vec::new(),
    };
    names.sort();
    names
}

fn join(folder: &str, name: &str) -> String {
    match (folder, name) {
        ("", _) => name.to_string(),
        (_, "") => folder.to_string(),
        _ => format!("{folder}/{name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A place the program writes to and no rule names would only turn up as
    /// "unknown" on somebody's server.
    #[test]
    fn every_place_the_program_names_has_a_rule() {
        let shape = regex::Regex::new(
            r#"(data_dir|tentaflow_home|ctx\.data_dir)(?:\(\))?\s*\.join\(\s*"([^"/]+)"#,
        )
        .unwrap();
        // Tests make these.
        let of_tests = [
            "escaped.txt",
            "slip-staging",
            "slip.zip",
            "nowe.db",
            "volume",
            "..",
        ];
        // The folder of synchronization, which has its own category.
        let elsewhere = ["sync"];
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut named = BTreeMap::new();
        for file in walkdir::WalkDir::new(&src).into_iter().flatten() {
            if file.path().extension().is_some_and(|end| end == "rs") {
                let text = std::fs::read_to_string(file.path()).unwrap();
                for found in shape.captures_iter(&text) {
                    named.insert(found[2].to_string(), file.path().to_path_buf());
                }
            }
        }
        assert!(named.len() > 20, "found {}", named.len());
        named.retain(|name, _| {
            !of_tests.contains(&name.as_str())
                && !elsewhere.contains(&name.as_str())
                && ![HOME, DATA, MODULE]
                    .iter()
                    .any(|rules| rules.iter().any(|(known, _)| known == name))
        });
        assert!(named.is_empty(), "no rule in sources.rs for {named:?}");
    }
}
