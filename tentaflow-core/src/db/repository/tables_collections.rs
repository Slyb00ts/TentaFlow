// =============================================================================
// File: db/repository/tables_collections.rs - the collections of "Tabele i
//       zapytania": what people call a schema of tables, who may do what in it,
//       and the queries people keep.
//
//       The records are on the node that runs the programs; the rights stand
//       with all others in `resource_permissions`. A schema without a record,
//       one that came back with a copy of the list for example, counts as
//       personal data nobody was named for yet.
// =============================================================================

use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde_json::json;

use super::access_changes::{change_rule_tx, By, NotThere, Rule};
use super::{acquire_read, resource_permissions, with_writer_tx};
use crate::db::DbPool;

/// `resource_permissions.resource_type` of a collection.
pub const COLLECTION: &str = "tables_collection";

/// Migration 267.
pub(crate) const CREATE: &str = "
CREATE TABLE tables_collections (
    collection_id TEXT PRIMARY KEY NOT NULL,
    schema_name TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    personal_data INTEGER NOT NULL,
    created_by TEXT NOT NULL,
    created_ms INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE tables_saved_queries (
    query_id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    sql TEXT NOT NULL,
    changed_ms INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX idx_tables_saved_queries_user ON tables_saved_queries(user_id);
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub id: String,
    /// The name in a query.
    pub schema: String,
    pub name: String,
    pub description: String,
    /// Only people named one by one may see it, never a group, and never an
    /// administrator just for being one.
    pub personal_data: bool,
    pub created_by: String,
    pub created_ms: i64,
}

/// What somebody may do in a collection; each level has the ones before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    View,
    Edit,
    /// Decides who may do what.
    Manage,
}

impl Level {
    pub const ALL: [Self; 3] = [Self::View, Self::Edit, Self::Manage];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Edit => "edit",
            Self::Manage => "manage",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.as_str() == text)
    }

    /// The action of `resource_permissions` it is kept as.
    fn action(self) -> &'static str {
        match self {
            Self::View => "read",
            Self::Edit => "write",
            Self::Manage => "admin",
        }
    }

    fn of_action(action: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.action() == action)
    }
}

/// A person or a group with a right to a collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// `user` or `group`.
    pub subject_type: String,
    pub subject_id: String,
    pub level: Level,
}

/// Why a change of a collection was refused, by the reason a page words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the schema has a collection already")]
    Taken,
    #[error("a collection with personal data is given to people, not to groups")]
    PeopleOnly,
    #[error("nobody would be left who decides about the collection")]
    LastManager,
}

impl Refused {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Taken => "tables_schema_taken",
            Self::PeopleOnly => "tables_people_only",
            Self::LastManager => "tables_last_manager",
        }
    }
}

const COLUMNS: &str =
    "collection_id, schema_name, name, description, personal_data, created_by, created_ms";

fn read(row: &Row<'_>) -> rusqlite::Result<Collection> {
    Ok(Collection {
        id: row.get(0)?,
        schema: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        personal_data: row.get(4)?,
        created_by: row.get(5)?,
        created_ms: row.get(6)?,
    })
}

pub fn collections(db: &DbPool) -> Result<Vec<Collection>> {
    let conn = acquire_read(db)?;
    let mut all = conn.prepare_cached(&format!("SELECT {COLUMNS} FROM tables_collections"))?;
    let found = all.query_map([], read)?.collect::<rusqlite::Result<_>>()?;
    Ok(found)
}

pub fn collection(db: &DbPool, id: &str) -> Result<Option<Collection>> {
    one(&*acquire_read(db)?, "collection_id", id)
}

fn one(conn: &Connection, column: &str, value: &str) -> Result<Option<Collection>> {
    let sql = format!("SELECT {COLUMNS} FROM tables_collections WHERE {column} = ?1");
    Ok(conn
        .prepare_cached(&sql)?
        .query_row([value], read)
        .optional()?)
}

/// What a person may do in a schema. `administers`: they administer the app.
pub fn level_in(
    db: &DbPool,
    schema: &str,
    user_id: &str,
    administers: bool,
) -> Result<Option<Level>> {
    let conn = acquire_read(db)?;
    match one(&conn, "schema_name", schema)? {
        Some(collection) => level(&conn, &collection, user_id, administers),
        None => Ok(None),
    }
}

/// What a person may do in `collection`.
pub fn level_of(
    db: &DbPool,
    collection: &Collection,
    user_id: &str,
    administers: bool,
) -> Result<Option<Level>> {
    level(&*acquire_read(db)?, collection, user_id, administers)
}

fn level(
    conn: &Connection,
    collection: &Collection,
    user_id: &str,
    administers: bool,
) -> Result<Option<Level>> {
    let mut rows = conn.prepare_cached(
        "SELECT action, access_level FROM resource_permissions \
         WHERE resource_type = ?1 AND resource_id = ?2 \
           AND ((subject_type = 'user' AND subject_id = ?3) \
             OR (?4 AND subject_type = 'group' AND subject_id IN \
                 (SELECT group_id FROM group_members WHERE user_id = ?3)))",
    )?;
    let groups_count = !collection.personal_data;
    let said = rows
        .query_map(
            params![COLLECTION, collection.id, user_id, groups_count],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Nothing of this app writes a refusal; one that is there is kept to.
    if said.iter().any(|(_, effect)| effect != "allow") {
        return Ok(None);
    }
    let named = said.iter().filter_map(|(a, _)| Level::of_action(a)).max();
    let as_administrator = (administers && !collection.personal_data).then_some(Level::Manage);
    Ok(named.max(as_administrator))
}

pub fn grants(db: &DbPool, collection_id: &str) -> Result<Vec<Grant>> {
    granted(&*acquire_read(db)?, collection_id)
}

/// Each person and group once, with the highest level it has.
fn granted(conn: &Connection, collection_id: &str) -> Result<Vec<Grant>> {
    let mut rows = conn.prepare_cached(
        "SELECT subject_type, subject_id, action FROM resource_permissions \
         WHERE resource_type = ?1 AND resource_id = ?2 AND access_level = 'allow' \
           AND subject_type IN ('user', 'group') ORDER BY subject_type DESC, subject_id",
    )?;
    let rows = rows
        .query_map(params![COLLECTION, collection_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?))
        })?
        .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
    let mut all: Vec<Grant> = Vec::new();
    for (subject_type, subject_id, action) in rows {
        let Some(level) = Level::of_action(&action) else {
            continue;
        };
        match all.last_mut() {
            Some(g) if g.subject_type == subject_type && g.subject_id == subject_id => {
                g.level = g.level.max(level)
            }
            _ => all.push(Grant {
                subject_type,
                subject_id,
                level,
            }),
        }
    }
    Ok(all)
}

/// Adds a collection; whoever made it decides about it. A record left by a
/// schema that is gone gives way, with its rights: `schema_is_new`.
pub fn add(db: &DbPool, by: By<'_>, new: &Collection, schema_is_new: bool) -> Result<()> {
    with_writer_tx(db, |tx| {
        if let Some(there) = one(tx, "schema_name", &new.schema)? {
            if !schema_is_new {
                bail!(Refused::Taken);
            }
            forget(tx, &there.id)?;
        }
        tx.execute(
            &format!("INSERT INTO tables_collections ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7)"),
            params![
                new.id,
                new.schema,
                new.name,
                new.description,
                new.personal_data,
                new.created_by,
                new.created_ms
            ],
        )?;
        let details = json!({ "schema": new.schema, "personal_data": new.personal_data });
        by.log(tx, "tables.collection.add", &about(new), details)?;
        let creator = Grant {
            subject_type: "user".into(),
            subject_id: new.created_by.clone(),
            level: Level::Manage,
        };
        put(tx, by, new, &creator, Some(Level::Manage))
    })
}

/// Changes what a collection is called and whether it has personal data. When
/// it has, the groups lose their rights to it.
pub fn change(db: &DbPool, by: By<'_>, now: &Collection) -> Result<()> {
    with_writer_tx(db, |tx| {
        let Some(before) = one(tx, "collection_id", &now.id)? else {
            bail!(NotThere("collection"));
        };
        tx.execute(
            "UPDATE tables_collections SET name = ?2, description = ?3, personal_data = ?4 \
             WHERE collection_id = ?1",
            params![now.id, now.name, now.description, now.personal_data],
        )?;
        let details = json!({
            "name": { "from": before.name, "to": now.name },
            "personal_data": { "from": before.personal_data, "to": now.personal_data },
        });
        by.log(tx, "tables.collection.change", &about(now), details)?;
        if now.personal_data {
            let groups = granted(tx, &now.id)?;
            for group in groups.iter().filter(|g| g.subject_type == "group") {
                put(tx, by, now, group, None)?;
            }
        }
        refuse_nobody(tx, now)
    })
}

/// Removes the record with every right to the collection.
pub fn remove(db: &DbPool, by: By<'_>, id: &str) -> Result<()> {
    with_writer_tx(db, |tx| {
        let Some(there) = one(tx, "collection_id", id)? else {
            bail!(NotThere("collection"));
        };
        forget(tx, id)?;
        let details = json!({ "schema": there.schema });
        by.log(tx, "tables.collection.remove", &about(&there), details)
    })
}

fn forget(tx: &Transaction<'_>, id: &str) -> Result<()> {
    resource_permissions::delete_resource_tx(tx, COLLECTION, id)?;
    tx.execute(
        "DELETE FROM tables_collections WHERE collection_id = ?1",
        [id],
    )?;
    Ok(())
}

/// Gives somebody `level` in a collection, or takes every right away.
pub fn grant(
    db: &DbPool,
    by: By<'_>,
    collection_id: &str,
    subject: (&str, &str),
    level: Option<Level>,
) -> Result<()> {
    with_writer_tx(db, |tx| {
        let Some(collection) = one(tx, "collection_id", collection_id)? else {
            bail!(NotThere("collection"));
        };
        if collection.personal_data && subject.0 != "user" && level.is_some() {
            bail!(Refused::PeopleOnly);
        }
        let whose = Grant {
            subject_type: subject.0.into(),
            subject_id: subject.1.into(),
            level: Level::View,
        };
        put(tx, by, &collection, &whose, level)?;
        refuse_nobody(tx, &collection)
    })
}

/// Somebody has to be able to give a right later. An administrator of the app
/// always is, but of a collection with personal data that must not be the
/// usual way.
fn refuse_nobody(tx: &Transaction<'_>, collection: &Collection) -> Result<()> {
    let all = granted(tx, &collection.id)?;
    if all.iter().any(|g| g.level == Level::Manage) {
        return Ok(());
    }
    bail!(Refused::LastManager)
}

/// One level for each person and group: the other actions go.
fn put(
    tx: &Transaction<'_>,
    by: By<'_>,
    collection: &Collection,
    whose: &Grant,
    level: Option<Level>,
) -> Result<()> {
    let about = about(collection);
    let rule = |of: Level| Rule {
        resource_type: COLLECTION,
        resource_id: &collection.id,
        subject_type: &whose.subject_type,
        subject_id: &whose.subject_id,
        action: Some(of.action()),
    };
    if let Some(level) = level {
        let entry = [("tables.access.set", about.as_str())];
        change_rule_tx(tx, by, &entry, &rule(level), Some("allow"))?;
    }
    for other in Level::ALL.into_iter().filter(|l| Some(*l) != level) {
        let entry = [("tables.access.clear", about.as_str())];
        change_rule_tx(tx, by, &entry, &rule(other), None)?;
    }
    Ok(())
}

fn about(collection: &Collection) -> String {
    format!("tables_collection:{}", collection.name)
}

// ---- the queries a person keeps -----------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedQuery {
    pub id: String,
    pub name: String,
    pub sql: String,
    pub changed_ms: i64,
}

pub fn saved_queries(db: &DbPool, user_id: &str) -> Result<Vec<SavedQuery>> {
    let conn = acquire_read(db)?;
    let mut all = conn.prepare_cached(
        "SELECT query_id, name, sql, changed_ms FROM tables_saved_queries \
         WHERE user_id = ?1 ORDER BY changed_ms DESC, query_id",
    )?;
    let found = all
        .query_map([user_id], |r| {
            Ok(SavedQuery {
                id: r.get(0)?,
                name: r.get(1)?,
                sql: r.get(2)?,
                changed_ms: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(found)
}

/// Keeps a query of `user_id`, or a changed one in its place. `false`: the id
/// is of somebody else's.
pub fn save_query(db: &DbPool, user_id: &str, query: &SavedQuery) -> Result<bool> {
    with_writer_tx(db, |tx| {
        let written = tx.execute(
            "INSERT INTO tables_saved_queries (query_id, user_id, name, sql, changed_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(query_id) DO UPDATE SET name = excluded.name, sql = excluded.sql, \
                 changed_ms = excluded.changed_ms WHERE user_id = excluded.user_id",
            params![query.id, user_id, query.name, query.sql, query.changed_ms],
        )?;
        Ok(written > 0)
    })
}

pub fn remove_query(db: &DbPool, user_id: &str, id: &str) -> Result<bool> {
    with_writer_tx(db, |tx| {
        let gone = tx.execute(
            "DELETE FROM tables_saved_queries WHERE query_id = ?1 AND user_id = ?2",
            [id, user_id],
        )?;
        Ok(gone > 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::repository;

    struct Place {
        db: DbPool,
        ewa: String,
        jan: String,
        doctors: String,
    }

    impl Place {
        fn new() -> Self {
            let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
            let person =
                |name: &str| repository::create_user_account(&db, name, "hash", name, "").unwrap();
            let (ewa, jan) = (person("ewa"), person("jan"));
            let doctors = repository::create_group(&db, "Lekarze", "").unwrap();
            repository::add_user_to_group(&db, &doctors, &jan).unwrap();
            Self {
                db,
                ewa,
                jan,
                doctors,
            }
        }

        fn by(&self) -> By<'_> {
            By {
                user_id: Some(&self.ewa),
                ..Default::default()
            }
        }

        fn collection(&self, id: &str, personal_data: bool) -> Collection {
            let new = Collection {
                id: id.into(),
                schema: "onkologia".into(),
                name: "Onkologia".into(),
                description: String::new(),
                personal_data,
                created_by: self.ewa.clone(),
                created_ms: 1,
            };
            add(&self.db, self.by(), &new, true).unwrap();
            new
        }

        fn level(&self, user: &str, administers: bool) -> Option<Level> {
            level_in(&self.db, "onkologia", user, administers).unwrap()
        }

        fn give(&self, subject: (&str, &str), level: Option<Level>) -> Result<()> {
            grant(&self.db, self.by(), "c-1", subject, level)
        }
    }

    fn refused(done: Result<()>) -> Refused {
        *done.unwrap_err().downcast_ref::<Refused>().unwrap()
    }

    #[test]
    fn a_new_collection_is_seen_by_who_made_it_and_by_the_administrator() {
        let place = Place::new();
        assert_eq!(place.level(&place.ewa, true), None, "a schema of nobody");
        place.collection("c-1", false);
        assert_eq!(place.level(&place.ewa, false), Some(Level::Manage));
        assert_eq!(place.level(&place.jan, false), None);
        assert_eq!(place.level(&place.jan, true), Some(Level::Manage));

        place
            .give(("group", &place.doctors), Some(Level::View))
            .unwrap();
        assert_eq!(place.level(&place.jan, false), Some(Level::View));
        place.give(("user", &place.jan), Some(Level::Edit)).unwrap();
        assert_eq!(place.level(&place.jan, false), Some(Level::Edit));
        place.give(("user", &place.jan), Some(Level::View)).unwrap();
        assert_eq!(place.level(&place.jan, false), Some(Level::View), "less");
        place.give(("user", &place.jan), None).unwrap();
        place.give(("group", &place.doctors), None).unwrap();
        assert_eq!(place.level(&place.jan, false), None);

        let nobody = refused(place.give(("user", &place.ewa), None));
        assert_eq!(nobody, Refused::LastManager);
        assert_eq!(place.level(&place.ewa, false), Some(Level::Manage));
    }

    #[test]
    fn personal_data_is_for_people_named_one_by_one() {
        let place = Place::new();
        let mut collection = place.collection("c-1", false);
        place
            .give(("group", &place.doctors), Some(Level::View))
            .unwrap();
        collection.personal_data = true;
        change(&place.db, place.by(), &collection).unwrap();
        assert_eq!(place.level(&place.jan, false), None, "the group lost it");
        assert_eq!(place.level(&place.jan, true), None, "nor an administrator");
        let group = refused(place.give(("group", &place.doctors), Some(Level::View)));
        assert_eq!(group, Refused::PeopleOnly);
        place.give(("user", &place.jan), Some(Level::View)).unwrap();
        assert_eq!(place.level(&place.jan, false), Some(Level::View));
    }

    #[test]
    fn a_new_schema_under_an_old_name_starts_without_the_old_rights() {
        let place = Place::new();
        let old = place.collection("c-1", false);
        place.give(("user", &place.jan), Some(Level::Edit)).unwrap();
        let mut new = old.clone();
        new.id = "c-2".into();
        assert_eq!(
            refused(add(&place.db, place.by(), &new, false)),
            Refused::Taken
        );
        add(&place.db, place.by(), &new, true).unwrap();
        assert_eq!(place.level(&place.jan, false), None);
        assert!(grants(&place.db, "c-1").unwrap().is_empty());
    }

    #[test]
    fn nobody_changes_the_query_of_somebody_else() {
        let place = Place::new();
        let mut query = SavedQuery {
            id: "q-1".into(),
            name: "Liczba badań".into(),
            sql: "SELECT 1".into(),
            changed_ms: 1,
        };
        assert!(save_query(&place.db, &place.ewa, &query).unwrap());
        query.sql = "SELECT 2".into();
        assert!(!save_query(&place.db, &place.jan, &query).unwrap());
        assert!(!remove_query(&place.db, &place.jan, "q-1").unwrap());
        assert_eq!(
            saved_queries(&place.db, &place.ewa).unwrap()[0].sql,
            "SELECT 1"
        );
        assert!(saved_queries(&place.db, &place.jan).unwrap().is_empty());
        assert!(remove_query(&place.db, &place.ewa, "q-1").unwrap());
    }
}
