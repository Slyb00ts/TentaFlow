// ===== File: services/takeout/tables/modules.rs - what the takeout does with the tables of modules =====
//
// A module brings tables this program does not know. They are taken, unless
// they are its own bookkeeping or belong to single people: then only the
// module could say who else may see a row. Where that is known, for the modules
// that come with the program, it is written down here.

use std::collections::BTreeSet;

use anyhow::Result;

use super::{leave, private, take, Database, Fate, Group, Why};
use crate::services::takeout::rows::Snapshot;

/// Columns that name the one person a row belongs to.
const OWNERS: &[&str] = &["owner_user_id", "owner_id", "owner", "user_id"];

/// A module known by a table only it has.
struct Known {
    by: &'static str,
    /// Whether a table that is not listed is judged like one of any module.
    open: bool,
    tables: Database,
}

/// Notes somebody shared. The others are seen only by the person who wrote them.
const SHARED: &str = "IN (SELECT note_id FROM effective_note_shares WHERE revoked = 0)";

static KNOWN: &[Known] = &[
    Known {
        by: "note_shares",
        open: false,
        tables: Database {
            file: "notes",
            taken: &[(
                Group::Addons,
                &[
                    take("notes", "Shared notes")
                        .only("id", SHARED)
                        .owned("owner_user_id"),
                    take("note_view", "Shared notes: the text as Markdown").only("note_id", SHARED),
                    take("note_versions", "Shared notes: earlier versions").only("note_id", SHARED),
                    take("note_updates", "Shared notes: single changes").only("note_id", SHARED),
                    take("note_tags", "Shared notes: labels").only("note_id", SHARED),
                    take("note_wikilinks", "Shared notes: links").only("src_note_id", SHARED),
                    take("attachments", "Shared notes: added files").only("note_id", SHARED),
                    take("note_shares", "Who may read or edit a note").only("revoked", "= 0"),
                    take("folder_shares", "Who may read or edit a folder").only("revoked", "= 0"),
                    take("folders", "Shared folders of notes")
                        .only(
                            "id",
                            "IN (SELECT folder_id FROM folder_shares WHERE revoked = 0)",
                        )
                        .owned("owner_user_id"),
                ],
            )],
            private: &[],
            left: &[
                leave(
                    Why::Rebuilt,
                    &[
                        "entities",
                        "entity_merge_log",
                        "merge_suggestions",
                        "note_chunks",
                        "note_entities",
                        "note_inherited_shares",
                        "note_link_versions",
                        "note_links",
                        "note_title_aliases",
                        "note_title_norms",
                    ],
                ),
                leave(
                    Why::Working,
                    &[
                        "analysis_publish",
                        "analysis_queue",
                        "note_draft_key",
                        "note_drafts",
                        "note_feed_clock",
                        "note_feed_marks",
                        "note_feed_members",
                        "note_feed_removals",
                        "note_folder_changes",
                        "note_fts_keys",
                        "note_import_paths",
                        "note_knowledge_dirty",
                        "note_node",
                        "note_props_guard",
                        "note_purges",
                        "note_share_guard",
                        "note_share_notices",
                        "vector_outbox",
                    ],
                ),
            ],
        },
    },
    Known {
        by: "company_persons",
        open: true,
        tables: Database {
            file: "contacts",
            taken: &[(
                Group::Addons,
                &[
                    // `user_id` is the account of that person, not an owner.
                    take("persons", "People").csv(),
                    take("companies", "Companies").csv(),
                    take("smart_lists", "Shared lists of contacts")
                        .only("is_public", "= 1")
                        .owned("owner_user_id"),
                    take("smart_list_members", "Who is on the shared lists").only(
                        "list_id",
                        "IN (SELECT id FROM smart_lists WHERE is_public = 1)",
                    ),
                ],
            )],
            private: &[],
            left: &[],
        },
    },
];

impl Known {
    /// What is written here about a table; `None` = it is judged like one of
    /// any module.
    fn says(&self, table: &str) -> Option<Fate<'static>> {
        match self.tables.fate(table) {
            Fate::Left(Why::Unknown) if self.open => None,
            fate => Some(fate),
        }
    }
}

/// What happens to a table of a module that has the tables `all`.
pub fn fate<'a>(snapshot: &Snapshot, all: &[String], table: &'a str) -> Result<Fate<'a>> {
    let known = KNOWN
        .iter()
        .find(|known| all.iter().any(|name| name == known.by));
    if let Some(fate) = known.and_then(|known| known.says(table)) {
        return Ok(fate);
    }
    if table.starts_with("__tentaflow_") {
        return Ok(Fate::Left(Why::Working));
    }
    let owner = owner(snapshot, table)?;
    if owner.is_some() || is_of_a_private(snapshot, known, all, table)? {
        return Ok(Fate::Private(private(table, owner, "Of single people")));
    }
    Ok(Fate::Taken(
        Group::Addons,
        take(table, "Data of the module"),
    ))
}

fn owner(snapshot: &Snapshot, table: &str) -> Result<Option<&'static str>> {
    let columns = snapshot.columns(table)?;
    let has = |name: &str| columns.iter().any(|column| column.name == name);
    Ok(OWNERS.iter().copied().find(|owner| has(owner)))
}

/// Whether the rows of a table belong to rows only their owner sees: a message
/// is as private as its conversation, and so is an answer to that message.
fn is_of_a_private(
    snapshot: &Snapshot,
    known: Option<&Known>,
    all: &[String],
    table: &str,
) -> Result<bool> {
    let mut seen = BTreeSet::new();
    let mut ahead = vec![table.to_string()];
    while let Some(table) = ahead.pop() {
        for parent in parents(snapshot, all, &table)? {
            let is_private = match known.and_then(|known| known.says(&parent)) {
                Some(Fate::Private(_)) => true,
                Some(Fate::Taken(_, parent)) => parent.only.is_some(),
                Some(Fate::Left(_)) => false,
                None => {
                    if seen.insert(parent.clone()) {
                        ahead.push(parent.clone());
                    }
                    owner(snapshot, &parent)?.is_some()
                }
            };
            if is_private {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The tables the rows of `table` belong to: by its foreign keys, and for a
/// module that declares none by the names of its columns, as `room_id` says
/// `rooms`.
fn parents<'a>(snapshot: &Snapshot, all: &'a [String], table: &str) -> Result<Vec<&'a String>> {
    let mut names = snapshot.parents(table)?;
    for column in snapshot.columns(table)? {
        if let Some(one) = column.name.strip_suffix("_id") {
            names.extend([one.to_string(), format!("{one}s"), format!("{one}es")]);
            names.extend(one.strip_suffix('y').map(|one| format!("{one}ies")));
        }
    }
    let is_named = |table: &&String| names.iter().any(|name| name.eq_ignore_ascii_case(table));
    Ok(all.iter().filter(is_named).collect())
}

/// Makes the tables of a module the way it does itself.
#[cfg(test)]
pub fn migrate(conn: &rusqlite::Connection, module: &str) {
    let addons = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("addons");
    let mut files: Vec<_> = std::fs::read_dir(addons.join(module).join("migrations"))
        .unwrap()
        .map(|file| file.unwrap().path())
        .collect();
    files.sort();
    for file in files {
        conn.execute_batch(&std::fs::read_to_string(&file).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    fn module(make: impl FnOnce(&Connection)) -> (tempfile::TempDir, Snapshot) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        make(&conn);
        drop(conn);
        let snapshot = Snapshot::open(&path).unwrap();
        (dir, snapshot)
    }

    /// A new table of notes must be named here: it may hold notes nobody shared.
    #[test]
    fn every_table_of_notes_has_its_place() {
        let (_dir, snapshot) = module(|conn| migrate(conn, "notes"));
        let all = snapshot.tables().unwrap();
        for table in &all {
            let fate = fate(&snapshot, &all, table).unwrap();
            assert!(
                !matches!(fate, Fate::Left(Why::Unknown)),
                "{table} is not named"
            );
            if let Fate::Taken(_, table) = fate {
                snapshot
                    .write(&table, &mut Vec::new(), None, &mut |_| Ok(()))
                    .unwrap_or_else(|e| panic!("{}: {e:#}", table.name));
            }
        }
    }

    #[test]
    fn a_private_list_of_contacts_stays_with_everybody_on_it() {
        let (_dir, snapshot) = module(|conn| {
            migrate(conn, "contacts");
            conn.execute_batch(
                "INSERT INTO smart_lists(id, name, kind, owner_user_id, is_public, created_at, updated_at) VALUES
                   ('open', 'Oddział', 'manual', 'anna', 1, 0, 0), ('own', 'Moja', 'manual', 'jan', 0, 0, 0);
                 INSERT INTO smart_list_members VALUES('open', 'person', 'p-1', 0), ('own', 'person', 'p-2', 0);",
            )
            .unwrap();
        });
        let all = snapshot.tables().unwrap();
        for (table, people) in [("smart_lists", vec!["jan"]), ("smart_list_members", vec![])] {
            let Fate::Taken(_, table) = fate(&snapshot, &all, table).unwrap() else {
                panic!("{table} is not taken");
            };
            let mut rows = Vec::new();
            snapshot
                .write(&table, &mut rows, None, &mut |_| Ok(()))
                .unwrap();
            let rows = String::from_utf8(rows).unwrap();
            assert!(rows.contains("open") && !rows.contains("own\""), "{rows}");
            assert_eq!(snapshot.withheld(&table).unwrap(), 1);
            assert_eq!(snapshot.owners(&table).unwrap(), people);
        }
    }

    /// Of a module nobody described here only its tables say what is private.
    #[test]
    fn what_belongs_to_something_private_is_private_too() {
        let (_dir, snapshot) = module(|conn| {
            conn.execute_batch(
                "CREATE TABLE conversations(id TEXT PRIMARY KEY, owner_user_id TEXT);
                 CREATE TABLE messages(id TEXT PRIMARY KEY, talk TEXT REFERENCES Conversations(id), after TEXT REFERENCES messages(id));
                 CREATE TABLE answers(message TEXT REFERENCES messages(id), body TEXT);
                 CREATE TABLE drafts(conversation_id TEXT, body TEXT);
                 CREATE TABLE rooms(id TEXT PRIMARY KEY, name TEXT);
                 CREATE TABLE bookings(room_id TEXT REFERENCES rooms(id), day TEXT);",
            )
            .unwrap();
        });
        let all = snapshot.tables().unwrap();
        let taken: Vec<_> = all
            .iter()
            .filter(|table| matches!(fate(&snapshot, &all, table).unwrap(), Fate::Taken(..)))
            .collect();
        assert_eq!(taken, ["bookings", "rooms"]);
    }
}
