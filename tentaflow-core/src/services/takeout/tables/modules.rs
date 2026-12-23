// ===== File: services/takeout/tables/modules.rs - what the takeout does with the tables of modules =====
//
// A module brings tables this program does not know. They are taken, unless
// they are its own bookkeeping or belong to single people: then only the
// module could say who else may see a row. Where that is known, for the modules
// that come with the program, it is written down here.

use super::{leave, private, take, Database, Fate, Group, Why};
use crate::services::takeout::rows::Column;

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
                    take("notes", "Shared notes").only("id", SHARED),
                    take("note_view", "Shared notes: the text as Markdown").only("note_id", SHARED),
                    take("note_versions", "Shared notes: earlier versions").only("note_id", SHARED),
                    take("note_updates", "Shared notes: single changes").only("note_id", SHARED),
                    take("note_tags", "Shared notes: labels").only("note_id", SHARED),
                    take("note_wikilinks", "Shared notes: links").only("src_note_id", SHARED),
                    take("attachments", "Shared notes: added files").only("note_id", SHARED),
                    take("note_shares", "Who may read or edit a note").only("revoked", "= 0"),
                    take("folder_shares", "Who may read or edit a folder").only("revoked", "= 0"),
                    take("folders", "Shared folders of notes").only(
                        "id",
                        "IN (SELECT folder_id FROM folder_shares WHERE revoked = 0)",
                    ),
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
                    take("smart_lists", "Shared lists of contacts").only("is_public", "= 1"),
                ],
            )],
            private: &[],
            left: &[],
        },
    },
];

/// What happens to a table of a module with these tables.
pub fn fate<'a>(all: &[String], table: &'a str, columns: &[Column]) -> Fate<'a> {
    let known = KNOWN
        .iter()
        .find(|known| all.iter().any(|name| name == known.by));
    if let Some(known) = known {
        match known.tables.fate(table) {
            Fate::Left(Why::Unknown) if known.open => {}
            fate => return fate,
        }
    }
    if table.starts_with("__tentaflow_") {
        return Fate::Left(Why::Working);
    }
    let owner = OWNERS
        .iter()
        .find(|owner| columns.iter().any(|column| column.name == **owner));
    match owner {
        Some(owner) => Fate::Private(private(table, Some(owner), "Of single people")),
        None => Fate::Taken(Group::Addons, take(table, "Data of the module")),
    }
}

/// Makes the tables of notes the way the module does.
#[cfg(test)]
pub fn migrate_notes(conn: &rusqlite::Connection) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/addons/notes/migrations");
    let mut files: Vec<_> = std::fs::read_dir(dir)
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
    use super::*;

    /// A new table of notes must be named here: it may hold notes nobody shared.
    #[test]
    fn every_table_of_notes_has_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        migrate_notes(&conn);
        let snapshot = crate::services::takeout::rows::Snapshot::open(&path).unwrap();
        let all = snapshot.tables().unwrap();
        for table in &all {
            let columns = snapshot.columns(table).unwrap();
            let fate = fate(&all, table, &columns);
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
}
