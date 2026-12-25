//! The administrator's password of this machine: held in memory only, wiped
//! when dropped, and handed to `sudo` on its standard input. The one place that
//! talks to `sudo` with a password.

use std::fmt;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use zeroize::Zeroizing;

/// PAM may hold a wrong password back for a few seconds on purpose.
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(thiserror::Error, Debug)]
pub enum ElevationError {
    #[error("invalid password")]
    InvalidPassword,
    #[error("this account may not use sudo")]
    NotAllowed,
    #[error("sudo binary not found")]
    SudoNotFound,
    #[error("sudo did not answer in time")]
    Timeout,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

impl ElevationError {
    /// One word for whoever tells it to a person.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::InvalidPassword => "bad_password",
            Self::NotAllowed => "not_allowed",
            Self::SudoNotFound => "no_sudo",
            Self::Timeout => "timeout",
            Self::Io(_) => "failed",
        }
    }
}

pub struct ElevationToken(Zeroizing<Vec<u8>>);

impl ElevationToken {
    pub fn new_sudo(password: String) -> Self {
        Self(Zeroizing::new(password.into_bytes()))
    }

    /// The caller must not keep these bytes.
    pub fn as_secret_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn has_secret(&self) -> bool {
        !self.0.is_empty()
    }
}

// Never the secret, nor its length.
impl fmt::Debug for ElevationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ElevationToken(<redacted>)")
    }
}

/// `sudo -S` with its pipes open; the password is not typed yet.
pub(crate) fn sudo(args: &[&str], env: &[(&str, &str)]) -> Result<Child, ElevationError> {
    Command::new("sudo")
        .args(args)
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ElevationError::SudoNotFound,
            _ => ElevationError::Io(e),
        })
}

pub(crate) async fn type_password(
    stdin: &mut ChildStdin,
    token: &ElevationToken,
) -> std::io::Result<()> {
    let mut line = Zeroizing::new(Vec::with_capacity(token.0.len() + 1));
    line.extend_from_slice(token.as_secret_bytes());
    line.push(b'\n');
    stdin.write_all(&line).await?;
    stdin.flush().await
}

pub struct ElevationRunner;

impl ElevationRunner {
    /// Asks `sudo` itself whether the password is right. Runs nothing else.
    pub async fn validate_sudo(token: &ElevationToken) -> Result<(), ElevationError> {
        // A remembered login would accept any password.
        let _ = Command::new("sudo")
            .arg("-k")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        let mut child = sudo(&["-S", "-v"], &[("LC_ALL", "C")])?;
        let check = async {
            if let Some(mut stdin) = child.stdin.take() {
                // Closed right after: the second attempt then ends at once.
                type_password(&mut stdin, token).await?;
            }
            let mut said = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                stderr.read_to_string(&mut said).await?;
            }
            Ok::<_, std::io::Error>((child.wait().await?, said))
        };
        let (status, said) = tokio::time::timeout(CHECK_TIMEOUT, check)
            .await
            .map_err(|_| ElevationError::Timeout)??;
        if status.success() {
            return Ok(());
        }
        // `sudo` and `sudo-rs` word it differently.
        let refused = ["sudoers", "may not run sudo", "can't do that"];
        if refused.iter().any(|w| said.contains(w)) {
            return Err(ElevationError::NotAllowed);
        }
        Err(ElevationError::InvalidPassword)
    }

    /// Runs `program` as root. The password goes in once and the input is
    /// closed; both outputs are the caller's to read.
    pub async fn spawn_sudo(
        token: &ElevationToken,
        program: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<Child, ElevationError> {
        let mut all = vec!["-S", "--", program];
        all.extend(args);
        let mut child = sudo(&all, env)?;
        if let Some(mut stdin) = child.stdin.take() {
            if let Err(e) = type_password(&mut stdin, token).await {
                let _ = child.kill().await;
                return Err(e.into());
            }
        }
        Ok(child)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_printed_token_shows_nothing_of_the_password() {
        let shown = format!("{:?}", ElevationToken::new_sudo("hunter2".into()));
        assert_eq!(shown, "ElevationToken(<redacted>)");
    }
}
