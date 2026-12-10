// =============================================================================
// File: flow_runtime/tests/bounded_drop_oldest_tests.rs - channel primitive
// =============================================================================

use crate::flow_runtime::bounded_drop_oldest::BoundedDropOldest;

#[tokio::test]
async fn send_above_cap_drops_oldest() {
    let ch = BoundedDropOldest::<u32>::new(3);
    for v in 0..5 {
        ch.send(v);
    }
    assert_eq!(ch.dropped(), 2);
    assert_eq!(ch.len(), 3);
    // 0 and 1 evicted; 2,3,4 remain in FIFO order.
    assert_eq!(ch.recv().await, Some(2));
    assert_eq!(ch.recv().await, Some(3));
    assert_eq!(ch.recv().await, Some(4));
}
