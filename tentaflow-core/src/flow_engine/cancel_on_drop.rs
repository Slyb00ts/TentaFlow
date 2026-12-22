// =============================================================================
// Plik: flow_engine/cancel_on_drop.rs
// Opis: Stream wrapper that fires a CancellationToken when dropped - but only
//       when the inner stream did NOT reach EOF. Used in routing/streaming.rs
//       to detect client disconnects and propagate cancel into the executor
//       finalizer task. Normal collect-to-end MUST NOT cancel; only mid-stream
//       drop counts as disconnect.
// =============================================================================

use futures::Stream;
use pin_project_lite::pin_project;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio_util::sync::CancellationToken;

pin_project! {
    pub struct CancelOnDropStream<S> {
        #[pin]
        inner: S,
        cancel: Option<CancellationToken>,
        eof_seen: bool,
    }

    impl<S> PinnedDrop for CancelOnDropStream<S> {
        fn drop(this: Pin<&mut Self>) {
            let this = this.project();
            // Cancel only on disconnect (drop before EOF). After normal EOF the
            // executor finalizer already built outcome with FinishReason::Stop;
            // firing cancel here would be a misleading signal.
            if !*this.eof_seen {
                if let Some(c) = this.cancel.take() {
                    c.cancel();
                }
            }
        }
    }
}

impl<S> CancelOnDropStream<S> {
    pub fn new(inner: S, cancel: CancellationToken) -> Self {
        Self {
            inner,
            cancel: Some(cancel),
            eof_seen: false,
        }
    }
}

impl<S: Stream> Stream for CancelOnDropStream<S> {
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.project();
        // Fuse: after EOF we never touch inner again. Some streams panic on
        // repoll past Ready(None); we promise stable Ready(None) regardless.
        if *this.eof_seen {
            return Poll::Ready(None);
        }
        match this.inner.poll_next(cx) {
            Poll::Ready(None) => {
                *this.eof_seen = true;
                Poll::Ready(None)
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::stream::{self, StreamExt};

    #[tokio::test]
    async fn cancel_fires_when_dropped_mid_stream() {
        let cancel = CancellationToken::new();
        let s = stream::iter(vec![1u8; 1000]);
        {
            let mut wrapped = Box::pin(CancelOnDropStream::new(s, cancel.clone()));
            // Read one item then drop the wrapper before draining.
            let _ = wrapped.next().await;
        }
        assert!(cancel.is_cancelled());
    }
}
