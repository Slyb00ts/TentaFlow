use futures::future::BoxFuture;
use std::ops::DerefMut;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

#[cfg(feature = "transport-tls")]
use tokio_rustls::{TlsConnector, client::TlsStream};

mod sasl;
pub use sasl::{Credentials, OauthBearerCredentials, OauthCallback, SaslConfig};

#[cfg(feature = "transport-tls")]
pub type TlsConfig = Option<Arc<rustls::ClientConfig>>;

// TentaFlow patch P1: the embedding application opens the TCP connection itself (address guard, DNS policy).
// The function gets the broker as `host:port` (`[v6]:port` for IPv6 literals) and returns a connected stream.
pub type Connector =
    Arc<dyn Fn(&str) -> BoxFuture<'static, std::io::Result<TcpStream>> + Send + Sync>;

// TentaFlow patch P1: TCP keep-alive probes after 30 s of silence, every 10 s.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(30);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);

/// TentaFlow additions to the transport setup (patches P1 and P2).
#[derive(Clone, Default)]
pub struct ConnectOptions {
    /// Replaces `TcpStream::connect` (patch P1).
    pub connector: Option<Connector>,

    /// Limit for the whole connection to one broker: TCP (also the connector), TLS, ApiVersions and SASL (patch P1).
    ///
    /// Enforced by `BrokerConnector`, not by `Transport::connect`.
    pub connect_timeout: Option<Duration>,

    /// TLS server name (SNI and certificate name), the broker host when not set (patch P2).
    pub tls_server_name: Option<String>,
}

#[cfg(not(feature = "transport-tls"))]
#[allow(missing_copy_implementations)]
#[derive(Debug, Clone, Default)]
pub struct TlsConfig();

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("IO Error: {0}")]
    IO(#[from] std::io::Error),

    #[error("Invalid host-port string: {0}")]
    InvalidHostPort(String),

    #[error("Invalid port: {0}")]
    InvalidPort(#[from] std::num::ParseIntError),

    #[cfg(feature = "transport-tls")]
    #[error("Invalid Hostname: {0}")]
    BadHostname(#[from] rustls::pki_types::InvalidDnsNameError),

    #[cfg(feature = "transport-socks5")]
    #[error("Cannot establish SOCKS5 connection: {0}")]
    Socks5(#[from] async_socks5::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(feature = "transport-tls")]
#[derive(Debug)]
pub enum Transport {
    Plain {
        inner: TcpStream,
    },

    Tls {
        inner: Pin<Box<TlsStream<TcpStream>>>,
    },
}

#[cfg(not(feature = "transport-tls"))]
#[derive(Debug)]
pub enum Transport {
    Plain { inner: TcpStream },
}

impl AsyncRead for Transport {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.deref_mut() {
            Self::Plain { inner } => Pin::new(inner).poll_read(cx, buf),

            #[cfg(feature = "transport-tls")]
            Self::Tls { inner } => inner.as_mut().poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Transport {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.deref_mut() {
            Self::Plain { inner } => Pin::new(inner).poll_write(cx, buf),

            #[cfg(feature = "transport-tls")]
            Self::Tls { inner } => inner.as_mut().poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.deref_mut() {
            Self::Plain { inner } => Pin::new(inner).poll_flush(cx),

            #[cfg(feature = "transport-tls")]
            Self::Tls { inner } => inner.as_mut().poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.deref_mut() {
            Self::Plain { inner } => Pin::new(inner).poll_shutdown(cx),

            #[cfg(feature = "transport-tls")]
            Self::Tls { inner } => inner.as_mut().poll_shutdown(cx),
        }
    }
}

impl Transport {
    pub async fn connect(
        broker: &str,
        tls_config: TlsConfig,
        socks5_proxy: Option<String>,
        options: &ConnectOptions,
    ) -> Result<Self> {
        let tcp_stream = match &options.connector {
            Some(connector) => connector(broker).await?,
            None => Self::connect_tcp(broker, socks5_proxy).await?,
        };
        // TentaFlow patch P1: Kafka is request/response, Nagle's algorithm only adds delayed-ACK latency.
        tcp_stream.set_nodelay(true)?;
        // TentaFlow patch P1: without keep-alive a peer that vanishes (power loss, a firewall dropping the state) is
        // never noticed on an idle connection, and a fetch that waits for data hangs for good.
        socket2::SockRef::from(&tcp_stream).set_tcp_keepalive(
            &socket2::TcpKeepalive::new()
                .with_time(KEEPALIVE_IDLE)
                .with_interval(KEEPALIVE_INTERVAL),
        )?;
        Self::wrap_tls(tcp_stream, broker, tls_config, options).await
    }

    #[cfg(feature = "transport-socks5")]
    async fn connect_tcp(broker: &str, socks5_proxy: Option<String>) -> Result<TcpStream> {
        use async_socks5::connect;

        match socks5_proxy {
            Some(proxy) => {
                let mut stream = TcpStream::connect(proxy).await?;

                let mut broker_iter = broker.split(':');
                let broker_host = broker_iter
                    .next()
                    .ok_or_else(|| Error::InvalidHostPort(broker.to_owned()))?;
                let broker_port: u16 = broker_iter
                    .next()
                    .ok_or_else(|| Error::InvalidHostPort(broker.to_owned()))?
                    .parse()?;

                connect(&mut stream, (broker_host, broker_port), None).await?;

                Ok(stream)
            }
            None => Ok(TcpStream::connect(broker).await?),
        }
    }

    #[cfg(not(feature = "transport-socks5"))]
    async fn connect_tcp(broker: &str, _socks5_proxy: Option<String>) -> Result<TcpStream> {
        Ok(TcpStream::connect(broker).await?)
    }

    #[cfg(feature = "transport-tls")]
    async fn wrap_tls(
        tcp_stream: TcpStream,
        broker: &str,
        tls_config: TlsConfig,
        options: &ConnectOptions,
    ) -> Result<Self> {
        match tls_config {
            Some(config) => {
                let server_name = tls_server_name(broker, options.tls_server_name.as_deref())?;

                let connector = TlsConnector::from(config);
                let tls_stream = connector.connect(server_name, tcp_stream).await?;
                Ok(Self::Tls {
                    inner: Box::pin(tls_stream),
                })
            }
            None => Ok(Self::Plain { inner: tcp_stream }),
        }
    }

    #[cfg(not(feature = "transport-tls"))]
    async fn wrap_tls(
        tcp_stream: TcpStream,
        _broker: &str,
        _tls_config: TlsConfig,
        _options: &ConnectOptions,
    ) -> Result<Self> {
        Ok(Self::Plain { inner: tcp_stream })
    }
}

// TentaFlow patch P2: the host part of `host:port`, `[v6]:port` and `[v6]`. The upstream `broker.split(':')` cut IPv6
// literals at the first colon. A string with several colons and no brackets is a bare IPv6 literal without a port.
#[cfg(feature = "transport-tls")]
fn broker_host(broker: &str) -> Result<&str> {
    if let Some(rest) = broker.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| Error::InvalidHostPort(broker.to_owned()))?;
        if !tail.is_empty() && !tail.starts_with(':') {
            return Err(Error::InvalidHostPort(broker.to_owned()));
        }
        return Ok(host);
    }
    match broker.split_once(':') {
        Some((host, port)) if !port.contains(':') => Ok(host),
        _ => Ok(broker),
    }
}

// TentaFlow patch P2: the configured name wins over the broker host. An IP literal yields no SNI (rustls rule).
#[cfg(feature = "transport-tls")]
fn tls_server_name(
    broker: &str,
    configured: Option<&str>,
) -> Result<rustls::pki_types::ServerName<'static>> {
    let host = match configured {
        Some(name) => name,
        None => broker_host(broker)?,
    };
    Ok(rustls::pki_types::ServerName::try_from(host.to_owned())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::net::TcpListener;

    // TentaFlow patch P1 tests.

    fn connector_to(addr: std::net::SocketAddr, seen: Arc<Mutex<Vec<String>>>) -> Connector {
        Arc::new(move |broker: &str| {
            seen.lock().unwrap().push(broker.to_owned());
            Box::pin(async move { TcpStream::connect(addr).await })
        })
    }

    #[tokio::test]
    async fn connector_receives_the_broker_name_and_replaces_the_tcp_connect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let seen = Arc::new(Mutex::new(vec![]));
        let options = ConnectOptions {
            connector: Some(connector_to(
                listener.local_addr().unwrap(),
                Arc::clone(&seen),
            )),
            ..Default::default()
        };

        // The name does not resolve: only the connector can have produced the connection.
        let transport =
            Transport::connect("kafka.invalid:9092", Default::default(), None, &options)
                .await
                .unwrap();

        assert!(matches!(transport, Transport::Plain { .. }));
        assert_eq!(*seen.lock().unwrap(), vec!["kafka.invalid:9092".to_owned()]);
    }

    #[tokio::test]
    async fn connector_errors_are_returned_as_io_errors() {
        let options = ConnectOptions {
            connector: Some(Arc::new(|_: &str| {
                Box::pin(async {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "address refused",
                    ))
                })
            })),
            ..Default::default()
        };

        let err = Transport::connect("10.0.0.1:9092", Default::default(), None, &options)
            .await
            .unwrap_err();

        assert!(
            matches!(&err, Error::IO(e) if e.kind() == std::io::ErrorKind::PermissionDenied),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn connect_sets_tcp_nodelay() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let options = ConnectOptions {
            connector: Some(connector_to(
                listener.local_addr().unwrap(),
                Default::default(),
            )),
            ..Default::default()
        };

        let Transport::Plain { inner } =
            Transport::connect("any:1", Default::default(), None, &options)
                .await
                .unwrap()
        else {
            panic!("expected a plain transport");
        };

        assert!(inner.nodelay().unwrap());
    }

    #[tokio::test]
    async fn connect_enables_tcp_keepalive() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let options = ConnectOptions {
            connector: Some(connector_to(
                listener.local_addr().unwrap(),
                Default::default(),
            )),
            ..Default::default()
        };

        let Transport::Plain { inner } =
            Transport::connect("any:1", Default::default(), None, &options)
                .await
                .unwrap()
        else {
            panic!("expected a plain transport");
        };

        assert!(socket2::SockRef::from(&inner).keepalive().unwrap());
    }

    // TentaFlow patch P2 tests.

    #[cfg(feature = "transport-tls")]
    mod sni {
        use super::*;

        /// Server certificate resolver that only records the server name of the client hello and gives up.
        #[derive(Debug)]
        struct Recorder(Arc<Mutex<Vec<Option<String>>>>);

        impl rustls::server::ResolvesServerCert for Recorder {
            fn resolve(
                &self,
                hello: rustls::server::ClientHello<'_>,
            ) -> Option<Arc<rustls::sign::CertifiedKey>> {
                self.0
                    .lock()
                    .unwrap()
                    .push(hello.server_name().map(str::to_owned));
                None
            }
        }

        fn provider() -> Arc<rustls::crypto::CryptoProvider> {
            Arc::new(rustls::crypto::ring::default_provider())
        }

        /// The server name that a real TLS handshake of `Transport::connect` puts in the client hello.
        async fn sni_sent(broker: &str, configured: Option<&str>) -> Option<String> {
            let seen = Arc::new(Mutex::new(vec![]));
            let server_config = rustls::ServerConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_cert_resolver(Arc::new(Recorder(Arc::clone(&seen))));
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                // fails because there is no certificate, after the client hello was read
                let _ = acceptor.accept(stream).await;
            });

            let client_config = rustls::ClientConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth();
            let options = ConnectOptions {
                connector: Some(connector_to(addr, Default::default())),
                tls_server_name: configured.map(str::to_owned),
                ..Default::default()
            };
            let result =
                Transport::connect(broker, Some(Arc::new(client_config)), None, &options).await;
            assert!(
                result.is_err(),
                "the handshake cannot succeed without a certificate"
            );
            tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap();

            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1, "one client hello");
            seen[0].clone()
        }

        #[tokio::test]
        async fn sni_is_the_host_of_the_broker() {
            assert_eq!(
                sni_sent("kafka-1.test:9093", None).await.as_deref(),
                Some("kafka-1.test")
            );
        }

        #[tokio::test]
        async fn sni_is_the_configured_name_for_every_kind_of_broker() {
            for broker in ["kafka-1.test:9093", "10.1.2.3:9093", "[2001:db8::1]:9093"] {
                assert_eq!(
                    sni_sent(broker, Some("override.test")).await.as_deref(),
                    Some("override.test"),
                    "{broker}"
                );
            }
        }

        #[tokio::test]
        async fn no_sni_is_sent_for_ip_literals() {
            assert_eq!(sni_sent("10.1.2.3:9093", None).await, None);
            assert_eq!(sni_sent("[2001:db8::1]:9093", None).await, None);
        }
    }

    #[cfg(feature = "transport-tls")]
    mod tls_name {
        use super::*;
        use rustls::pki_types::ServerName;

        fn name(broker: &str, configured: Option<&str>) -> ServerName<'static> {
            tls_server_name(broker, configured).unwrap()
        }

        #[test]
        fn host_comes_from_the_broker_when_nothing_is_configured() {
            assert_eq!(
                name("kafka.example.com:9093", None),
                ServerName::try_from("kafka.example.com").unwrap()
            );
            assert_eq!(
                name("kafka.example.com", None),
                ServerName::try_from("kafka.example.com").unwrap()
            );
        }

        #[test]
        fn bracketed_ipv6_is_an_ip_name_without_sni() {
            let got = name("[2001:db8::1]:9093", None);
            assert!(matches!(got, ServerName::IpAddress(_)), "{got:?}");
            assert_eq!(got, ServerName::try_from("2001:db8::1").unwrap());
            assert_eq!(name("[::1]", None), ServerName::try_from("::1").unwrap());
        }

        #[test]
        fn bare_ipv6_without_brackets_is_taken_whole() {
            assert_eq!(name("::1", None), ServerName::try_from("::1").unwrap());
        }

        #[test]
        fn ipv4_literal_is_an_ip_name() {
            assert!(matches!(
                name("10.1.2.3:9092", None),
                ServerName::IpAddress(_)
            ));
        }

        #[test]
        fn configured_name_wins_over_the_broker_host() {
            assert_eq!(
                name("[2001:db8::1]:9093", Some("broker.internal")),
                ServerName::try_from("broker.internal").unwrap()
            );
            assert_eq!(
                name("10.1.2.3:9092", Some("broker.internal")),
                ServerName::try_from("broker.internal").unwrap()
            );
        }

        #[test]
        fn malformed_brokers_are_rejected() {
            assert!(matches!(
                tls_server_name("[::1:9093", None),
                Err(Error::InvalidHostPort(_))
            ));
            assert!(matches!(
                tls_server_name("[::1]x9093", None),
                Err(Error::InvalidHostPort(_))
            ));
        }
    }
}
