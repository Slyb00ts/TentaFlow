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
    TablesTable,
};
use tentaflow_tables::catalog::{self, Described, Kind};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use super::*;
use crate::db::repository::access_changes::{By, NotThere};
use crate::db::repository::tables_collections::{self as records, Collection, Level, Refused};
use crate::services::org_structure::import::columns::fold;

const NAME_LETTERS: usize = 100;
const DESCRIPTION_LETTERS: usize = 1_000;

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

    fn level(&self, collection: &Collection) -> Result<Option<Level>, ProtocolError> {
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

fn of_catalog(e: anyhow::Error) -> ProtocolError {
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
            _ => repository::get_user_account_by_id(db, &g.subject_id)?.map(|u| u.username),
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
        let (kind, plain) = match c.kind {
            Kind::Text => ("varchar".to_string(), true),
            Kind::Plain(kind) => (kind, true),
            Kind::Bytes => ("varbinary".to_string(), false),
            Kind::Nested(kind) => (kind.to_string(), false),
        };
        TablesColumn {
            name: c.name,
            kind,
            description: c.comment,
            plain,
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
    use super::schema_for;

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
}
