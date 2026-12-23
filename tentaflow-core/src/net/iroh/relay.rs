// =============================================================================
// File: net/iroh/relay.rs
// Purpose: decides which iroh relay this node uses. The first of these that
//          says anything wins, and an empty value is an answer too - "no
//          relay":
//          1. `settings.mesh.iroh_relay_url`, written by the console,
//          2. `[mesh] iroh_relay_url` of config.toml,
//          3. the relay the node used before migration 254 (see
//             `INHERITED_RELAY_SETTING_KEY`).
//          Without a relay the node contacts nothing outside its network, so a
//          value that cannot be read means "no relay" as well: a closed network
//          must not end up on a public relay because of a typo.
// =============================================================================

use crate::config::MeshConfig;
use crate::db::{self, repository, DbPool};
use iroh::RelayUrl;

/// The relay chosen in the console. No row: config.toml decides.
pub const RELAY_URL_SETTING_KEY: &str = "mesh.iroh_relay_url";

/// Until migration 254 every new database was given the public relay as if an
/// administrator had chosen it, and it won over config.toml. The migration moves
/// that value under this key. It counts only while config.toml has an empty
/// value: the installer used to write one into every file, so on such a server
/// an empty value does not yet mean that somebody asked for no relay.
pub const INHERITED_RELAY_SETTING_KEY: &str = "mesh.iroh_relay_url_inherited";

/// The relay of a node whose config.toml does not mention one.
pub const DEFAULT_RELAY_URL: &str = "https://relay.nextapp.pl";

/// The relay to use, or `None` for none.
pub fn load_relay_url(db: Option<&DbPool>, mesh_cfg: Option<&MeshConfig>) -> Option<RelayUrl> {
    let raw = match configured_relay(db, mesh_cfg) {
        Ok(raw) => raw,
        Err(err) => {
            tracing::warn!(error = %err, "the relay setting cannot be read - no relay is used");
            return None;
        }
    };
    match parse_relay_url(&raw) {
        Ok(url) => url,
        Err(err) => {
            tracing::warn!(raw = %raw, error = %err, "the relay address is wrong - no relay is used");
            None
        }
    }
}

fn configured_relay(db: Option<&DbPool>, mesh_cfg: Option<&MeshConfig>) -> anyhow::Result<String> {
    if let Some(pool) = db {
        if let Some(chosen) = db::repository::get_setting(pool, RELAY_URL_SETTING_KEY)? {
            return Ok(chosen);
        }
    }
    let from_file = mesh_cfg.map_or("", |cfg| cfg.iroh_relay_url.trim());
    let Some(pool) = db else {
        return Ok(from_file.to_string());
    };
    if from_file.is_empty() {
        return Ok(repository::get_setting(pool, INHERITED_RELAY_SETTING_KEY)?.unwrap_or_default());
    }
    // The file was edited by hand: from now on an empty value in it is meant.
    repository::delete_setting(pool, INHERITED_RELAY_SETTING_KEY)?;
    Ok(from_file.to_string())
}

/// Parses an address typed by an administrator; empty is `None`. iroh talks to
/// a relay over HTTP(S), so no other scheme is taken.
pub fn parse_relay_url(raw: &str) -> Result<Option<RelayUrl>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let url: url::Url = trimmed
        .parse()
        .map_err(|e: url::ParseError| e.to_string())?;
    match url.scheme() {
        "http" | "https" => Ok(Some(url.into())),
        other => Err(format!(
            "unsupported scheme `{other}` (http or https expected)"
        )),
    }
}

/// The address as an administrator writes it, for the console: one relay has one
/// spelling there, whether it comes from the setting, the file or iroh.
pub fn relay_text(url: &RelayUrl) -> String {
    url.as_str().trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const OWN: &str = "https://relay.szpital.example";

    fn file(relay: &str) -> MeshConfig {
        let mut mesh = crate::config::NodeConfig::default().mesh.unwrap();
        mesh.iroh_relay_url = relay.into();
        mesh
    }

    fn fresh_db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        Arc::new(crate::db::Db::from_connection(conn))
    }

    /// A database made by a version before migration 254, brought to the current one.
    fn upgraded_db(prepare: impl FnOnce(&rusqlite::Connection)) -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run_ladder_up_to(&conn, 244);
        // What the schema of those versions put there.
        conn.execute(
            "INSERT OR REPLACE INTO settings(key, value) \
             VALUES ('mesh.iroh_relay_url', 'https://relay.nextapp.pl')",
            [],
        )
        .unwrap();
        prepare(&conn);
        crate::db::migrations::run(&conn).unwrap();
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn used(db: &DbPool, relay_in_file: &str) -> Option<String> {
        load_relay_url(Some(db), Some(&file(relay_in_file)))
            .as_ref()
            .map(relay_text)
    }

    /// B9: a new server uses what its file says, and an empty value is "none".
    #[test]
    fn a_new_server_uses_the_relay_of_its_file() {
        let db = fresh_db();
        assert_eq!(used(&db, OWN).as_deref(), Some(OWN));
        assert_eq!(used(&db, ""), None);
        assert_eq!(used(&db, "ftp://relay.szpital.example"), None);
        // The generated file names the default relay, so nobody uses it unaware.
        let made = crate::config::NodeConfig::default().mesh.unwrap();
        assert_eq!(made.iroh_relay_url, DEFAULT_RELAY_URL);
    }

    #[test]
    fn a_choice_made_in_the_console_stays() {
        let db = fresh_db();
        repository::set_setting(&db, RELAY_URL_SETTING_KEY, "https://inny.example").unwrap();
        assert_eq!(used(&db, OWN).as_deref(), Some("https://inny.example"));
        repository::set_setting(&db, RELAY_URL_SETTING_KEY, "").unwrap();
        assert_eq!(used(&db, OWN), None);
    }

    /// A server that runs already: the relay in its database was put there by
    /// the schema, so its file wins as soon as it names one.
    #[test]
    fn an_upgraded_server_follows_its_file() {
        let db = upgraded_db(|_| {});
        assert_eq!(used(&db, OWN).as_deref(), Some(OWN));
        // The file has spoken: emptied later, it means "none".
        assert_eq!(used(&db, ""), None);
    }

    /// The installer wrote an empty value into every file, and the console saved
    /// one for "restore defaults". Both meant the default relay: a fleet held
    /// together by it must not fall apart in an upgrade.
    #[test]
    fn an_upgraded_server_with_an_empty_value_keeps_the_relay_it_used() {
        let untouched = upgraded_db(|_| {});
        assert_eq!(used(&untouched, "").as_deref(), Some(DEFAULT_RELAY_URL));
        let reset = upgraded_db(|conn| {
            conn.execute(
                "UPDATE settings SET value = '' WHERE key = 'mesh.iroh_relay_url'",
                [],
            )
            .unwrap();
        });
        assert_eq!(used(&reset, "").as_deref(), Some(DEFAULT_RELAY_URL));
        // Switched off in the console, it is off.
        repository::set_setting(&reset, RELAY_URL_SETTING_KEY, "").unwrap();
        assert_eq!(used(&reset, ""), None);
    }

    #[test]
    fn an_upgraded_server_keeps_a_relay_chosen_in_the_console() {
        let db = upgraded_db(|conn| {
            conn.execute(
                "UPDATE settings SET value = 'https://inny.example' \
                 WHERE key = 'mesh.iroh_relay_url'",
                [],
            )
            .unwrap();
        });
        assert_eq!(used(&db, OWN).as_deref(), Some("https://inny.example"));
    }
}
