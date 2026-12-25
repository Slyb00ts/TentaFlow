// ============ File: aside.rs - Check a text that is still arriving, one part after another, beside the stream it arrives on. ============

use crate::compliance::governance::{Error, Result};
use tokio::sync::mpsc::{channel, Receiver, Sender};

/// A check that lasts as long as the answer it reads. It has a thread of its own: the threads
/// that the program shares for blocking work would run out with enough people talking at once.
pub(crate) struct Aside<Q, A> {
    asks: Option<Sender<Q>>,
    told: Receiver<Result<A>>,
}

/// The parts as the check gets them.
pub(crate) struct Parts<Q, A> {
    asked: Receiver<Q>,
    tells: Sender<Result<A>>,
}

impl<Q, A> Parts<Q, A> {
    /// Answers every part until the last one, or until nobody waits for the answer.
    pub(crate) fn each(&mut self, mut read: impl FnMut(Q) -> Result<A>) -> Result<()> {
        while let Some(part) = self.asked.blocking_recv() {
            if self.tells.blocking_send(Ok(read(part)?)).is_err() {
                break;
            }
        }
        Ok(())
    }
}

impl<Q: Send + 'static, A: Send + 'static> Aside<Q, A> {
    /// An error of `check` ends it, and is what the next part is answered with.
    pub(crate) fn start(
        check: impl FnOnce(&mut Parts<Q, A>) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let (asks, asked) = channel(1);
        let (tells, told) = channel(1);
        let mut parts = Parts { asked, tells };
        std::thread::Builder::new()
            .name("data-protection".to_owned())
            .spawn(move || {
                if let Err(error) = check(&mut parts) {
                    let _ = parts.tells.blocking_send(Err(error));
                }
            })?;
        Ok(Self {
            asks: Some(asks),
            told,
        })
    }

    pub(crate) async fn read(&mut self, part: Q) -> Result<A> {
        if let Some(asks) = &self.asks {
            // One that has ended says why below.
            let _ = asks.send(part).await;
        }
        self.told.recv().await.unwrap_or(Err(Error::Unavailable))
    }

    /// Waits until the check has closed what it opened.
    pub(crate) async fn end(mut self) -> Result<()> {
        self.asks = None;
        match self.told.recv().await {
            Some(Err(error)) => Err(error),
            _ => Ok(()),
        }
    }
}
