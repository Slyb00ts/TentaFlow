// ===== File: dispatch/prompts.rs - handlers of the prompt library =====
//
// Whoever may edit and publish flows may write prompts, by the same policy. The
// text of a prompt is read under that right as well, and by whoever reads the whole
// system without changing it (an auditor): a person who only uses a flow has no view
// into what it tells the model. The audit log names the prompt and the
// version, never the text.

use std::collections::HashMap;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    AccountRef, MessageBody, PromptPlace, PromptSummary, PromptUse, PromptVersion, PromptsPayload,
    ProtocolError,
};

use super::handlers::{audit, parse_ts, require_user_id, user_id_to_uuid};
use super::{read_rights, HandlerContext, SessionAuthKind};
use crate::auth::ready_roles::right;
use crate::prompts::fields;
use crate::prompts::store::{self, Author, Draft, Prompt, VersionInfo, WriteError};
use crate::prompts::usage::{Place, Pointers, Use};
use crate::services::config_bundle::items::Item;
use crate::services::config_bundle::prompt::Carried;

const NAME_MAX_CHARS: usize = 120;
const DESCRIPTION_MAX_CHARS: usize = 500;
const NOTE_MAX_CHARS: usize = 500;
/// Four bytes a character still leave the message under the 1 MiB frame.
const CONTENT_MAX_CHARS: usize = 100_000;

fn payload(req: &MessageBody) -> Result<&PromptsPayload, ProtocolError> {
    match req {
        MessageBody::PromptsBody(p) => Ok(p),
        _ => Err(ProtocolError::bad_request("expected PromptsBody")),
    }
}

fn reply(payload: PromptsPayload) -> Result<MessageBody, ProtocolError> {
    Ok(MessageBody::PromptsBody(payload))
}

fn db_err(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("database error: {e}"))
}

fn gone() -> ProtocolError {
    ProtocolError::not_found("the prompt no longer exists")
}

/// Turns stored ids into what the screen shows, looking each one up once.
pub(super) struct Names<'a> {
    ctx: &'a HandlerContext,
    people: HashMap<String, Option<String>>,
}

impl<'a> Names<'a> {
    pub(super) fn new(ctx: &'a HandlerContext) -> Self {
        Self {
            ctx,
            people: HashMap::new(),
        }
    }

    pub(super) fn author(&mut self, id: &str) -> Result<AccountRef, ProtocolError> {
        if !self.people.contains_key(id) {
            let account = crate::db::repository::get_user_account_by_id(&self.ctx.state.db, id)
                .map_err(db_err)?;
            let name = account.map(|account| match account.display_name.trim() {
                "" => account.username,
                name => name.to_string(),
            });
            self.people.insert(id.to_string(), name);
        }
        Ok(AccountRef {
            id: id.to_string(),
            name: self.people[id].clone(),
        })
    }

    pub(super) fn server(&self, node_id: Option<&str>) -> Option<String> {
        let node_id = node_id.filter(|id| *id != &*self.ctx.state.local_node_id)?;
        let name = super::app_route::node_display_name_in(&self.ctx.state, node_id);
        Some(name).filter(|name| !name.is_empty())
    }
}

/// Nobody for a text TentaFlow ships.
fn author(id: Option<&str>, names: &mut Names<'_>) -> Result<Option<AccountRef>, ProtocolError> {
    id.map(|id| names.author(id)).transpose()
}

fn summary(
    prompt: &Prompt,
    used_in: usize,
    names: &mut Names<'_>,
) -> Result<PromptSummary, ProtocolError> {
    Ok(PromptSummary {
        id: prompt.id.clone(),
        name: prompt.name.clone(),
        description: prompt.description.clone(),
        fields: fields::names(&prompt.content),
        language: prompt.language.clone(),
        version: prompt.version as u32,
        version_id: prompt.version_id.clone(),
        updated_at_epoch: parse_ts(&prompt.updated_at),
        author: author(prompt.updated_by.as_deref(), names)?,
        used_in: used_in as u32,
    })
}

fn version_wire(
    version: &VersionInfo,
    numbers: &HashMap<String, u32>,
    names: &mut Names<'_>,
) -> Result<PromptVersion, ProtocolError> {
    Ok(PromptVersion {
        id: version.id.clone(),
        version: version.version as u32,
        name: version.name.clone(),
        description: version.description.clone(),
        note: version.note.clone(),
        restored_from: version
            .restored_from
            .as_ref()
            .and_then(|id| numbers.get(id).copied()),
        created_at_epoch: parse_ts(&version.created_at),
        author: author(version.created_by.as_deref(), names)?,
        server: names.server(version.node_id.as_deref()),
    })
}

fn place_wire(place: Place, names: &mut Names<'_>) -> Result<PromptPlace, ProtocolError> {
    let reader = user_id_to_uuid(&require_user_id(names.ctx)?);
    Ok(match place {
        Place::Flow {
            id,
            name,
            active,
            block,
        } => PromptPlace::Flow {
            id,
            name,
            active,
            block,
        },
        Place::Process {
            id,
            name,
            owner,
            block,
        } if owner == reader => PromptPlace::Process { id, name, block },
        Place::Process { owner, .. } => PromptPlace::ProcessOf {
            owner: names.author(&owner)?,
        },
        Place::MeetingNotes => PromptPlace::MeetingNotes,
    })
}

fn uses_wire(
    uses: Vec<Use>,
    numbers: &HashMap<String, u32>,
    names: &mut Names<'_>,
) -> Result<Vec<PromptUse>, ProtocolError> {
    uses.into_iter()
        .map(|found| {
            let place = place_wire(found.place, names)?;
            // A version that has not reached this server has no number here.
            let version = found
                .version_id
                .map(|id| numbers.get(&id).copied().unwrap_or_default());
            Ok(PromptUse { place, version })
        })
        .collect()
}

fn require_reader(ctx: &HandlerContext) -> Result<(), ProtocolError> {
    if SessionAuthKind::PowerUser.session_satisfies(&ctx.session) {
        return Ok(());
    }
    read_rights::require(ctx, right::SYSTEM_READ)
}

fn pointers(ctx: &HandlerContext) -> Result<Pointers, ProtocolError> {
    let conn = ctx.state.db.read().map_err(db_err)?;
    Pointers::read(&conn).map_err(db_err)
}

#[handler(variant = "PromptsListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn prompts_list(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    payload(req)?;
    require_reader(ctx)?;
    let mut names = Names::new(ctx);
    let pointers = pointers(ctx)?;
    let mut prompts = Vec::new();
    for prompt in store::list(&ctx.state.db).map_err(db_err)? {
        let used_in = pointers.of(&prompt).len();
        prompts.push(summary(&prompt, used_in, &mut names)?);
    }
    reply(PromptsPayload::ListResponse { prompts })
}

#[handler(variant = "PromptsGetRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn prompts_get(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let PromptsPayload::GetRequest { id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected GetRequest"));
    };
    require_reader(ctx)?;
    let db = &ctx.state.db;
    let prompt = store::get(db, id).map_err(db_err)?.ok_or_else(gone)?;
    let versions = store::versions(db, id).map_err(db_err)?;
    let numbers = store::numbers(db, id).map_err(db_err)?;
    let uses = pointers(ctx)?.of(&prompt);
    let mut names = Names::new(ctx);
    reply(PromptsPayload::GetResponse {
        prompt: summary(&prompt, uses.len(), &mut names)?,
        content: prompt.content,
        versions: versions
            .iter()
            .map(|version| version_wire(version, &numbers, &mut names))
            .collect::<Result<_, _>>()?,
        uses: uses_wire(uses, &numbers, &mut names)?,
    })
}

#[handler(variant = "PromptsVersionRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn prompts_version(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let PromptsPayload::VersionRequest { id, version_id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected VersionRequest"));
    };
    require_reader(ctx)?;
    let db = &ctx.state.db;
    let version = store::version(db, id, version_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::not_found("this version of the prompt does not exist"))?;
    let numbers = store::numbers(db, id).map_err(db_err)?;
    reply(PromptsPayload::VersionResponse {
        version: version_wire(&version.info, &numbers, &mut Names::new(ctx))?,
        content: version.content,
    })
}

fn limited<'a>(value: &'a str, max: usize, what: &str) -> Result<&'a str, ProtocolError> {
    let value = value.trim();
    if value.chars().count() > max {
        return Err(ProtocolError::bad_request(format!(
            "the {what} is longer than {max} characters"
        )));
    }
    Ok(value)
}

fn required<'a>(value: &'a str, max: usize, what: &str) -> Result<&'a str, ProtocolError> {
    match limited(value, max, what)? {
        "" => Err(ProtocolError::bad_request(format!("the {what} is empty"))),
        value => Ok(value),
    }
}

#[handler(variant = "PromptsSaveRequest", since = (1, 0))]
#[policy(PowerUser)]
#[observed]
pub fn prompts_save(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let PromptsPayload::SaveRequest {
        id,
        base_version_id,
        name,
        description,
        content,
        note,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request("expected SaveRequest"));
    };
    let draft = Draft {
        name: required(name, NAME_MAX_CHARS, "name")?,
        description: limited(description, DESCRIPTION_MAX_CHARS, "description")?,
        content: required(content, CONTENT_MAX_CHARS, "text of the prompt")?,
        note: limited(note, NOTE_MAX_CHARS, "note about the change")?,
    };
    let user = user_id_to_uuid(&require_user_id(ctx)?);
    let author = Author {
        user_id: Some(&user),
        node_id: &ctx.state.local_node_id,
    };
    let db = &ctx.state.db;
    match (id, base_version_id) {
        (None, _) => {
            let saved = store::create(db, draft, author).map_err(db_err)?;
            finish(ctx, &user, "prompt.create", Ok(saved))
        }
        (Some(id), Some(base)) => {
            // The history tells people what each version changed.
            required(note, NOTE_MAX_CHARS, "note about the change")?;
            let saved = store::update(db, id, base, draft, author);
            finish(ctx, &user, "prompt.update", saved)
        }
        (Some(_), None) => Err(ProtocolError::bad_request(
            "an edit has to name the version it was made from",
        )),
    }
}

#[handler(variant = "PromptsRestoreRequest", since = (1, 0))]
#[policy(PowerUser)]
#[observed]
pub fn prompts_restore(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let PromptsPayload::RestoreRequest {
        id,
        version_id,
        base_version_id,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request("expected RestoreRequest"));
    };
    let user = user_id_to_uuid(&require_user_id(ctx)?);
    let author = Author {
        user_id: Some(&user),
        node_id: &ctx.state.local_node_id,
    };
    let saved = store::restore(&ctx.state.db, id, version_id, base_version_id, author);
    finish(ctx, &user, "prompt.restore", saved)
}

/// Saves a prompt from a config bundle, by the rules of a save on this screen.
pub(super) fn bring(
    ctx: &HandlerContext,
    item: &Item,
    here: Option<&Item>,
    user: &str,
) -> Result<(), ProtocolError> {
    let unreadable = |error: serde_json::Error| {
        ProtocolError::bad_request(format!("import.unreadable: {error}"))
    };
    let Carried {
        key,
        language,
        newest,
        versions,
    } = serde_json::from_value(item.data.clone()).map_err(unreadable)?;
    for version in std::iter::once(&newest).chain(&versions) {
        required(&version.info.name, NAME_MAX_CHARS, "name")?;
        limited(
            &version.info.description,
            DESCRIPTION_MAX_CHARS,
            "description",
        )?;
        required(&version.content, CONTENT_MAX_CHARS, "text of the prompt")?;
        limited(&version.info.note, NOTE_MAX_CHARS, "note about the change")?;
    }
    let seen = here.map(|here| serde_json::from_value::<Carried>(here.data.clone()));
    let seen = seen.transpose().map_err(unreadable)?;
    let seen = seen.map(|seen| seen.newest.info.id);
    let author = Author {
        user_id: Some(user),
        node_id: &ctx.state.local_node_id,
    };
    let (db, seen) = (&ctx.state.db, seen.as_deref());
    let prompt =
        store::bring(db, newest, &key, &language, versions, seen, author).map_err(|error| {
            match error {
                WriteError::Moved => ProtocolError::bad_request("import.changed_here"),
                error => db_err(error),
            }
        })?;
    written(ctx, user, "prompt.import", &prompt);
    Ok(())
}

fn written(ctx: &HandlerContext, user: &str, action: &str, prompt: &Prompt) {
    audit(
        ctx,
        Some(user),
        action,
        Some(&format!("prompt:{}", prompt.id)),
        Some(&format!("{} (version {})", prompt.name, prompt.version)),
    );
}

/// Records a write and answers with the places the new text works in already.
fn finish(
    ctx: &HandlerContext,
    user: &str,
    action: &str,
    saved: Result<Prompt, WriteError>,
) -> Result<MessageBody, ProtocolError> {
    let prompt = match saved {
        Ok(prompt) => prompt,
        Err(WriteError::Outdated(latest)) => {
            let latest = latest.info;
            let numbers = store::numbers(&ctx.state.db, &latest.prompt_id).map_err(db_err)?;
            return reply(PromptsPayload::OutdatedResponse {
                latest: version_wire(&latest, &numbers, &mut Names::new(ctx))?,
            });
        }
        Err(WriteError::NotFound) => return Err(gone()),
        Err(error @ WriteError::Unchanged) => {
            return Err(ProtocolError::bad_request(error.to_string()))
        }
        Err(error) => return Err(db_err(error)),
    };
    written(ctx, user, action, &prompt);
    let mut changed_now = pointers(ctx)?.of(&prompt);
    changed_now.retain(|found| {
        found.version_id.is_none() && !matches!(found.place, Place::Flow { active: false, .. })
    });
    reply(PromptsPayload::SavedResponse {
        id: prompt.id,
        version: prompt.version as u32,
        version_id: prompt.version_id,
        changed_now: uses_wire(changed_now, &HashMap::new(), &mut Names::new(ctx))?,
    })
}

#[handler(variant = "PromptsDeleteRequest", since = (1, 0))]
#[policy(PowerUser)]
#[observed]
pub fn prompts_delete(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let PromptsPayload::DeleteRequest { id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected DeleteRequest"));
    };
    let user = user_id_to_uuid(&require_user_id(ctx)?);
    match store::delete(&ctx.state.db, id, Some(&user)) {
        Ok(prompt) => {
            audit(
                ctx,
                Some(&user),
                "prompt.delete",
                Some(&format!("prompt:{id}")),
                Some(&prompt.name),
            );
            reply(PromptsPayload::DeleteResponse {
                deleted: true,
                uses: Vec::new(),
                unread: Vec::new(),
            })
        }
        Err(WriteError::InUse { uses, unread }) => {
            let numbers = store::numbers(&ctx.state.db, id).map_err(db_err)?;
            let mut names = Names::new(ctx);
            reply(PromptsPayload::DeleteResponse {
                deleted: false,
                uses: uses_wire(uses, &numbers, &mut names)?,
                unread: unread
                    .into_iter()
                    .map(|place| place_wire(place, &mut names))
                    .collect::<Result<_, _>>()?,
            })
        }
        Err(WriteError::NotFound) => Err(gone()),
        Err(error) => Err(db_err(error)),
    }
}

#[cfg(test)]
#[path = "prompts_tests.rs"]
mod tests;
