//! TentaFlow checks of the patches against a live broker (Apache Kafka 4.x or Redpanda).
//!
//! The tests do nothing unless `TENTAFLOW_KAFKA_BOOTSTRAP` is set (for example `127.0.0.1:19092`). The broker is
//! expected to have `auto.create.topics.enable=true` so that patch P3 is observable. Run them with
//! `cargo test --test tentaflow_live -- --test-threads=1 --nocapture`.
//!
//! `lz4_records_written_by_the_kafka_console_producer_are_read` and `transactional_producer_markers_do_not_stall_the_fetch`
//! read topics that the caller fills first (`TENTAFLOW_KAFKA_LZ4_TOPIC`, `TENTAFLOW_KAFKA_TXN_TOPIC`, plus the number of
//! visible records in `TENTAFLOW_KAFKA_EXPECTED`).

use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use rskafka::client::{
    ClientBuilder,
    partition::{Compression, OffsetAt, UnknownTopicHandling},
};
use rskafka::record::Record;
use tokio::net::TcpStream;

fn bootstrap() -> Option<String> {
    std::env::var("TENTAFLOW_KAFKA_BOOTSTRAP").ok()
}

// chrono is built without its `clock` feature here, so `Utc::now()` does not exist.
fn now() -> DateTime<Utc> {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    DateTime::from_timestamp_millis(millis as i64).unwrap()
}

fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", now().timestamp_millis())
}

/// A client whose connector counts the connections it opens.
async fn counting_client(
    bootstrap: &str,
) -> (
    rskafka::client::Client,
    Arc<AtomicUsize>,
    Arc<std::sync::Mutex<Vec<String>>>,
) {
    let opened = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (opened_in, seen_in) = (Arc::clone(&opened), Arc::clone(&seen));
    let client = ClientBuilder::new(vec![bootstrap.to_owned()])
        .connector(Arc::new(move |broker: &str| {
            opened_in.fetch_add(1, Ordering::SeqCst);
            seen_in.lock().unwrap().push(broker.to_owned());
            let broker = broker.to_owned();
            Box::pin(async move { TcpStream::connect(broker).await })
        }))
        .connect_timeout(Duration::from_secs(5))
        .build()
        .await
        .expect("client");
    (client, opened, seen)
}

fn record(value: &[u8]) -> Record {
    Record {
        key: Some(Bytes::from_static(b"k")),
        value: Some(Bytes::copy_from_slice(value)),
        headers: BTreeMap::from([("h".to_owned(), Bytes::from_static(b"v"))]),
        timestamp: now(),
    }
}

#[tokio::test]
async fn metadata_questions_do_not_create_topics() {
    let Some(bootstrap) = bootstrap() else { return };
    let (client, _, _) = counting_client(&bootstrap).await;
    let ghost = unique("tf-k0-ghost");

    // A partition client asks for the metadata of the topic; upstream let the broker create it.
    let result = client
        .partition_client(ghost.clone(), 0, UnknownTopicHandling::Error)
        .await;
    assert!(result.is_err(), "the topic must not exist: {result:?}");

    let ops = client
        .topic_authorized_operations(vec![ghost.clone()])
        .await
        .unwrap();
    println!("operations of a missing topic: {ops:?}");

    let topics = client.list_topics().await.unwrap();
    assert!(
        topics.iter().all(|t| t.name != ghost),
        "the broker created {ghost} (P3 does not work)"
    );
}

#[tokio::test]
async fn every_compression_round_trips_and_metadata_v8_reports_operations() {
    let Some(bootstrap) = bootstrap() else { return };
    let (client, opened, seen) = counting_client(&bootstrap).await;
    let topic = unique("tf-k0-codecs");
    client
        .controller_client()
        .unwrap()
        .create_topic(topic.clone(), 6, 1, 5_000)
        .await
        .unwrap();

    // The client connection (arbitrary broker) and the pooled connection of the broker (used by the controller client).
    let base = opened.load(Ordering::SeqCst);
    assert_eq!(
        base,
        2,
        "connections before the partition clients: {:?}",
        seen.lock().unwrap()
    );
    let mut partitions = vec![];
    for p in 0..6 {
        partitions.push(
            client
                .partition_client(topic.clone(), p, UnknownTopicHandling::Retry)
                .await
                .unwrap(),
        );
    }
    assert_eq!(
        opened.load(Ordering::SeqCst),
        base,
        "P8: 6 partition clients share the pooled connection of the broker"
    );

    let codecs = [
        ("none", Compression::NoCompression),
        ("gzip", Compression::Gzip),
        ("lz4", Compression::Lz4),
        ("snappy", Compression::Snappy),
        ("zstd", Compression::Zstd),
    ];
    let payload = vec![b'x'; 5_000];
    for (i, (name, codec)) in codecs.into_iter().enumerate() {
        let partition = &partitions[i];
        partition
            .produce(vec![record(&payload), record(b"second")], codec)
            .await
            .unwrap();
        let fetched = partition.fetch(0, 1..1_000_000, 1_000).await.unwrap();
        assert_eq!(fetched.records.len(), 2, "{name}");
        assert_eq!(
            fetched.records[0].record.value.as_deref(),
            Some(payload.as_slice()),
            "{name}"
        );
        assert_eq!(fetched.next_offset, 2, "{name}");
        println!("{name}: round trip ok, next_offset {}", fetched.next_offset);
    }
    assert_eq!(
        opened.load(Ordering::SeqCst),
        base + 5,
        "P8: produce shares the pool, each of the 5 fetching partitions has its own connection"
    );

    let ops = client
        .topic_authorized_operations(vec![topic.clone()])
        .await
        .unwrap();
    println!("operations of {topic}: {ops:?}");
    let ops = ops[0].operations.expect("Metadata v8 reports operations");
    assert!(ops.can_write() && ops.can_read() && ops.can_describe());

    // Reusing the clients must not open more connections (offsets and produce use the pool, fetches their own).
    let after_setup = opened.load(Ordering::SeqCst);
    for partition in &partitions {
        partition.get_offset(OffsetAt::Latest).await.unwrap();
    }
    for partition in &partitions[..5] {
        partition.fetch(0, 1..1_000_000, 100).await.unwrap();
    }
    assert_eq!(
        opened.load(Ordering::SeqCst),
        after_setup,
        "P8: connections are reused"
    );
}

/// A broker handles the requests of one connection one at a time, so fetches that wait for data must not share one.
#[tokio::test]
async fn concurrent_fetches_of_an_idle_partition_wait_in_parallel() {
    let Some(bootstrap) = bootstrap() else { return };
    let (client, _, _) = counting_client(&bootstrap).await;
    let topic = unique("tf-k0-idle");
    client
        .controller_client()
        .unwrap()
        .create_topic(topic.clone(), 1, 1, 5_000)
        .await
        .unwrap();
    let mut readers = vec![];
    for _ in 0..4 {
        readers.push(
            client
                .partition_client(topic.clone(), 0, UnknownTopicHandling::Retry)
                .await
                .unwrap(),
        );
    }

    // warm up: every reader opens its dedicated connection
    for reader in &readers {
        reader.fetch(0, 1..1_000_000, 0).await.unwrap();
    }

    for n in [2, 4] {
        let started = Instant::now();
        let fetches = readers[..n].iter().map(|r| async move {
            let t = Instant::now();
            r.fetch(0, 1..1_000_000, 500).await.unwrap();
            t.elapsed()
        });
        let each = futures::future::join_all(fetches).await;
        let total = started.elapsed();
        println!("{n} concurrent fetches with max_wait 500 ms: each {each:?}, total {total:?}");
        for took in &each {
            assert!(*took >= Duration::from_millis(450), "{took:?}");
        }
        assert!(
            total < Duration::from_millis(900),
            "{n} fetches took {total:?}, they were serialized on one connection"
        );
    }

    // A produce does not wait behind the long poll of a fetch of the same partition client.
    let reader = &readers[0];
    let long_poll = async {
        let t = Instant::now();
        let fetched = reader.fetch(0, 1..1_000_000, 3_000).await.unwrap();
        (t.elapsed(), fetched.records.len())
    };
    let produce = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let t = Instant::now();
        readers[1]
            .produce(vec![record(b"wake up")], Compression::NoCompression)
            .await
            .unwrap();
        t.elapsed()
    };
    let ((poll_took, got), produce_took) = tokio::join!(long_poll, produce);
    println!(
        "produce took {produce_took:?} while a fetch waited, the fetch returned {got} record after {poll_took:?}"
    );
    assert!(
        produce_took < Duration::from_millis(500),
        "{produce_took:?}"
    );
    assert_eq!(got, 1);
    assert!(
        poll_took < Duration::from_millis(1_500),
        "the fetch must end with the new record: {poll_took:?}"
    );
}

/// The caller can drop the connections of a broker that hangs: requests in flight fail at once and the next call
/// connects again.
#[tokio::test]
async fn invalidate_broker_drops_pooled_and_dedicated_connections() {
    let Some(bootstrap) = bootstrap() else { return };
    let broker_id: i32 = std::env::var("TENTAFLOW_KAFKA_BROKER_ID")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let (client, opened, _) = counting_client(&bootstrap).await;
    let topic = unique("tf-k0-invalidate");
    client
        .controller_client()
        .unwrap()
        .create_topic(topic.clone(), 1, 1, 5_000)
        .await
        .unwrap();
    let partition = client
        .partition_client(topic, 0, UnknownTopicHandling::Retry)
        .await
        .unwrap();
    partition.fetch(0, 1..1_000_000, 0).await.unwrap();
    let before = opened.load(Ordering::SeqCst);

    // a long poll is in flight when the connections are dropped
    let poll = partition.fetch(0, 1..1_000_000, 1_000);
    let drop_connections = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        client.invalidate_broker(broker_id, "test: broker does not answer")
    };
    let (polled, dropped) = tokio::join!(poll, drop_connections);

    polled.expect("the fetch is retried on a new connection");
    assert_eq!(dropped, 2, "the pooled and the dedicated connection");
    partition.get_offset(OffsetAt::Latest).await.unwrap();
    assert_eq!(
        opened.load(Ordering::SeqCst),
        before + 2,
        "both connections were opened again"
    );
}

#[tokio::test]
async fn lz4_records_produced_by_rskafka_for_the_kafka_console_consumer() {
    let Some(bootstrap) = bootstrap() else { return };
    let Ok(topic) = std::env::var("TENTAFLOW_KAFKA_LZ4_OUT_TOPIC") else {
        return;
    };
    let (client, _, _) = counting_client(&bootstrap).await;
    client
        .controller_client()
        .unwrap()
        .create_topic(topic.clone(), 1, 1, 5_000)
        .await
        .unwrap();
    let partition = client
        .partition_client(topic, 0, UnknownTopicHandling::Retry)
        .await
        .unwrap();
    let records = (0..50)
        .map(|i| record(format!("lz4-from-rskafka-{i}-{}", "y".repeat(200)).as_bytes()))
        .collect();
    partition.produce(records, Compression::Lz4).await.unwrap();
}

#[tokio::test]
async fn lz4_records_written_by_the_kafka_console_producer_are_read() {
    let Some(bootstrap) = bootstrap() else { return };
    let Ok(topic) = std::env::var("TENTAFLOW_KAFKA_LZ4_TOPIC") else {
        return;
    };
    let expected: usize = std::env::var("TENTAFLOW_KAFKA_EXPECTED")
        .unwrap()
        .parse()
        .unwrap();
    let (client, _, _) = counting_client(&bootstrap).await;
    let partition = client
        .partition_client(topic, 0, UnknownTopicHandling::Error)
        .await
        .unwrap();

    let fetched = partition.fetch(0, 1..10_000_000, 1_000).await.unwrap();

    println!(
        "read {} records, first {:?}",
        fetched.records.len(),
        fetched.records.first().map(|r| String::from_utf8_lossy(
            r.record.value.as_deref().unwrap_or_default()
        )
        .into_owned())
    );
    assert_eq!(fetched.records.len(), expected);
    assert_eq!(fetched.next_offset, expected as i64);
}

#[tokio::test]
async fn transactional_producer_markers_do_not_stall_the_fetch() {
    let Some(bootstrap) = bootstrap() else { return };
    let Ok(topic) = std::env::var("TENTAFLOW_KAFKA_TXN_TOPIC") else {
        return;
    };
    let expected: usize = std::env::var("TENTAFLOW_KAFKA_EXPECTED")
        .unwrap()
        .parse()
        .unwrap();
    let (client, _, _) = counting_client(&bootstrap).await;
    let partition = client
        .partition_client(topic, 0, UnknownTopicHandling::Error)
        .await
        .unwrap();

    let (mut offset, mut records, mut fetches) = (0, 0, 0);
    loop {
        let fetched = partition.fetch(offset, 1..1_000_000, 500).await.unwrap();
        fetches += 1;
        records += fetched.records.len();
        println!(
            "fetch at {offset}: {} records, next_offset {}, lso {:?}, hwm {}",
            fetched.records.len(),
            fetched.next_offset,
            fetched.last_stable_offset,
            fetched.high_watermark
        );
        if fetched.next_offset == offset {
            break;
        }
        offset = fetched.next_offset;
        assert!(fetches < 10_000, "the reader does not advance");
    }
    let end = partition.get_offset(OffsetAt::Latest).await.unwrap();
    assert_eq!(records, expected);
    assert_eq!(
        offset, end,
        "the reader must reach the end of the log, markers included"
    );

    // A reader that sits right in front of the last transaction marker gets no record and must still move past it.
    let at_marker = partition.fetch(end - 1, 1..1_000_000, 500).await.unwrap();
    println!(
        "fetch at the last marker {}: {} records, next_offset {}",
        end - 1,
        at_marker.records.len(),
        at_marker.next_offset
    );
    assert!(at_marker.records.is_empty());
    assert_eq!(at_marker.next_offset, end);
}
