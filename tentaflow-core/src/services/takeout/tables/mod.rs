// ===== File: services/takeout/tables/mod.rs - which table goes where, and why some stay =====
//
// Every table of every database of the program is named here, either as taken
// or as left behind for a reason. A table nobody named is never written out:
// it is reported as unknown, and the test beside this file fails, so new data
// cannot be forgotten and a new secret cannot leak.

use serde::{Deserialize, Serialize};

use super::clean::names_secret;

mod apps;
mod main_db;
pub mod modules;
#[cfg(test)]
mod tests;

/// A folder in the result and a line on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    People,
    Setup,
    Flows,
    Log,
    Messages,
    Projects,
    Documents,
    Media,
    Files,
    Addons,
    Models,
}

impl Group {
    pub fn folder(self) -> &'static str {
        match self {
            Self::People => "people",
            Self::Setup => "setup",
            Self::Flows => "flows",
            Self::Log => "log",
            Self::Messages => "messages",
            Self::Projects => "projects",
            Self::Documents => "documents",
            Self::Media => "media",
            Self::Files => "files",
            Self::Addons => "addons",
            Self::Models => "models",
        }
    }
}

/// Why something is not in the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Passwords, keys and tokens.
    Secret,
    /// Registers of data protection: they have an export of their own.
    DataProtection,
    /// Counted again from what is taken.
    Rebuilt,
    /// Describes this server and its connections, not the work done on it.
    Server,
    /// Queues, locks and notes the program makes for itself.
    Working,
    /// Comes with the program or a module.
    Program,
    /// Whole files already, to be copied without the program: disks of
    /// virtual machines, shared folders.
    Apart,
    /// Shown only to its owner.
    Private,
    /// Nobody named it in this list.
    Unknown,
}

impl Why {
    pub const ALL: [Self; 9] = [
        Self::Secret,
        Self::DataProtection,
        Self::Rebuilt,
        Self::Server,
        Self::Working,
        Self::Program,
        Self::Apart,
        Self::Private,
        Self::Unknown,
    ];

    /// The code in the lists and what it means there.
    pub fn said(self) -> (&'static str, &'static str) {
        match self {
            Self::Secret => ("secret", "Passwords, keys and tokens"),
            Self::DataProtection => (
                "data_protection",
                "Data protection records: some have an export of their own",
            ),
            Self::Rebuilt => ("rebuilt", "Made again from the data that is taken"),
            Self::Server => ("server", "Settings of this server and its connections"),
            Self::Working => ("working", "Queues, locks and working notes of the program"),
            Self::Program => ("program", "Came with the program or an addon"),
            Self::Apart => (
                "apart",
                "Ordinary files already, to be copied without the program",
            ),
            Self::Private => ("private", "Seen only by its owner"),
            Self::Unknown => ("unknown", "Not recognized by the program"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Table<'a> {
    pub name: &'a str,
    pub about: &'a str,
    /// Also as a table for a spreadsheet.
    pub csv: bool,
    /// Columns with secrets, never written.
    pub secret: &'a [&'a str],
    /// Columns with what only the owner may read.
    pub personal: &'a [&'a str],
    /// Rows are a name and a value: a value under the name of a secret is not
    /// written.
    pub keyed: Option<(&'a str, &'a str)>,
    /// The column with the person the private rows belong to.
    pub owner: Option<&'a str>,
    /// A column and what must be true of it for a row to be taken. The other
    /// rows are private.
    pub only: Option<(&'a str, &'a str)>,
    /// The column with the packed files of a SOAP service. An access key in an
    /// address inside them is taken out, the rest leaves as it is.
    pub packed: Option<&'a str>,
}

pub const fn take<'a>(name: &'a str, about: &'a str) -> Table<'a> {
    Table {
        name,
        about,
        csv: false,
        secret: &[],
        personal: &[],
        keyed: None,
        owner: None,
        only: None,
        packed: None,
    }
}

const fn private<'a>(name: &'a str, owner: Option<&'a str>, about: &'a str) -> Table<'a> {
    let mut table = take(name, about);
    table.owner = owner;
    table
}

const fn leave(why: Why, tables: &'static [&'static str]) -> (Why, &'static [&'static str]) {
    (why, tables)
}

impl<'a> Table<'a> {
    const fn csv(mut self) -> Self {
        self.csv = true;
        self
    }

    const fn without(mut self, secret: &'a [&'a str]) -> Self {
        self.secret = secret;
        self
    }

    const fn personal(mut self, personal: &'a [&'a str]) -> Self {
        self.personal = personal;
        self
    }

    const fn only(mut self, column: &'a str, holds: &'a str) -> Self {
        self.only = Some((column, holds));
        self
    }

    const fn owned(mut self, owner: &'a str) -> Self {
        self.owner = Some(owner);
        self
    }

    const fn keyed(mut self, key: &'a str, value: &'a str) -> Self {
        self.keyed = Some((key, value));
        self
    }

    const fn packed(mut self, column: &'a str) -> Self {
        self.packed = Some(column);
        self
    }
}

pub struct Database {
    /// The name of its file.
    pub file: &'static str,
    pub taken: &'static [(Group, &'static [Table<'static>])],
    pub private: &'static [Table<'static>],
    pub left: &'static [(Why, &'static [&'static str])],
}

/// What happens to one table.
pub enum Fate<'a> {
    Taken(Group, Table<'a>),
    Private(Table<'a>),
    Left(Why),
}

impl Database {
    pub fn fate(&self, table: &str) -> Fate<'static> {
        for (group, tables) in self.taken {
            if let Some(found) = tables.iter().find(|t| t.name == table) {
                return Fate::Taken(*group, *found);
            }
        }
        if let Some(found) = self.private.iter().find(|t| t.name == table) {
            return Fate::Private(*found);
        }
        let left = self.left.iter().find(|(_, names)| names.contains(&table));
        Fate::Left(left.map_or(Why::Unknown, |(why, _)| *why))
    }
}

pub static DATABASES: &[Database] = &[
    main_db::MAIN,
    apps::PROJECTS,
    apps::PROJECT,
    apps::EVENTS,
    apps::ML_STUDIO,
    apps::TRAFFIC,
    apps::REQUESTS,
    apps::S3_LOG,
    apps::TABLES,
    apps::BUS_JOURNAL,
    apps::TENTABUS,
    apps::TENTANAS,
    apps::TENTAVM,
    apps::TENTAQUANT,
    apps::BENCHMARK,
    apps::WORKSPACE,
    apps::CODE_STUDIO,
];

pub fn database(file: &str) -> Option<&'static Database> {
    DATABASES.iter().find(|d| d.file == file)
}

/// Parts of a column's name that mean a secret, beside those that name one
/// anywhere (`clean::names_secret`).
const SECRET_COLUMN: &[&str] = &[
    "password",
    "secret",
    "credential",
    "encrypted",
    "ciphertext",
    "wrapped",
    "material",
    "passphrase",
    "private",
    "pepper",
    "cookie",
    "verifier",
    "signature",
    "api_key",
    "key_hash",
    "_key_hex",
    "access_token",
    "refresh_token",
    "auth_token",
    "callback_token",
    "session_token",
    "pin_code",
    "signed_url",
];

/// Columns whose name only sounds like a secret.
const HARMLESS: &[&str] = &[
    // Which key an S3 client used: its public name, not the secret of it.
    "access_key",
    "api_key_uid",
    "credential_kind",
    "credential_revoked_revision",
    "is_private",
    "is_private_address",
    "is_secret",
    "must_change_password",
    "onvif_profile_token",
    "signature_b64",
];

/// Also asked while rows are written: a column left over from an earlier
/// version of the program is not in any list.
pub fn sounds_secret(column: &str) -> bool {
    !HARMLESS.contains(&column)
        && (column.ends_with("_enc")
            || SECRET_COLUMN.iter().any(|part| column.contains(part))
            || names_secret(column))
}
