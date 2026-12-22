// =============================================================================
// File: services/stream_hub/tests.rs - round-trip + lifecycle coverage
// =============================================================================

use std::sync::atomic::Ordering;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::broadcast;

use super::source::{BinaryStreamSource, BROADCAST_CAPACITY};
use super::StreamHub;

/// Minimal in-memory source used across all tests. The internal sender is
/// exposed via `tx_clone` so tests can drive the broadcast channel directly.
struct FakeSource {
    id: String,
    mime: String,
    init: Option<Bytes>,
    tx: broadcast::Sender<Bytes>,
}

impl FakeSource {
    fn new(id: &str, init: Option<Bytes>) -> (Arc<Self>, broadcast::Sender<Bytes>) {
        let (tx, _rx) = broadcast::channel(BROADCAST_CAPACITY);
        let producer = tx.clone();
        let src = Arc::new(Self {
            id: id.to_string(),
            mime: "application/octet-stream".to_string(),
            init,
            tx,
        });
        (src, producer)
    }
}

#[async_trait::async_trait]
impl BinaryStreamSource for FakeSource {
    fn id(&self) -> &str {
        &self.id
    }
    fn mime_type(&self) -> &str {
        &self.mime
    }
    async fn init_segment(&self) -> Option<Bytes> {
        self.init.clone()
    }
    fn chunk_broadcaster(&self) -> Option<broadcast::Sender<Bytes>> {
        Some(self.tx.clone())
    }
}

/// Each test gets a reference to the process-wide hub; isolation between
/// tests is via unique stream ids.
fn hub() -> Arc<StreamHub> {
    Arc::clone(StreamHub::global())
}

#[tokio::test]
async fn last_unsubscribe_drops_source() {
    let hub = hub();
    let id = "test:last_drop";

    hub.register_factory(
        id.to_string(),
        Box::new(|| Ok(FakeSource::new("drop", None).0)),
    )
    .unwrap();

    let h1 = hub.subscribe(id).await.unwrap();
    let h2 = hub.subscribe(id).await.unwrap();
    assert!(hub.is_active(id));
    assert_eq!(hub.subscriber_count(id), 2);

    drop(h1);
    assert!(hub.is_active(id));
    assert_eq!(hub.subscriber_count(id), 1);

    drop(h2);
    assert!(
        !hub.is_active(id),
        "source must be removed when count hits 0"
    );
    assert_eq!(hub.subscriber_count(id), 0);

    hub.unregister_factory(id);
}

/// RAII-covers-await invariant for the fast (already-active) path: on a
/// `dynamic_init()==true` source the subscriber counter is incremented BEFORE
/// the per-subscriber `init_segment().await`, and the `SubscriberToken` is
/// constructed in the same step (before the await). If the subscribe future is
/// dropped mid-await (client disconnect / caller timeout), the token's Drop
/// still runs and returns the counter to 0 - no leaked refcount keeping the
/// source alive forever. The first call (creation init) is fast so the source
/// becomes active; every later per-subscriber fetch is slow, suspending the
/// future exactly inside the increment→await window.
#[tokio::test]
async fn dropped_subscribe_during_slow_dynamic_init_leaves_no_leak() {
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    struct SlowInitSource {
        id: String,
        mime: String,
        tx: broadcast::Sender<Bytes>,
        creation_done: AtomicBool,
    }
    #[async_trait::async_trait]
    impl BinaryStreamSource for SlowInitSource {
        fn id(&self) -> &str {
            &self.id
        }
        fn mime_type(&self) -> &str {
            &self.mime
        }
        async fn init_segment(&self) -> Option<Bytes> {
            // First call = creation init: return immediately so the source goes
            // active. Every subsequent per-subscriber fetch is slow so the test
            // can drop the future while suspended inside the await window.
            if self.creation_done.swap(true, Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            Some(Bytes::from_static(b"INIT"))
        }
        fn chunk_broadcaster(&self) -> Option<broadcast::Sender<Bytes>> {
            Some(self.tx.clone())
        }
        fn dynamic_init(&self) -> bool {
            true
        }
    }

    let hub = hub();
    let id = "lidar:slow-dynamic-init-cancel-test";
    hub.register_factory(
        id.to_string(),
        Box::new(move || {
            let (tx, _rx) = broadcast::channel(BROADCAST_CAPACITY);
            Ok(Arc::new(SlowInitSource {
                id: "lidar:slow-dynamic-init-cancel-test".to_string(),
                mime: "application/octet-stream".to_string(),
                tx,
                creation_done: AtomicBool::new(false),
            }) as Arc<dyn BinaryStreamSource>)
        }),
    )
    .unwrap();

    // Prime: creation init is fast, so this completes and the source is active.
    let primer = hub.subscribe(id).await.unwrap();
    assert!(hub.is_active(id));
    assert_eq!(hub.subscriber_count(id), 1);

    // Second subscribe takes the fast active path: it does fetch_add (count→2),
    // builds the token, then suspends in the slow per-subscriber init. The
    // timeout drops that future mid-await; the token's Drop must decrement back.
    let timed = tokio::time::timeout(Duration::from_millis(50), hub.subscribe(id)).await;
    assert!(timed.is_err(), "slow dynamic init must not finish in time");
    assert_eq!(
        hub.subscriber_count(id),
        1,
        "cancelled subscribe mid-init must not leak a refcount"
    );

    drop(primer);
    assert_eq!(hub.subscriber_count(id), 0);
    assert!(!hub.is_active(id), "source freed once all handles drop");
    hub.unregister_factory(id);
}
