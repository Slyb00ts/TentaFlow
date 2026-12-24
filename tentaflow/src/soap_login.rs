//! `tentaflow soap-login`: the login a system signs in with inside a SOAP
//! question (WS-Security UsernameToken), given to an API key. It works on the
//! database and the master key of the server, so run it with the same `--home`
//! (and `--db`, if the server has one). The password comes on the standard
//! input, so it is in neither the history of the shell nor the list of
//! processes.

use std::io::BufRead;
use std::path::Path;

use anyhow::{bail, Context, Result};
use tentaflow_core::crypto::SettingsCipher;
use tentaflow_core::db::repository::soap_logins::{self, SoapLoginError};

#[derive(clap::Subcommand, Debug)]
pub enum Action {
    /// Gives the key a login in place of the one it had; the password comes
    /// on the standard input.
    Set {
        /// The uid of the API key.
        #[arg(long)]
        key: String,
        /// The user name the system signs in with.
        #[arg(long)]
        user: String,
    },
    /// Shows the user name of the login of the key, never its password.
    Show {
        #[arg(long)]
        key: String,
    },
    /// Takes the login away from the key.
    Remove {
        #[arg(long)]
        key: String,
    },
}

pub fn run(action: &Action, db: Option<&Path>) -> Result<()> {
    let db_path = db
        .map(Path::to_path_buf)
        .unwrap_or_else(tentaflow_core::paths::database_path);
    if !db_path.exists() {
        bail!(
            "there is no database at {}; give --home of the server, or --db",
            db_path.display()
        );
    }
    let pool = tentaflow_core::db::init(&db_path)?;
    match action {
        Action::Set { key, user } => {
            // A new master key would seal a password the server cannot open.
            let key_path = tentaflow_core::crypto::master_key_path(None)?;
            if !key_path.exists() {
                bail!(
                    "there is no master key at {}; give --home of the server",
                    key_path.display()
                );
            }
            let cipher = SettingsCipher::new(&tentaflow_core::crypto::load_or_create_master_key()?);
            let password = read_password()?;
            soap_logins::set(&pool, &cipher, key, user, &password).map_err(|error| {
                match error.downcast_ref::<SoapLoginError>() {
                    Some(refusal) => anyhow::anyhow!("{refusal}"),
                    None => error,
                }
            })?;
            println!("the key {key} signs in to SOAP services as {user}");
        }
        Action::Show { key } => match soap_logins::of_key(&pool, key)? {
            Some(login) => println!(
                "{} (made {}, changed {})",
                login.username, login.created_at, login.updated_at
            ),
            None => println!("the key {key} has no SOAP login"),
        },
        Action::Remove { key } => {
            if soap_logins::remove(&pool, key)? {
                println!("the SOAP login of the key {key} is removed");
            } else {
                println!("the key {key} had no SOAP login");
            }
        }
    }
    Ok(())
}

fn read_password() -> Result<String> {
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("the password is read from the standard input")?;
    let password = line.trim_end_matches(['\r', '\n']);
    if password.is_empty() {
        bail!("give the password on the standard input");
    }
    Ok(password.to_string())
}
