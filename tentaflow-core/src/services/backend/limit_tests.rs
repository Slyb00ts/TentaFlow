//! `max_concurrent` as a real in-flight limit, observed from the server side of
//! a fake HTTP backend: the server counts the requests it holds open at once.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore};

use super::BackendClient;
use crate::api::openai::types::TTSRequest;
use crate::config::{ConnectionType, ServiceBackend};
use crate::error::CoreError;
use crate::services::limiter::ServiceLimiter;
use crate::services::runtime::{CircuitBreakerConfig, CircuitState};

/// No wait in these tests may take longer; a hang fails the test instead of
/// stalling the run.
const HANG: Duration = Duration::from_secs(10);

/// Server of one test. A request is "in flight" from the moment its body is read
/// until the test lets it answer.
struct FakeBackend {
    url: String,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    arrived: Semaphore,
    arrivals: AtomicUsize,
    /// One permit lets one held request answer.
    answer: Semaphore,
    /// Streams end when this is notified (one waiter per stream).
    end_streams: Notify,
}

impl FakeBackend {
    async fn start() -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let backend = Arc::new(Self {
            url: format!("http://{}", listener.local_addr().unwrap()),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            arrived: Semaphore::new(0),
            arrivals: AtomicUsize::new(0),
            answer: Semaphore::new(0),
            end_streams: Notify::new(),
        });
        let server = backend.clone();
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(server.clone().serve(socket));
            }
        });
        backend
    }

    async fn serve(self: Arc<Self>, mut socket: TcpStream) {
        let mut buf = Vec::new();
        let body_start = loop {
            let mut chunk = [0u8; 4096];
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..body_start]).to_ascii_lowercase();
        let length: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        while buf.len() < body_start + length {
            let mut chunk = [0u8; 4096];
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let streaming = String::from_utf8_lossy(&buf[body_start..]).contains("\"stream\":true");

        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        self.arrivals.fetch_add(1, Ordering::SeqCst);
        self.arrived.add_permits(1);

        if streaming {
            let _ = socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                )
                .await;
            self.end_streams.notified().await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            let _ = socket.write_all(b"data: [DONE]\n\n").await;
        } else {
            self.answer.acquire().await.unwrap().forget();
            // Counted out before the answer is written: the client frees its
            // slot only after it has read the answer.
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc")
                .await;
        }
        let _ = socket.shutdown().await;
    }

    /// Waits until `n` more requests reached the server.
    async fn wait_for_arrivals(&self, n: u32) {
        tokio::time::timeout(HANG, self.arrived.acquire_many(n))
            .await
            .expect("the server never saw the request")
            .unwrap()
            .forget();
    }

    fn let_answer(&self, n: usize) {
        self.answer.add_permits(n);
    }
}

fn client(backend: &FakeBackend, limiter: Arc<ServiceLimiter>) -> Arc<BackendClient> {
    client_with_breaker(backend, limiter, None)
}

fn client_with_breaker(
    backend: &FakeBackend,
    limiter: Arc<ServiceLimiter>,
    breaker: Option<CircuitBreakerConfig>,
) -> Arc<BackendClient> {
    let config = ServiceBackend {
        connection: ConnectionType::OpenAIApi {
            url: backend.url.clone(),
            api_key: Some("test".into()),
            api_key_env: None,
            extra_headers: Vec::new(),
            custom_endpoint: None,
            request_format: None,
            tts_config: None,
        },
        // Deliberately not the limit: it only sizes the idle pool.
        max_concurrent: 64,
        timeout_ms: 30_000,
        weight: 1,
        model_name_override: None,
        health_check_path: None,
    };
    Arc::new(
        BackendClient::new(config, breaker)
            .expect("client")
            .with_limiter(limiter),
    )
}

fn speech() -> TTSRequest {
    TTSRequest {
        model: "m".into(),
        input: "hello".into(),
        voice: "alloy".into(),
        response_format: None,
        speed: None,
        language: None,
    }
}

async fn call(client: Arc<BackendClient>) -> crate::error::Result<Vec<u8>> {
    client.audio_speech(&speech()).await
}

fn is_busy(result: &crate::error::Result<Vec<u8>>) -> bool {
    matches!(
        result
            .as_ref()
            .err()
            .and_then(|e| e.downcast_ref::<CoreError>()),
        Some(CoreError::BackendBusy { .. })
    )
}

async fn done<T>(task: tokio::task::JoinHandle<T>) -> T {
    tokio::time::timeout(HANG, task)
        .await
        .expect("task hung")
        .expect("task panicked")
}

/// Polls `condition` (yielding between polls) until it holds.
async fn until(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(HANG, async {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the condition never held");
}

/// A negative ("nothing else arrived") can only be observed over a window.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

#[tokio::test]
async fn five_concurrent_requests_never_exceed_two_in_flight() {
    let backend = FakeBackend::start().await;
    let limiter = ServiceLimiter::with_limit("t", 2, Duration::from_secs(20));
    let client = client(&backend, limiter.clone());

    let calls: Vec<_> = (0..5).map(|_| tokio::spawn(call(client.clone()))).collect();

    backend.wait_for_arrivals(2).await;
    // Two are in flight, two wait (the queue is as long as the limit) and the
    // fifth is refused at once.
    until(|| limiter.stats().waiting == 2 && limiter.stats().rejected == 1).await;
    settle().await;
    assert_eq!(backend.in_flight.load(Ordering::SeqCst), 2);
    assert_eq!(
        backend.arrivals.load(Ordering::SeqCst),
        2,
        "the waiting ones are not sent"
    );

    backend.let_answer(5);
    let mut served = 0;
    let mut refused = 0;
    for call in calls {
        match done(call).await {
            Ok(body) => {
                assert_eq!(body, b"abc");
                served += 1;
            }
            Err(e) => {
                assert!(matches!(
                    e.downcast_ref::<CoreError>(),
                    Some(CoreError::BackendBusy { .. })
                ));
                refused += 1;
            }
        }
    }
    assert_eq!((served, refused), (4, 1));
    assert_eq!(backend.arrivals.load(Ordering::SeqCst), 4);
    assert_eq!(backend.max_in_flight.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_busy_timeout_does_not_use_up_the_half_open_probe() {
    let backend = FakeBackend::start().await;
    let limiter = ServiceLimiter::with_limit("t", 1, Duration::from_millis(100));
    let client = client_with_breaker(
        &backend,
        limiter.clone(),
        Some(CircuitBreakerConfig {
            threshold: 1,
            timeout_ms: 20,
            half_open_max_calls: 1,
        }),
    );

    // Open the circuit, let its timeout pass, and move it to half-open.
    let breaker = client.circuit_breaker();
    breaker.record_failure();
    tokio::time::sleep(Duration::from_millis(60)).await;
    drop(breaker.admit().expect("the timeout has passed"));
    assert_eq!(breaker.state(), CircuitState::HalfOpen);

    // A call that gives up waiting for a slot never reached the breaker.
    let held = limiter.acquire().await.unwrap();
    assert!(is_busy(&call(client.clone()).await));
    drop(held);

    // So the next call is still allowed to probe, and closes the circuit.
    backend.let_answer(1);
    call(client.clone())
        .await
        .expect("the probe was not used up by the busy call");
    assert_eq!(breaker.state(), CircuitState::Closed);
}
