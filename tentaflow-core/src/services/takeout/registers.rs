// ===== File: services/takeout/registers.rs - the step that takes one register of data protection =====
//
// The registers have an export of their own, which asks for rights and writes
// down who took what. It is used here as it is, in the name of the person who
// started the takeout.

use std::io::Write;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tentaflow_protocol::compliance::{DataAction, DataFilter, DataResult};

use super::names;
use super::run::{Rest, Run};
use super::state::Lost;
use super::tables::Group;
use crate::compliance::governance;
use crate::services::rbac::middleware::resolve_org_context;

/// What the export of data protection knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Activities,
    Breaches,
    AiJobs,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Activities, Self::Breaches, Self::AiJobs];

    /// How that export calls it, the name of the file and what is in it.
    fn said(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Activities => (
                "activity",
                "activities",
                "Register of processing activities",
            ),
            Self::Breaches => ("breach", "breaches", "Register of breaches"),
            Self::AiJobs => ("jobs", "ai-jobs", "Jobs done by AI"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub org: String,
    pub kind: Kind,
    /// Who started the takeout.
    pub user: String,
    pub node: String,
}

impl Source {
    pub fn place(&self) -> String {
        let folder = format!("{}/data-protection", Group::People.folder());
        let name = format!("{}/{}.csv", self.org, self.kind.said().1);
        names::path(&folder, name.as_bytes())
    }
}

pub fn take(run: &mut Run, step: i64, source: &Source) -> Result<Value> {
    run.start_again(step)?;
    let (kind, _, about) = source.kind.said();
    let place = source.place();
    let mut note = json!({ "file": place, "about": about, "repeats": true, "rows": 0 });
    let Ok(scope) = resolve_org_context(&run.db, &source.user, Some(&source.org)) else {
        run.state.miss(step, &place, Lost::NoRight)?;
        return Ok(note);
    };
    let ask = |action| {
        governance::execute(&run.db, &scope, &source.node, action).map_err(|e| {
            tracing::warn!(org = source.org, kind, "takeout: {e}");
            match e {
                governance::Error::Denied => Lost::NoRight,
                _ => Lost::Unreadable,
            }
        })
    };
    let start = DataAction::Export {
        kind: kind.to_string(),
        filter: DataFilter::default(),
    };
    let mut ticket = match ask(start) {
        Ok(DataResult::File { rows: 0, .. }) => return Ok(note),
        Ok(DataResult::File { ticket, rows, .. }) => {
            note["rows"] = rows.into();
            ticket
        }
        Ok(_) => anyhow::bail!("the export of data protection gave no file"),
        Err(why) => {
            run.state.miss(step, &place, why)?;
            return Ok(note);
        }
    };
    run.show(Group::People, &place);
    let mut pace = run.pace(Rest::Short, None);
    let mut draft = run.draft()?;
    while let Some(held) = ticket.take() {
        match ask(DataAction::Download { ticket: held }) {
            Ok(DataResult::File {
                ticket: next, data, ..
            }) => {
                draft
                    .write_all(data.as_bytes())
                    .map_err(|e| run.blocked(&e))?;
                pace.beat(data.len())?;
                ticket = next;
            }
            Ok(_) => anyhow::bail!("the export of data protection gave no file"),
            Err(why) => {
                run.state.miss(step, &place, why)?;
                return Ok(note);
            }
        }
    }
    run.keep(step, Group::People, &place, &place, draft, &note)?;
    Ok(note)
}
