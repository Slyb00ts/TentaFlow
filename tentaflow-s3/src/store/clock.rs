//! Whether the clock of this server is to be believed. Files go for good by
//! it ([`super::keeping`], [`super::lifecycle`]), and a server may start with
//! one that is years off. So it is looked at every full hour, and a look that comes more than a
//! day after the one before it, or before that one, means that the clock was
//! set or that the server was off for long. Nobody can tell which, and in
//! both cases somebody gets a day to notice before anything goes.

use std::io::Write;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::keeping::{Keeping, HOUR_MS};
use super::lock::DAY_MS;
use super::volume::{blocking, now_ms};
use super::Engine;
use crate::error::{Error, Result};

/// What the clock showed the last time, kept in the volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    at_ms: i64,
    /// Nothing goes before.
    rests_until_ms: i64,
}

impl Seen {
    fn next(before: Option<Self>, now: i64) -> Self {
        // Two looks at once, or a clock put right by a little, are no jump.
        let steady = |b: &Self| (b.at_ms - HOUR_MS..=b.at_ms + DAY_MS).contains(&now);
        Self {
            at_ms: now,
            rests_until_ms: match before.filter(steady) {
                Some(b) => b.rests_until_ms,
                None => Keeping::starts_after(now),
            },
        }
    }
}

/// Sleeps until the next full hour.
pub(crate) async fn full_hour() {
    let left = HOUR_MS - now_ms().rem_euclid(HOUR_MS);
    tokio::time::sleep(Duration::from_millis(left as u64)).await;
}

impl Engine {
    /// Looks at the clock every full hour until the engine closes.
    pub(crate) async fn watch_clock(&self) {
        // The first look at all begins a day of rest. It must not be a second
        // one for a bucket whose time somebody sets later.
        let mut look = matches!(self.clock_seen().await, Ok(None));
        loop {
            if look {
                match self.look_at_clock(now_ms()).await {
                    Ok(_) => {}
                    Err(Error::Stopped) => return,
                    Err(e) => tracing::warn!("s3: the clock was not looked at: {e}"),
                }
            }
            look = true;
            full_hour().await;
        }
    }

    /// Notes that it is `now`. Until when no file goes, when the clock says
    /// so.
    pub(crate) async fn look_at_clock(&self, now: i64) -> Result<Option<i64>> {
        let seen = Seen::next(self.clock_seen().await?, now);
        let text = serde_json::to_vec(&seen).map_err(|e| Error::Internal(e.to_string()))?;
        // A stopped engine gives the volume away.
        let _work = self.work()?;
        let vol = self.volume().clone();
        let tmp = blocking(move || {
            let (path, mut file) = vol.create_tmp()?;
            file.write_all(&text)?;
            file.sync_all()?;
            Ok(path)
        });
        let vol = self.volume();
        vol.place_file(&tmp.await?, &vol.clock_path()).await?;
        Ok(Some(seen.rests_until_ms).filter(|until| now < *until))
    }

    /// Until when no file goes because of the clock, by the last look at it.
    pub(super) async fn rests_until_ms(&self) -> Result<i64> {
        let seen = self.clock_seen().await?;
        Ok(seen.map_or(i64::MIN, |s| s.rests_until_ms))
    }

    async fn clock_seen(&self) -> Result<Option<Seen>> {
        let path = self.volume().clock_path();
        blocking(move || match std::fs::read(path) {
            // One that does not read says as little as none.
            Ok(text) => Ok(serde_json::from_slice(&text).ok()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        })
        .await
    }

    /// The clock has been right all along until `now`.
    #[cfg(test)]
    pub(crate) fn trust_clock(&self, now: i64) {
        let seen = Seen {
            at_ms: now,
            rests_until_ms: now,
        };
        let text = serde_json::to_vec(&seen).unwrap();
        std::fs::write(self.volume().clock_path(), text).unwrap();
    }
}
