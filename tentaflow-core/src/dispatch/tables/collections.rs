// =============================================================================
// File: dispatch/tables/collections.rs - collections of tables, who may do what
//       in them, and what a table is like.
//
//       A collection the person may not see is answered like one that is not
//       there. An administrator of the app gives rights to every collection,
//       but reads one with personal data only when named in it.
// =============================================================================

use std::collections::HashMap;

use tentaflow_protocol::tables::{
    TablesAbout, TablesChange, TablesCollection, TablesColumn, TablesGrant, TablesPayload as P,
    TablesTable, TablesWho,
};
use tentaflow_tables::catalog::{self, Described, Dropped, Kind};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use super::*;
use crate::db::repository::access_changes::{By, NotThere};
use crate::db::repository::tables_collections::{self as records, Collection, Level, Refused};
use crate::services::org_structure::import::columns::fold;

const NAME_LETTERS: usize = 100;
const DESCRIPTION_LETTERS: usize = 1_000;
/// Most people and groups in one answer.
const MOST_FOUND: usize = 20;
/// Fewer letters would list half of the organization.
const FIND_FROM: usize = 2;

/// A person who may use the app.
pub(super) struct Who<'a> {
    ctx: &'a HandlerContext,
    instance: String,
    org_id: &'a str,
    pub(super) user_id: &'a str,
    pub(super) administers: bool,
}

impl<'a> Who<'a> {
    pub(super) fn of(ctx: &'a HandlerContext) -> Result<Self, ProtocolError> {
        let instance = require(ctx, "tables.use")?;
        let org = ctx.org_context.as_ref().ok_or_else(|| {
            ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required")
        })?;
        Ok(Self {
            ctx,
            instance,
            org_id: &org.org_id,
            user_id: &org.user_id,
            administers: require(ctx, "tables.admin").is_ok(),
        })
    }

    fn change<T>(
        &self,
        work: impl FnOnce(By<'_>) -> anyhow::Result<T>,
    ) -> Result<T, ProtocolError> {
        let node = crate::s3::local_node_id();
        let by = By {
            user_id: Some(self.user_id),
            node_id: Some(&node),
            module: Some(&self.instance),
        };
        work(by).map_err(|e| match e.downcast_ref::<Refused>() {
            Some(why) => ProtocolError::new(ProtocolErrorCode::Conflict, why.to_string())
                .because(why.reason(), NOTHING),
            None if e.is::<NotThere>() => not_there(),
            None => refused(e),
        })
    }

    pub(super) fn level(&self, collection: &Collection) -> Result<Option<Level>, ProtocolError> {
        records::level_of(
            &self.ctx.state.db,
            collection,
            self.user_id,
            self.administers,
        )
        .map_err(refused)
    }

    /// A collection the person may do `level` in.
    pub(super) fn collection(&self, id: &str, level: Level) -> Result<Collection, ProtocolError> {
        let found = records::collection(&self.ctx.state.db, id).map_err(refused)?;
        let found = found.ok_or_else(not_there)?;
        match self.level(&found)? {
            None => Err(not_there()),
            Some(has) if has < level => Err(ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                "the person may only read the collection",
            )
            .because("tables_level", [("level", level.as_str())])),
            Some(_) => Ok(found),
        }
    }

    /// A collection whose rights the person may change.
    fn decides(&self, id: &str) -> Result<Collection, ProtocolError> {
        let found = records::collection(&self.ctx.state.db, id).map_err(refused)?;
        match found.filter(|_| self.administers) {
            Some(found) => Ok(found),
            None => self.collection(id, Level::Manage),
        }
    }
}

pub(super) fn not_there() -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::NotFound, "no such collection or table")
        .because("tables_not_there", NOTHING)
}

/// The programs, while they work.
pub(super) fn answering() -> Result<std::sync::Arc<Service>, ProtocolError> {
    let service = working()?;
    let status = service.status();
    if status.works {
        return Ok(service);
    }
    let why = status.trouble;
    Err(trouble(why.unwrap_or_else(|| Trouble::new("starting", ""))))
}

pub(super) fn of_catalog(e: anyhow::Error) -> ProtocolError {
    trouble(Trouble::new("catalog", format!("{e:#}")))
}

pub(super) async fn list(ctx: &HandlerContext) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let schemas = answering()?.catalog.schemas().await.map_err(of_catalog)?;
    let mut records: HashMap<String, Collection> = records::collections(&ctx.state.db)
        .map_err(refused)?
        .into_iter()
        .map(|c| (c.schema.clone(), c))
        .collect();
    let mut collections = Vec::new();
    for schema in schemas {
        let Some(c) = records.remove(&schema) else {
            if who.administers {
                collections.push(TablesCollection {
                    collection_id: String::new(),
                    name: schema.clone(),
                    schema,
                    description: String::new(),
                    personal_data: true,
                    level: None,
                });
            }
            continue;
        };
        let level = who.level(&c)?;
        if level.is_some() || who.administers {
            collections.push(TablesCollection {
                collection_id: c.id,
                schema: c.schema,
                name: c.name,
                description: c.description,
                personal_data: c.personal_data,
                level: level.map(|l| l.as_str().into()),
            });
        }
    }
    collections.sort_by_key(|c| c.name.to_lowercase());
    Ok(P::CollectionListResponse { collections })
}

fn invalid(field: &str) -> ProtocolError {
    ProtocolError::bad_request(format!("{field} is empty or too long"))
        .because("invalid", [("field", field)])
}

fn checked(about: &TablesAbout) -> Result<TablesAbout, ProtocolError> {
    let name = about.name.trim();
    let description = about.description.trim();
    if name.is_empty() || name.chars().count() > NAME_LETTERS {
        return Err(invalid("name"));
    }
    if description.chars().count() > DESCRIPTION_LETTERS {
        return Err(invalid("description"));
    }
    Ok(TablesAbout {
        name: name.to_string(),
        description: description.to_string(),
        personal_data: about.personal_data,
    })
}

/// The name of a schema for a query, from what people call the collection:
/// "Onkologia 2026" is `onkologia_2026`.
fn schema_for(name: &str, taken: &[String]) -> String {
    let name: String = name.nfd().filter(|c| !is_combining_mark(*c)).collect();
    let words = name.split(|c: char| !c.is_alphanumeric()).map(fold);
    let ascii = |w: String| w.chars().filter(char::is_ascii_alphanumeric).collect();
    let words: Vec<String> = words
        .map(ascii)
        .filter(|w: &String| !w.is_empty())
        .collect();
    let mut base = words.join("_");
    if !base.starts_with(|c: char| c.is_ascii_lowercase()) || base == "information_schema" {
        base = format!("zbior_{base}").trim_end_matches('_').to_string();
    }
    let free = |name: &String| !taken.contains(name);
    let numbered = (2..).map(|n| format!("{base}_{n}"));
    let mut all = std::iter::once(base.clone()).chain(numbered);
    all.find(free).unwrap_or(base)
}

pub(super) async fn add(
    ctx: &HandlerContext,
    schema: Option<&str>,
    about: &TablesAbout,
) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let about = checked(about)?;
    let catalog = &answering()?.catalog;
    let there = catalog.schemas().await.map_err(of_catalog)?;
    let (schema, is_new) = match schema {
        // One nobody decides about yet: who may read it is not for anybody
        // who finds its name.
        Some(schema) => {
            require(ctx, "tables.admin")?;
            if !there.iter().any(|s| s == schema) {
                return Err(not_there());
            }
            (schema.to_string(), false)
        }
        None => (schema_for(&about.name, &there), true),
    };
    if is_new {
        catalog.add_schema(&schema).await.map_err(of_catalog)?;
    }
    let new = Collection {
        id: uuid::Uuid::new_v4().to_string(),
        schema,
        name: about.name,
        description: about.description,
        personal_data: about.personal_data,
        created_by: who.user_id.to_string(),
        created_ms: chrono::Utc::now().timestamp_millis(),
    };
    let added = who.change(|by| records::add(&ctx.state.db, by, &new, is_new));
    if added.is_err() && is_new {
        if let Err(e) = catalog.remove_schema(&new.schema).await {
            tracing::warn!("tables: an empty schema stays: {e:#}");
        }
    }
    added?;
    Ok(P::CollectionAddResponse {
        collection_id: new.id,
    })
}

pub(super) fn change(
    ctx: &HandlerContext,
    id: &str,
    about: &TablesAbout,
) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let about = checked(about)?;
    let now = Collection {
        name: about.name,
        description: about.description,
        personal_data: about.personal_data,
        ..who.decides(id)?
    };
    who.change(|by| records::change(&ctx.state.db, by, &now))?;
    Ok(P::DoneResponse {})
}

/// Until when (Unix ms) a collection without tables keeps its schema: a table
/// dropped from it can be taken back for a week, and the catalog keeps the
/// schema for it till then. `None`: nothing holds it.
fn held_until(schema: &str, dropped: &[Dropped], now_ms: i64) -> Option<i64> {
    // A time that does not read holds it at most a week from now.
    let longest = now_ms + catalog::DROPPED_KEPT_SECS as i64 * 1000;
    let until = |d: &Dropped| d.kept_until_ms().unwrap_or(longest);
    dropped
        .iter()
        .filter(|d| d.schema == schema)
        .map(until)
        .max()
}

pub(super) async fn remove(ctx: &HandlerContext, id: &str) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let there = who.decides(id)?;
    let catalog = &answering()?.catalog;
    if !catalog
        .names(&there.schema)
        .await
        .map_err(of_catalog)?
        .is_empty()
    {
        return Err(
            ProtocolError::new(ProtocolErrorCode::Conflict, "the collection has tables")
                .because("tables_collection_full", NOTHING),
        );
    }
    let dropped = catalog.dropped().await.map_err(of_catalog)?;
    let now = chrono::Utc::now().timestamp_millis();
    if let Some(until) = held_until(&there.schema, &dropped, now) {
        let until = until.to_string();
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "a table dropped from the collection can still be taken back",
        )
        .because("tables_collection_dropped", [("until_ms", until.as_str())]));
    }
    let gone = catalog.remove_schema(&there.schema).await;
    gone.map_err(of_catalog)?;
    who.change(|by| records::remove(&ctx.state.db, by, id))?;
    Ok(P::DoneResponse {})
}

// ---- who may do what ----------------------------------------------------------

pub(super) fn access(ctx: &HandlerContext, id: &str) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    who.decides(id)?;
    let db = &ctx.state.db;
    let named = |g: records::Grant| {
        let name = match g.subject_type.as_str() {
            "group" => repository::get_group_by_id(db, &g.subject_id)?.map(|g| g.name),
            _ => repository::get_user_account_by_id(db, &g.subject_id)?
                .map(|u| called(&u.display_name, u.username)),
        };
        Ok(TablesGrant {
            name: name.unwrap_or_else(|| g.subject_id.clone()),
            subject_type: g.subject_type,
            subject_id: g.subject_id,
            level: g.level.as_str().into(),
        })
    };
    let grants = records::grants(db, id).map_err(refused)?;
    let grants: anyhow::Result<Vec<_>> = grants.into_iter().map(named).collect();
    Ok(P::AccessListResponse {
        grants: grants.map_err(refused)?,
    })
}

pub(super) fn give(
    ctx: &HandlerContext,
    id: &str,
    subject: (&str, &str),
    level: Option<&str>,
) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    who.decides(id)?;
    let level = match level {
        Some(text) => Some(Level::parse(text).ok_or_else(|| invalid("level"))?),
        None => None,
    };
    // Somebody who left the organization can still lose a right.
    let ours = matches!(subject.0, "user" | "group")
        && (level.is_none()
            || crate::dispatch::s3::in_organization(ctx, who.org_id, subject.0, subject.1)?);
    if !ours {
        return Err(ProtocolError::bad_request("no such person or group")
            .because("invalid", [("field", "subject_id")]));
    }
    who.change(|by| records::grant(&ctx.state.db, by, id, subject, level))?;
    Ok(P::DoneResponse {})
}

/// People and groups of the organization, for whoever gives rights to some
/// collection: the administrators of the app and those who run a collection.
pub(super) fn who_find(ctx: &HandlerContext, text: &str) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let db = &ctx.state.db;
    if !who.administers {
        let all = records::collections(db).map_err(refused)?;
        let mut runs_one = false;
        for c in &all {
            runs_one = runs_one || who.level(c)? == Some(Level::Manage);
        }
        if !runs_one {
            return Err(ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                "the person runs no collection",
            )
            .because("tables_level", [("level", Level::Manage.as_str())]));
        }
    }
    let text = text.trim().to_lowercase();
    if text.chars().count() < FIND_FROM {
        return Err(invalid("text"));
    }
    let users = repository::list_org_user_names(db, who.org_id).map_err(refused)?;
    let groups = repository::list_org_groups(db, who.org_id).map_err(refused)?;
    let people = users.into_iter().map(|(id, name, login)| TablesWho {
        subject_type: "user".into(),
        subject_id: id,
        name: called(&name, login.clone()),
        login,
    });
    let groups = groups.into_iter().map(|g| TablesWho {
        subject_type: "group".into(),
        subject_id: g.id,
        name: g.name,
        login: String::new(),
    });
    let (found, more) = matching(people.chain(groups), &text);
    Ok(P::WhoFindResponse { found, more })
}

/// What a person is called on the screen: their name, or the login of
/// somebody without one.
fn called(name: &str, login: String) -> String {
    match name.trim() {
        "" => login,
        name => name.to_string(),
    }
}

/// Those whose name or login has `text` (in lower case), the ones with a word
/// that begins with it first, and whether more would match.
fn matching(all: impl Iterator<Item = TablesWho>, text: &str) -> (Vec<TablesWho>, bool) {
    let mut found: Vec<((bool, String), TablesWho)> = all
        .filter_map(|w| {
            let (name, login) = (w.name.to_lowercase(), w.login.to_lowercase());
            let begins = login.starts_with(text)
                || name.split_whitespace().any(|word| word.starts_with(text));
            let has = begins || name.contains(text) || login.contains(text);
            has.then_some(((!begins, name), w))
        })
        .collect();
    found.sort_by(|(a, _), (b, _)| a.cmp(b));
    let more = found.len() > MOST_FOUND;
    (
        found.into_iter().take(MOST_FOUND).map(|(_, w)| w).collect(),
        more,
    )
}

// ---- tables -------------------------------------------------------------------

pub(super) async fn tables(ctx: &HandlerContext, id: &str) -> Result<P, ProtocolError> {
    let there = Who::of(ctx)?.collection(id, Level::View)?;
    let names = answering()?.catalog.names(&there.schema).await;
    let mut tables = names.map_err(of_catalog)?;
    tables.sort();
    Ok(P::TableListResponse { tables })
}

/// A table of a collection the person may read.
pub(super) async fn described(
    who: &Who<'_>,
    id: &str,
    table: &str,
) -> Result<(Collection, Described), ProtocolError> {
    let there = who.collection(id, Level::View)?;
    let catalog = &answering()?.catalog;
    let names = catalog.names(&there.schema).await.map_err(of_catalog)?;
    if !names.iter().any(|n| n == table) {
        return Err(not_there());
    }
    let table = catalog.describe(&there.schema, table).await;
    Ok((there, table.map_err(of_catalog)?))
}

pub(super) async fn table(ctx: &HandlerContext, id: &str, name: &str) -> Result<P, ProtocolError> {
    let (_, told) = described(&Who::of(ctx)?, id, name).await?;
    let column = |c: catalog::Column| {
        let file = c.kind == Kind::File;
        let (kind, plain) = match c.kind {
            Kind::Text => ("varchar".to_string(), true),
            Kind::Plain(kind) => (kind, true),
            Kind::Bytes => ("varbinary".to_string(), false),
            Kind::Nested(kind) => (kind.to_string(), false),
            Kind::File => ("row".to_string(), false),
        };
        TablesColumn {
            name: c.name,
            kind,
            description: c.comment,
            plain,
            file,
        }
    };
    let change = |c: &catalog::Change| TablesChange {
        change_id: c.id.to_string(),
        made_ms: c.made_ms,
        what: c.what.clone(),
        added_rows: c.added_rows,
        removed_rows: c.removed_rows,
        rows: c.rows,
    };
    // A table put back to an earlier state is shown by that one.
    let (now, before): (Vec<_>, Vec<_>) = told.changes.iter().partition(|c| Some(c.id) == told.now);
    Ok(P::TableResponse {
        table: TablesTable {
            name: name.to_string(),
            description: told.comment,
            columns: told.columns.into_iter().map(column).collect(),
            changes: now.into_iter().chain(before).map(change).collect(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_collection_has_a_name_a_query_takes_without_quotes() {
        let taken = ["onkologia".to_string(), "onkologia_2".to_string()];
        for (name, schema) in [
            ("Żywienie i łóżka", "zywienie_i_lozka"),
            ("Onkologia", "onkologia_3"),
            ("2026: wyniki", "zbior_2026_wyniki"),
            ("Übersicht", "ubersicht"),
            ("Ω", "zbior"),
            ("Information schema", "zbior_information_schema"),
        ] {
            assert_eq!(schema_for(name, &taken), schema);
        }
    }

    fn who(subject_type: &str, name: &str, login: &str) -> TablesWho {
        TablesWho {
            subject_type: subject_type.into(),
            subject_id: format!("{subject_type}-{login}{name}"),
            name: name.into(),
            login: login.into(),
        }
    }

    #[test]
    fn people_and_groups_whose_word_begins_with_the_letters_come_first() {
        let all = [
            who("user", "Ewa Makowska", "emakowska"),
            who("user", "Jan Kowalski", "jkowalski"),
            who("user", "Marek Nowak", "mnowak"),
            who("group", "Koordynatorzy badań", ""),
            who("user", "Adam Zieliński", "kozie"),
        ];
        let (found, more) = matching(all.into_iter(), "ko");
        let names: Vec<_> = found.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Adam Zieliński",
                "Jan Kowalski",
                "Koordynatorzy badań",
                "Ewa Makowska"
            ]
        );
        assert!(!more);
    }

    #[test]
    fn an_answer_holds_twenty_and_says_that_more_would_match() {
        let all = (0..25).map(|n| who("user", &format!("Osoba {n:02}"), &format!("o{n}")));
        let (found, more) = matching(all, "osoba");
        assert_eq!(found.len(), MOST_FOUND);
        assert_eq!(found[0].name, "Osoba 00");
        assert!(more);
        let (found, more) = matching(
            (0..3).map(|n| who("user", &format!("Osoba {n}"), "")),
            "osoba",
        );
        assert_eq!((found.len(), more), (3, false));
    }

    #[test]
    fn a_collection_is_held_while_a_table_dropped_from_it_can_come_back() {
        let dropped = |schema: &str, at: &str| Dropped {
            id: format!("{schema}-{at}"),
            schema: schema.into(),
            name: "ekg".into(),
            at: at.into(),
        };
        let week = 7 * 24 * 3600 * 1000;
        let all = [
            dropped("kardiologia", "2026-12-20T10:00:00Z"),
            dropped("kardiologia", "2026-12-24T10:00:00Z"),
            dropped("onkologia", "2026-12-25T10:00:00Z"),
        ];
        let last = 1_798_106_400_000;
        assert_eq!(
            held_until("kardiologia", &all, 0),
            Some(last + week),
            "the last one dropped"
        );
        assert_eq!(held_until("neurologia", &all, 0), None);
        let unreadable = [dropped("kardiologia", "wczoraj")];
        assert_eq!(
            held_until("kardiologia", &unreadable, 5),
            Some(5 + week),
            "at most a week from now"
        );
    }

    /// Whoever gives a right picks a person by name, so the list of rights
    /// names them the same way: by the name, by the login only without one.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_list_of_rights_names_people_as_the_search_does() {
        use crate::dispatch::app_gate::test_support;
        use crate::dispatch::s3::live::Live;

        let live = Live::start("names");
        let instance = test_support::install_app_instance(&live.state, PACKAGE_ID, "names", &[]);
        for permission in ["tables.use", "tables.admin"] {
            test_support::grant(&live.state, &instance, &live.admin, permission);
        }
        let db = &live.state.db;
        let named = live.user("anna.nowak", &[]);
        let nameless = live.user("j.bez", &[]);
        let sql = "UPDATE user_accounts SET display_name = ?2 WHERE id = ?1";
        for (id, name) in [(&named, "Anna Nowak"), (&nameless, " ")] {
            db.write()
                .unwrap()
                .execute(sql, [id.as_str(), name])
                .unwrap();
        }
        let collection = Collection {
            id: "c-1".into(),
            schema: "onkologia".into(),
            name: "Onkologia".into(),
            description: String::new(),
            personal_data: true,
            created_by: live.admin.clone(),
            created_ms: 1,
        };
        records::add(db, By::default(), &collection, true).unwrap();
        for id in [&named, &nameless] {
            records::grant(
                db,
                By::default(),
                "c-1",
                ("user", id.as_str()),
                Some(Level::View),
            )
            .unwrap();
        }

        let Ok(P::AccessListResponse { grants }) = access(&live.ctx(&live.admin), "c-1") else {
            panic!("the administrator reads the rights");
        };
        let name_of = |id: &str| grants.iter().find(|g| g.subject_id == id).map(|g| &g.name);
        assert_eq!(name_of(&named).map(String::as_str), Some("Anna Nowak"));
        assert_eq!(name_of(&nameless).map(String::as_str), Some("j.bez"));
    }
}
