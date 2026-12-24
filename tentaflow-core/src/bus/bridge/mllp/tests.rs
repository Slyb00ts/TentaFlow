// Over real connections on this computer, both sides of the protocol. Every port is on
// 127.0.0.1. The names and numbers of patients are made up.

use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::json;
use tentaflow_health::mllp::{frame, Frames};
use tentaflow_protocol::environment::NodeEnvironment;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use super::super::driver::{
    DriverRoute, ErrorClass, InMessage, OutMessage, ReceiveLimits, ResolvedHost, SendOutcome,
};
use super::super::model::{BridgeRoute, BridgeSecret};
use super::super::tls::OwnSide;
use super::*;

const RESULT: &str =
    "MSH|^~\\&|LAB|SZPITAL|REJESTR|CMC|20261223101500||ORU^R01^ORU_R01|LAB-1|P|2.5.1|||||||\r\
PID|1||123456^^^SZPITAL||Kowalski^Jan||19800101|M\r\
OBR|1|||718-7^Hemoglobina^LN\r\
OBX|1|NM|718-7^Hemoglobina^LN||13.5|g/dL|||||F\r";

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn config(endpoint: Value, tls: Value, routes: &[(RouteDirection, Value)]) -> BridgeConfig {
    let route = |(direction, external): &(RouteDirection, Value)| BridgeRoute {
        route_id: uuid::Uuid::new_v4().to_string(),
        direction: *direction,
        topic: "wyniki".to_string(),
        enabled: true,
        external: external.clone(),
        mapping: Value::Null,
        loop_guard: Value::Null,
        on_reject: Value::Null,
        created_at_ms: None,
    };
    BridgeConfig {
        name: "szpital".to_string(),
        kind: BridgeKind::Mllp,
        environment: "dev".to_string(),
        endpoint: map(endpoint),
        tls: map(tls),
        auth: Map::new(),
        limits: None,
        routes: routes.iter().map(route).collect(),
    }
}

fn listening(port: u16) -> Value {
    json!({"role": "listen", "hosts": ["127.0.0.1"], "port": port, "allow": ["127.0.0.1"]})
}

fn connecting(port: u16) -> Value {
    json!({"role": "connect", "hosts": ["127.0.0.1"], "port": port, "answer_timeout_ms": 1000})
}

async fn driver(
    endpoint: Value,
    tls: Value,
    key: Option<&str>,
) -> Result<Arc<dyn BridgeDriver>, DriverError> {
    let config = config(endpoint, tls, &[]);
    let port = config.endpoint["port"].as_u64().unwrap() as u16;
    let key = key.map(|key| BridgeSecret::new(key.to_string()));
    let settings = TlsSettings::from_json(&config.tls).unwrap();
    let tls = OwnSide::build(&settings, key.as_ref(), config.listens()).unwrap();
    let spec = DriverSpec {
        kind: BridgeKind::Mllp,
        instance_id: "i".to_string(),
        bridge_id: uuid::Uuid::new_v4().to_string(),
        endpoint: config.endpoint,
        auth: Map::new(),
        limits: Map::new(),
        tls: tls.client,
        secrets: BTreeMap::new(),
        addresses: vec![ResolvedHost {
            host: "localhost".to_string(),
            addrs: vec![([127, 0, 0, 1], port).into()],
        }],
        env: NodeEnvironment::Dev,
        cursor: None,
        server_tls: tls.server,
    };
    MllpDriverFactory.connect(&spec).await
}

fn route() -> DriverRoute {
    DriverRoute {
        route_id: "r1".to_string(),
        external: Value::Null,
    }
}

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

async fn received(driver: &dyn BridgeDriver) -> Vec<InMessage> {
    let limits = ReceiveLimits {
        max_messages: 10,
        max_bytes: 1024 * 1024,
        wait: Duration::from_millis(50),
    };
    driver.receive(&route(), limits).await.unwrap()
}

/// Reads until a message comes.
async fn next(driver: &dyn BridgeDriver) -> InMessage {
    loop {
        if let Some(message) = received(driver).await.pop() {
            return message;
        }
    }
}

/// A listener with its port open.
async fn open_listener(endpoint: Value, tls: Value, key: Option<&str>) -> Arc<dyn BridgeDriver> {
    let listener = driver(endpoint, tls, key).await.unwrap();
    assert!(received(&*listener).await.is_empty());
    listener
}

/// A hospital system that waits for the answer to each message.
struct Hospital<S> {
    stream: S,
    frames: Frames,
}

impl Hospital<TcpStream> {
    async fn at(port: u16) -> Self {
        Self::over(TcpStream::connect(("127.0.0.1", port)).await.unwrap())
    }
}

impl<S: Stream> Hospital<S> {
    fn over(stream: S) -> Self {
        Self {
            stream,
            frames: Frames::new(PIECE),
        }
    }

    /// `None`: the connection ended.
    async fn heard(&mut self) -> Option<String> {
        let mut piece = [0; 512];
        loop {
            if let Some(message) = self.frames.take().unwrap() {
                return Some(String::from_utf8(message).unwrap());
            }
            match self.stream.read(&mut piece).await {
                Ok(length) if length > 0 => self.frames.push(&piece[..length]),
                _ => return None,
            }
        }
    }

    async fn says(&mut self, message: &str) -> Option<String> {
        self.stream
            .write_all(&frame(message.as_bytes()))
            .await
            .ok()?;
        self.heard().await
    }
}

fn says(port: u16, message: &str) -> JoinHandle<Option<String>> {
    let message = message.to_string();
    tokio::spawn(async move { Hospital::at(port).await.says(&message).await })
}

fn code(answer: Option<String>) -> String {
    let answer = answer.expect("the sender hears an answer");
    let acknowledged = answer.split("MSA|").nth(1).unwrap();
    acknowledged.chars().take(2).collect()
}

fn out(message: &str) -> OutMessage {
    OutMessage {
        destination: None,
        key: None,
        partition: 0,
        headers: Vec::new(),
        payload: Bytes::from(message.to_string()),
        content_type: None,
        correlation_id: None,
        msg_id: String::new(),
        prebuilt: None,
        record: None,
    }
}

/// A hospital system that takes messages. `answer` says what to say to each; `None` hangs
/// up instead.
async fn receiver(answer: impl Fn(&str) -> Option<String> + Send + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut hospital = Hospital::over(stream);
            while let Some(message) = hospital.heard().await {
                let number = message.split('|').nth(9).unwrap();
                let Some(said) = answer(number) else {
                    break;
                };
                let answer = format!("MSH|^~\\&|LAB|SZPITAL|||||ACK|1|P|2.5.1\r{said}\r");
                hospital
                    .stream
                    .write_all(&frame(answer.as_bytes()))
                    .await
                    .unwrap();
            }
        }
    });
    port
}

fn numbered(number: &str) -> OutMessage {
    out(&RESULT.replace("LAB-1", number))
}

#[test]
fn settings_that_would_lose_messages_or_let_anybody_in_are_refused() {
    use RouteDirection::{In, Out};
    let field = |endpoint, tls, routes: &[(RouteDirection, Value)]| {
        validate_config(&config(endpoint, tls, routes)).map_err(|e| e.field)
    };
    let refused = |field: &str| Err(field.to_string());
    let open = json!({"role": "listen", "hosts": ["127.0.0.1"], "port": 2575});
    let certificate = json!({"mode": "server", "client_cert_pem": "x"});
    let known = json!({"mode": "mutual", "client_cert_pem": "x", "ca_pem": "y"});
    let into = [(In, Value::Null)];
    assert_eq!(field(listening(2575), json!({}), &into), Ok(()));
    assert_eq!(
        field(connecting(2575), json!({}), &[(Out, Value::Null)]),
        Ok(())
    );
    assert_eq!(field(open.clone(), known, &into), Ok(()));

    assert_eq!(
        field(open.clone(), json!({}), &into),
        refused("endpoint.allow")
    );
    assert_eq!(field(open, certificate, &into), refused("endpoint.allow"));
    let nameless = json!({"mode": "server"});
    let place = refused("tls.client_cert_pem");
    assert_eq!(field(listening(2575), nameless, &into), place);
    let host = json!({"role": "listen", "hosts": ["szpital.example.org"], "port": 2575});
    assert_eq!(field(host, json!({}), &into), refused("endpoint.hosts"));
    let direction = refused("routes[0].direction");
    assert_eq!(field(connecting(2575), json!({}), &into), direction);
    let two = [(In, Value::Null), (In, Value::Null)];
    assert_eq!(field(listening(2575), json!({}), &two), refused("routes"));
    let letters = [(In, json!({"letters": "nie ma takich"}))];
    let place = refused("routes[0].external.letters");
    assert_eq!(field(listening(2575), json!({}), &letters), place);

    let mut dropping = config(listening(2575), json!({}), &into);
    dropping.routes[0].on_reject = json!("drop");
    let refusal = validate_config(&dropping).unwrap_err();
    assert_eq!(refusal.field, "routes[0].on_reject");
}

#[tokio::test]
async fn a_message_is_answered_once_it_is_kept_and_its_repeat_is_known() {
    let port = free_port().await;
    let listener = open_listener(listening(port), json!({}), None).await;

    let mut sender = says(port, RESULT);
    let first = next(&*listener).await;
    assert_eq!(first.payload, RESULT.as_bytes());
    assert_eq!(first.key.as_deref(), Some(b"LAB|SZPITAL".as_slice()));
    assert_eq!(
        (first.source.as_str(), first.src_id.as_str()),
        ("mllp://127.0.0.1", "LAB-1")
    );
    let early = tokio::time::timeout(Duration::from_millis(100), &mut sender).await;
    assert!(early.is_err(), "answered before the message was kept");
    listener.ack(&route(), &[first.token]).await.unwrap();
    assert_eq!(code(sender.await.unwrap()), "AA");

    let mut hospital = Hospital::at(port).await;
    let again = RESULT.replace("20261223101500", "20261223101900");
    let other = RESULT.replace("13.5", "9.1");
    for (message, is_the_same) in [(again, true), (other, false)] {
        let (answer, ()) = tokio::join!(hospital.says(&message), async {
            let message = next(&*listener).await;
            assert_eq!(message.stream == first.stream, is_the_same);
            listener.ack(&route(), &[message.token]).await.unwrap();
        });
        assert_eq!(code(answer), "AA");
    }
}

#[tokio::test]
async fn a_message_that_cannot_be_kept_is_never_called_taken() {
    let port = free_port().await;
    let listener = open_listener(listening(port), json!({}), None).await;

    let sender = says(port, RESULT);
    let message = next(&*listener).await;
    listener.reject(&route(), &[message.token]).await.unwrap();
    assert_eq!(code(sender.await.unwrap()), "AE");

    // Refused at the door: the pump hears how many and why, without a word of them.
    let mut hospital = Hospital::at(port).await;
    let unnumbered = RESULT.replace("LAB-1", "");
    assert_eq!(code(hospital.says(&unnumbered).await), "AE");
    assert_eq!(code(hospital.says("PID|1||Kowalski").await), "AR");
    let refused = listener.take_refusals(&route()).unwrap();
    assert_eq!((refused.messages, refused.code), (2, "message_refused"));
    assert!(!refused.text.contains("Kowalski"), "{}", refused.text);
    assert_eq!(listener.take_refusals(&route()), None);

    // The node stops leading the topic while a message waits.
    let sender = says(port, RESULT);
    next(&*listener).await;
    listener.release(&route()).await;
    assert_eq!(code(sender.await.unwrap()), "AR");
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
}

#[tokio::test]
async fn only_named_addresses_and_as_many_as_allowed_get_in() {
    let port = free_port().await;
    let mut endpoint = listening(port);
    endpoint["allow"] = json!(["10.1.0.0/16"]);
    let listener = open_listener(endpoint, json!({}), None).await;
    assert_eq!(Hospital::at(port).await.says(RESULT).await, None);
    let refused = listener.take_refusals(&route()).unwrap();
    assert_eq!((refused.messages, refused.code), (0, "peer_not_allowed"));
    listener.close().await;

    let mut endpoint = listening(port);
    endpoint["max_connections"] = json!(1);
    let listener = open_listener(endpoint, json!({}), None).await;
    let mut first = Hospital::at(port).await;
    assert_eq!(code(first.says("PID|1").await), "AR");
    assert_eq!(Hospital::at(port).await.says(RESULT).await, None);
    let refused = listener.take_refusals(&route()).unwrap();
    assert_eq!(refused.code, "too_many_connections");
    drop(first);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(code(Hospital::at(port).await.says("PID|1").await), "AR");
}

#[tokio::test]
async fn the_test_of_a_listener_says_whether_its_port_can_be_opened() {
    let port = free_port().await;
    let listener = driver(listening(port), json!({}), None).await.unwrap();
    assert_eq!(listener.check_endpoints().await, Ok(0));
    let taken = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let fault = listener.check_endpoints().await.unwrap_err();
    assert_eq!(fault.error.code, "port_in_use");
    drop(taken);

    received(&*listener).await;
    assert_eq!(listener.check_endpoints().await, Ok(0), "its own port");
    let stranger = driver(listening(port), json!({}), None).await.unwrap();
    assert!(stranger.check_endpoints().await.is_err());
}

struct Certificate {
    certificate: String,
    key: String,
}

fn certificate(name: &str) -> Certificate {
    let made = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    Certificate {
        certificate: made.cert.pem(),
        key: made.signing_key.serialize_pem(),
    }
}

fn mutual(own: &Certificate, other: &Certificate) -> Value {
    json!({"mode": "mutual", "client_cert_pem": own.certificate, "ca_pem": other.certificate})
}

#[tokio::test]
async fn with_certificates_on_both_sides_only_the_known_one_gets_in() {
    let (ours, known, stranger) = (
        certificate("localhost"),
        certificate("szpital"),
        certificate("obcy"),
    );
    let port = free_port().await;
    let endpoint = json!({"role": "listen", "hosts": ["127.0.0.1"], "port": port});
    let listener = open_listener(endpoint, mutual(&ours, &known), Some(&ours.key)).await;

    let sender = driver(connecting(port), mutual(&known, &ours), Some(&known.key));
    let sender = sender.await.unwrap();
    assert_eq!(sender.check_endpoints().await, Ok(0));
    let to = route();
    let (sent, ()) = tokio::join!(sender.send(&to, vec![out(RESULT)]), async {
        let message = next(&*listener).await;
        assert_eq!(message.payload, RESULT.as_bytes());
        listener.ack(&route(), &[message.token]).await.unwrap();
    });
    assert_eq!(sent, Ok(vec![SendOutcome::Delivered]));

    let sender = driver(
        connecting(port),
        mutual(&stranger, &ours),
        Some(&stranger.key),
    );
    let error = match sender.await {
        Err(error) => error,
        Ok(sender) => sender.check_endpoints().await.unwrap_err().error,
    };
    assert_eq!(
        (error.class, error.code.as_str()),
        (ErrorClass::Config, "tls_certificate")
    );
    // Without TLS nobody understands anybody.
    assert_eq!(Hospital::at(port).await.says(RESULT).await, None);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(listener.take_refusals(&route()).unwrap().code, "peer_tls");
}

#[tokio::test]
async fn an_answer_decides_what_becomes_of_a_message_we_send() {
    let port = receiver(|number| {
        Some(match number {
            "ZLA" => format!("MSA|AE|{number}|Kowalski\rERR||PID^1^3|101^x^HL70357|E||||Kowalski"),
            "POTEM" => format!("MSA|AR|{number}"),
            _ => format!("MSA|AA|{number}"),
        })
    })
    .await;
    let sender = driver(connecting(port), json!({}), None).await.unwrap();
    let batch = ["LAB-1", "ZLA", "LAB-2", "POTEM", "LAB-3"].map(numbered);
    let outcomes = sender.send(&route(), batch.to_vec()).await.unwrap();
    assert_eq!(outcomes[0], SendOutcome::Delivered);
    let refused = "the receiver refused the message: AE, 101 at PID[1]-3".to_string();
    assert_eq!(outcomes[1], SendOutcome::Permanent(refused));
    assert_eq!(outcomes[2], SendOutcome::Delivered);
    // What stands behind a message that must wait waits as well.
    assert!(matches!(
        outcomes[3..],
        [SendOutcome::Retry(_), SendOutcome::Retry(_)]
    ));

    let unnumbered = sender.send(&route(), vec![numbered("")]).await.unwrap();
    assert!(matches!(&unnumbered[0], SendOutcome::Permanent(why) if why.contains("MSH-10")));
}

#[tokio::test]
async fn a_message_without_an_answer_is_sent_again_and_a_closed_connection_is_no_fault() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let seen = Arc::new(AtomicU32::new(0));
    let counter = seen.clone();
    let port = receiver(move |number| {
        let at = counter.fetch_add(1, Ordering::SeqCst);
        // The first is lost, the second gets the answer to another one.
        let named = if at == 1 { "INNA" } else { number };
        (at > 0).then(|| format!("MSA|AA|{named}"))
    })
    .await;
    let sender = driver(connecting(port), json!({}), None).await.unwrap();
    for _ in 0..2 {
        let batch = vec![numbered("LAB-1"), numbered("LAB-2")];
        let outcomes = sender.send(&route(), batch).await.unwrap();
        assert!(matches!(
            outcomes[..],
            [SendOutcome::Transient(_), SendOutcome::Retry(_)]
        ));
    }
    // A new connection is opened by itself.
    let outcomes = sender
        .send(&route(), vec![numbered("LAB-1")])
        .await
        .unwrap();
    assert_eq!(outcomes, [SendOutcome::Delivered]);
    assert_eq!(seen.load(Ordering::SeqCst), 3);

    let nobody = driver(connecting(free_port().await), json!({}), None).await;
    assert_eq!(nobody.err().map(|e| e.code), Some("network".to_string()));
}
