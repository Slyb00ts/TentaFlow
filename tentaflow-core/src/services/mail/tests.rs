// ===== File: services/mail/tests.rs - letters taken by a mail server on this computer =====

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use parking_lot::Mutex;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use super::*;

/// A letter as the server got it.
#[derive(Debug, Clone)]
pub(crate) struct Got {
    pub from: String,
    pub to: String,
    /// The headers, still encoded.
    pub head: String,
    pub subject: String,
    pub text: String,
    /// The names and the bytes of the files.
    pub files: Vec<(String, Vec<u8>)>,
}

/// How the server behaves.
#[derive(Clone, Default)]
pub(crate) struct Rules {
    /// Offers encryption with a certificate of its own authority.
    pub encrypts: bool,
    /// The login and the password it wants.
    pub asks: Option<(&'static str, &'static str)>,
    /// An address it takes no letters for.
    pub refuses: Option<&'static str>,
}

pub(crate) struct MailHouse {
    pub port: u16,
    /// The certificate of its authority, in PEM.
    pub authority: String,
    pub got: Arc<Mutex<Vec<Got>>>,
}

impl MailHouse {
    pub(crate) async fn open(rules: Rules) -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let got = Arc::new(Mutex::new(Vec::new()));
        let (authority, tls) = certificates();
        let kept = got.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (rules, tls, kept) = (rules.clone(), tls.clone(), kept.clone());
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let wants = talk(&mut stream, &rules, rules.encrypts, true, &kept).await;
                    if wants == Some(Talk::Encrypt) {
                        let inner = stream.into_inner();
                        if let Ok(stream) = tls.accept(inner).await {
                            let mut stream = BufReader::new(stream);
                            talk(&mut stream, &rules, false, false, &kept).await;
                        }
                    }
                });
            }
        });
        Self {
            port,
            authority,
            got,
        }
    }

    /// The settings that lead to it.
    pub(crate) fn server(&self) -> Server {
        Server {
            host: "127.0.0.1".into(),
            port: self.port,
            protection: Protection::None,
            login: String::new(),
            from: "tentaflow@szpital.pl".into(),
            authority: String::new(),
            flows_to: vec!["szpital.pl".into()],
        }
    }

    pub(crate) fn letters(&self) -> Vec<Got> {
        self.got.lock().clone()
    }
}

#[derive(PartialEq)]
enum Talk {
    Encrypt,
}

async fn talk<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut BufReader<S>,
    rules: &Rules,
    offers: bool,
    greets: bool,
    kept: &Mutex<Vec<Got>>,
) -> Option<Talk> {
    if greets {
        stream.write_all(b"220 house\r\n").await.ok()?;
    }
    let (mut from, mut to, mut signed_in) = (String::new(), String::new(), rules.asks.is_none());
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        let answer = match line.split_whitespace().next().unwrap_or_default() {
            "EHLO" => {
                let mut offer = String::from("250-house\r\n");
                if offers {
                    offer.push_str("250-STARTTLS\r\n");
                }
                if rules.asks.is_some() {
                    offer.push_str("250-AUTH PLAIN\r\n");
                }
                offer + "250 SIZE 1000000"
            }
            "STARTTLS" => {
                stream.write_all(b"220 go\r\n").await.ok()?;
                return Some(Talk::Encrypt);
            }
            "AUTH" => {
                let given = line.rsplit(' ').next().unwrap_or_default();
                let given = STANDARD.decode(given).unwrap_or_default();
                let (login, password) = rules.asks.unwrap_or_default();
                signed_in = given == format!("\0{login}\0{password}").into_bytes();
                if signed_in {
                    "235 yes"
                } else {
                    "535 5.7.8 who are you"
                }
                .into()
            }
            "MAIL" if !signed_in => "530 sign in first".into(),
            "MAIL" => {
                from = between(line);
                "250 ok".into()
            }
            "RCPT" => {
                to = between(line);
                if rules.refuses == Some(to.as_str()) {
                    "550 5.1.1 nobody of that name".into()
                } else {
                    "250 ok".into()
                }
            }
            "DATA" => {
                stream.write_all(b"354 go on\r\n").await.ok()?;
                let mut letter = String::new();
                loop {
                    let mut line = String::new();
                    stream.read_line(&mut line).await.ok()?;
                    if line == ".\r\n" {
                        break;
                    }
                    letter.push_str(line.strip_prefix('.').unwrap_or(&line));
                }
                kept.lock().push(read(&from, &to, &letter));
                "250 taken".into()
            }
            "QUIT" => {
                stream.write_all(b"221 bye\r\n").await.ok()?;
                return None;
            }
            _ => "250 ok".into(),
        };
        stream
            .write_all(format!("{answer}\r\n").as_bytes())
            .await
            .ok()?;
    }
}

fn between(line: &str) -> String {
    let inside = line
        .split_once('<')
        .and_then(|(_, rest)| rest.split_once('>'));
    inside
        .map(|(address, _)| address.to_string())
        .unwrap_or_default()
}

fn header(head: &str, name: &str) -> String {
    let start = format!("{name}: ");
    head.lines()
        .find_map(|line| line.strip_prefix(&start))
        .unwrap_or_default()
        .to_string()
}

/// The headers of a letter, or of a part of it, and what stands under them.
fn opened(part: &str) -> (String, Vec<u8>) {
    let (head, body) = part.split_once("\r\n\r\n").unwrap();
    // A long header goes on in the next line, which begins with a space.
    let head = head.replace("\r\n ", " ");
    let body = match header(&head, "Content-Transfer-Encoding").as_str() {
        "base64" => {
            let packed: String = body.split_whitespace().collect();
            STANDARD.decode(packed).unwrap()
        }
        "quoted-printable" => unquoted(body).into(),
        _ => body.into(),
    };
    (head, body)
}

fn read(from: &str, to: &str, letter: &str) -> Got {
    let (head, body) = opened(letter);
    let as_text = |bytes| String::from_utf8(bytes).unwrap().replace("\r\n", "\n");
    let kind = header(&head, "Content-Type");
    let (text, files) = match kind.split_once("boundary=\"") {
        Some((_, mark)) => {
            let mark = format!("--{}", mark.split('"').next().unwrap());
            let body = String::from_utf8(body).unwrap();
            let parts = body
                .split(&mark)
                .skip(1)
                .filter(|part| !part.starts_with("--"));
            let mut parts = parts.map(|part| opened(part.trim_start()));
            let (_, text) = parts.next().unwrap();
            let files = parts
                .map(|(head, bytes)| (file_name(&header(&head, "Content-Disposition")), bytes));
            (as_text(text), files.collect())
        }
        None => (as_text(body), Vec::new()),
    };
    Got {
        from: from.into(),
        to: to.into(),
        subject: words(&header(&head, "Subject")),
        head,
        text,
        files,
    }
}

/// `attachment; filename="a.csv"`, or `filename*0*=utf-8''%C5%BC…; filename*1*=…` (RFC 2231).
fn file_name(header: &str) -> String {
    let parts = header.split(';').map(str::trim);
    let packed: String = parts
        .filter_map(|part| part.strip_prefix("filename"))
        .filter_map(|part| part.split_once('='))
        .map(|(_, value)| value.trim_matches('"').trim_start_matches("utf-8''"))
        .collect();
    urlencoding::decode(&packed).unwrap().into_owned()
}

/// The text of a header, each word as it stands or as `=?utf-8?b?…?=`. The space
/// between two packed words is no part of the text (RFC 2047, 6.2).
fn words(header: &str) -> String {
    let mut text = String::new();
    let mut after_packed = false;
    for (at, word) in header.split(' ').enumerate() {
        let packed = word
            .strip_prefix("=?utf-8?b?")
            .and_then(|rest| rest.strip_suffix("?="));
        if at > 0 && !(after_packed && packed.is_some()) {
            text.push(' ');
        }
        match packed {
            Some(packed) => {
                text.push_str(&String::from_utf8(STANDARD.decode(packed).unwrap()).unwrap())
            }
            None => text.push_str(word),
        }
        after_packed = packed.is_some();
    }
    text
}

fn unquoted(text: &str) -> String {
    let text = text.replace("=\r\n", "");
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if first == b'=' && tail.len() >= 2 {
            let hex = std::str::from_utf8(&tail[..2]).unwrap();
            bytes.push(u8::from_str_radix(hex, 16).unwrap());
            rest = &tail[2..];
        } else {
            bytes.push(first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).unwrap()
}

/// An authority and what a server at 127.0.0.1 signed by it needs.
fn certificates() -> (String, tokio_rustls::TlsAcceptor) {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    let mut root = CertificateParams::new(Vec::<String>::new()).unwrap();
    root.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let root_key = KeyPair::generate().unwrap();
    let authority = root.self_signed(&root_key).unwrap().pem();
    let issuer = rcgen::Issuer::new(root, root_key);
    let key = KeyPair::generate().unwrap();
    let own = CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap();
    let own = own.signed_by(&key, &issuer).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der());
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![own.der().clone()], key.into())
        .unwrap();
    (authority, tokio_rustls::TlsAcceptor::from(Arc::new(config)))
}

const LETTER: Letter<'static> = Letter {
    to: "anna@szpital.pl",
    subject: "TentaFlow, serwerownia: usługa „opisy” nie działa",
    text: "Usługa „opisy” nie działa.\n.\nZażółć gęślą jaźń.\n",
    file: None,
};

#[tokio::test]
async fn a_letter_arrives_as_it_was_written() {
    let house = MailHouse::open(Rules::default()).await;
    send(&house.server(), None, &LETTER).await.unwrap();
    let [got] = &house.letters()[..] else {
        panic!("one letter")
    };
    assert_eq!(
        (got.from.as_str(), got.to.as_str()),
        ("tentaflow@szpital.pl", "anna@szpital.pl")
    );
    assert_eq!(got.subject, LETTER.subject);
    assert_eq!(got.text.trim_end(), LETTER.text.trim_end());
    assert!(
        got.head.contains("Auto-Submitted: auto-generated"),
        "{}",
        got.head
    );
    assert!(
        got.head.contains("From: TentaFlow <tentaflow@szpital.pl>"),
        "{}",
        got.head
    );
    assert!(
        got.head.contains("@szpital.pl>"),
        "an id of the letter: {}",
        got.head
    );

    // What stands in a name of a service writes no headers.
    let tricky = Letter {
        subject: "a\r\nBcc: obcy@example.com",
        ..LETTER
    };
    send(&house.server(), None, &tricky).await.unwrap();
    let head = &house.letters()[1].head;
    assert!(!head.lines().any(|line| line.starts_with("Bcc")), "{head}");
}

#[tokio::test]
async fn a_password_goes_only_over_an_encrypted_connection_to_a_known_server() {
    let house = MailHouse::open(Rules {
        encrypts: true,
        asks: Some(("tentaflow", "tajne")),
        ..Rules::default()
    })
    .await;
    let trouble = |server: Server, password: &'static str| async move {
        send(&server, Some(password), &LETTER)
            .await
            .err()
            .map(|e| e.trouble)
    };
    let known = Server {
        protection: Protection::StartTls,
        login: "tentaflow".into(),
        authority: house.authority.clone(),
        ..house.server()
    };
    assert_eq!(trouble(known.clone(), "tajne").await, None);
    assert_eq!(house.letters().len(), 1);
    assert_eq!(trouble(known.clone(), "zle").await, Some(Trouble::SignIn));

    let mut stranger = known.clone();
    stranger.authority.clear();
    assert_eq!(trouble(stranger, "tajne").await, Some(Trouble::Certificate));
    let mut in_clear = known.clone();
    in_clear.protection = Protection::None;
    assert_eq!(trouble(in_clear, "tajne").await, Some(Trouble::Protection));

    // A server that offers no encryption gets nothing.
    let open_house = MailHouse::open(Rules::default()).await;
    let mut wants_tls = known;
    wants_tls.port = open_house.port;
    assert_eq!(trouble(wants_tls, "tajne").await, Some(Trouble::Protection));
    assert_eq!((house.letters().len(), open_house.letters().len()), (1, 0));
}

#[tokio::test]
async fn what_stopped_a_letter_is_told_apart() {
    let house = MailHouse::open(Rules {
        refuses: Some("nikt@szpital.pl"),
        ..Rules::default()
    })
    .await;
    let to_nobody = Letter {
        to: "nikt@szpital.pl",
        ..LETTER
    };
    let refused = send(&house.server(), None, &to_nobody).await.unwrap_err();
    assert_eq!(refused.trouble, Trouble::Refused);
    assert!(
        refused.said.contains("nobody of that name"),
        "{}",
        refused.said
    );

    let closed = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let nobody_home = Server {
        port: closed,
        ..house.server()
    };
    let away = send(&nobody_home, None, &LETTER).await.unwrap_err();
    assert_eq!(away.trouble, Trouble::Unreachable, "{}", away.said);
}

#[test]
fn settings_that_could_not_work_are_not_taken() {
    let server = Server {
        host: "poczta.szpital.pl".into(),
        port: 587,
        protection: Protection::StartTls,
        login: "tentaflow".into(),
        from: "tentaflow@szpital.pl".into(),
        authority: String::new(),
        flows_to: Vec::new(),
    };
    assert_eq!(server.check(true), Ok(()));
    assert_eq!(server.check(false), Err(Wrong::PasswordMissing));
    let with = |edit: fn(&mut Server)| {
        let mut server = server.clone();
        edit(&mut server);
        server.check(true)
    };
    assert_eq!(with(|s| s.host = "http://poczta".into()), Err(Wrong::Host));
    assert_eq!(with(|s| s.host.clear()), Err(Wrong::Host));
    assert_eq!(with(|s| s.port = 0), Err(Wrong::Port));
    assert_eq!(with(|s| s.from = "tentaflow".into()), Err(Wrong::From));
    assert_eq!(
        with(|s| s.authority = "nie certyfikat".into()),
        Err(Wrong::Authority)
    );
    assert_eq!(
        with(|s| s.protection = Protection::None),
        Err(Wrong::PasswordInClear)
    );
    assert_eq!(
        with(|s| {
            s.protection = Protection::None;
            s.login.clear();
        }),
        Ok(())
    );
    assert_eq!(with(|s| s.host = "10.0.0.5".into()), Ok(()));
    assert_eq!(
        with(|s| s.flows_to = vec!["szpital.pl anna".into()]),
        Err(Wrong::FlowsTo)
    );
}

#[test]
fn flows_write_only_where_the_administrator_let_them() {
    let to = |domains: &[&str], address: &str| {
        let flows_to = domains.iter().map(|one| one.to_string()).collect();
        let server = Server {
            host: "poczta.szpital.pl".into(),
            port: 587,
            protection: Protection::StartTls,
            login: String::new(),
            from: "tentaflow@szpital.pl".into(),
            authority: String::new(),
            flows_to,
        };
        server.may_flows_write_to(address)
    };
    assert!(to(&["szpital.pl"], "anna@Szpital.PL"));
    assert!(!to(&["szpital.pl"], "anna@obcy-szpital.pl"));
    assert!(!to(&["szpital.pl"], "anna@szpital.pl.example.com"));
    assert!(!to(&[], "anna@szpital.pl"));
    assert!(to(&["*"], "ktos@example.com"));
}

#[test]
fn a_kept_password_goes_only_to_the_server_it_was_typed_for() {
    let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
    let who = repository::create_user_account(&db, "szefowa", "h", "Szefowa", "").unwrap();
    let cipher = SettingsCipher::new(&[7; 32]);
    let put = |server: Option<Server>, typed: Option<&str>| {
        put(&db, &cipher, server, typed, &who, "node").map_err(|e| e.to_string())
    };
    let server = Server {
        host: "poczta.szpital.pl".into(),
        port: 587,
        protection: Protection::StartTls,
        login: "tentaflow".into(),
        from: "tentaflow@szpital.pl".into(),
        authority: String::new(),
        flows_to: Vec::new(),
    };
    let kept = || password(&db, &cipher).unwrap();
    assert_eq!(
        put(Some(server.clone()), None),
        Err("mail_password_missing".into())
    );
    assert_eq!(put(Some(server.clone()), Some("tajne")), Ok(true));
    let stored = repository::get_setting(&db, PASSWORD_KEY).unwrap().unwrap();
    assert!(!stored.contains("tajne"));

    // Another port or sender of the same server: the password stays.
    let mut same = server.clone();
    (same.port, same.protection) = (465, Protection::Tls);
    assert_eq!(put(Some(same.clone()), None), Ok(false));
    assert_eq!(kept().as_deref(), Some("tajne"));

    let mut other = same.clone();
    other.host = "obca.example.com".into();
    assert_eq!(put(Some(other), None), Err("mail_password_missing".into()));
    assert_eq!(super::server(&db).unwrap(), Some(same));

    assert_eq!(put(None, None), Ok(true));
    assert_eq!((super::server(&db).unwrap(), kept()), (None, None));
    let logged: i64 = db
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM audit_log WHERE action LIKE 'mail.server.%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(logged, 3);
}
