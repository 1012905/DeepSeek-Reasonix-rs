//! Outbound proxy dialing (Go: `base/netclient` plus the `net/http` transport's
//! proxy path): HTTP `CONNECT` tunnels and SOCKS5 over the same rustls stack a
//! direct connection uses. A scheme this stack cannot speak is refused with an
//! error, never turned into a direct connection.

use std::io;
use std::net::IpAddr;
use std::sync::Arc;

use base64::Engine as _;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

/// One proxy the decision chose; mirrors `reasonix_config`'s parsed endpoint
/// so the provider crate keeps no edge on the config crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub scheme: Scheme,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

/// The four schemes a proxy URL may name (netclient `validateProxyURL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
    Socks5,
    Socks5h,
}

/// Any byte stream hyper can drive; boxed so a tunnel and a TLS layer compose.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + ?Sized> Io for T {}

/// A boxed stream, possibly TLS inside TLS for an https proxy.
pub type BoxedIo = Box<dyn Io>;

/// What one dial produced: the stream and whether TLS picked HTTP/2.
pub struct Dialed {
    pub io: BoxedIo,
    pub negotiated_h2: bool,
}

/// Connects straight out or through one proxy.
#[derive(Clone)]
pub struct Dialer {
    tls: Arc<rustls::ClientConfig>,
    proxy: Option<Endpoint>,
}

impl Dialer {
    /// Builds the TLS client for `alpn` and binds the proxy, when one was
    /// decided. The caller keeps the endpoint so a failure names it.
    pub fn new(alpn: &[&str], proxy: Option<Endpoint>) -> Result<Dialer, String> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|err| format!("rustls protocol versions: {err}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = alpn.iter().map(|name| name.as_bytes().to_vec()).collect();
        Ok(Dialer {
            tls: Arc::new(config),
            proxy,
        })
    }

    /// The proxy this dialer uses, for diagnostics.
    pub fn proxy(&self) -> Option<&Endpoint> {
        self.proxy.as_ref()
    }

    /// Dials `host:port`, tunnelling through the proxy when one is bound, and
    /// wraps the result in TLS when the target scheme asks for it.
    pub async fn connect(&self, host: &str, port: u16, use_tls: bool) -> io::Result<Dialed> {
        let (dial_host, dial_port) = match &self.proxy {
            Some(proxy) => (proxy.host.as_str(), proxy.port),
            None => (host, port),
        };
        let tcp = connect_tcp(dial_host, dial_port).await?;
        let mut stream: BoxedIo = Box::new(tcp);
        if let Some(proxy) = &self.proxy {
            if proxy.scheme == Scheme::Https {
                stream = self.tls_to(&proxy.host, stream).await?.0;
            }
            match proxy.scheme {
                Scheme::Http | Scheme::Https => {
                    http_connect(&mut stream, proxy, host, port).await?;
                }
                Scheme::Socks5 | Scheme::Socks5h => {
                    socks5_connect(&mut stream, proxy, host, port).await?;
                }
            }
        }
        if !use_tls {
            return Ok(Dialed {
                io: stream,
                negotiated_h2: false,
            });
        }
        let (io, alpn) = self.tls_to(host, stream).await?;
        Ok(Dialed {
            io,
            negotiated_h2: alpn.as_deref() == Some(b"h2".as_slice()),
        })
    }

    /// TLS-wraps one stream and reports the negotiated ALPN protocol.
    async fn tls_to(&self, host: &str, stream: BoxedIo) -> io::Result<(BoxedIo, Option<Vec<u8>>)> {
        let server_name =
            rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|err| {
                io::Error::new(io::ErrorKind::InvalidInput, format!("dns name: {err}"))
            })?;
        let connector = tokio_rustls::TlsConnector::from(self.tls.clone());
        let session = connector.connect(server_name, stream).await?;
        let alpn = session.get_ref().1.alpn_protocol().map(<[u8]>::to_vec);
        Ok((Box::new(session) as BoxedIo, alpn))
    }
}

async fn connect_tcp(host: &str, port: u16) -> io::Result<TcpStream> {
    let addr = tokio::net::lookup_host((host, port))
        .await?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no addresses"))?;
    let tcp = TcpStream::connect(addr).await?;
    tcp.set_nodelay(true).ok();
    Ok(tcp)
}

/// Writes `CONNECT host:port` and requires the 200 the reference requires.
async fn http_connect(
    stream: &mut BoxedIo,
    proxy: &Endpoint,
    host: &str,
    port: u16,
) -> io::Result<()> {
    let authority = authority(host, port);
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if !proxy.username.is_empty() {
        let token = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", proxy.username, proxy.password));
        request.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;
    let head = read_head(stream, 8 * 1024).await?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("");
    if status != "200" {
        return Err(io::Error::other(format!(
            "proxy CONNECT {authority} answered {status}"
        )));
    }
    Ok(())
}

fn authority(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Reads through the end of one HTTP head, refusing an oversized one.
async fn read_head(stream: &mut BoxedIo, limit: usize) -> io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while head.len() < limit {
        stream.read_exact(&mut byte).await?;
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            return Ok(String::from_utf8_lossy(&head).into_owned());
        }
    }
    Err(io::Error::other("proxy response head exceeds 8 KiB"))
}

/// RFC 1928: greeting, optional RFC 1929 auth, CONNECT, reply check.
async fn socks5_connect(
    stream: &mut BoxedIo,
    proxy: &Endpoint,
    host: &str,
    port: u16,
) -> io::Result<()> {
    let with_auth = !proxy.username.is_empty();
    let methods: &[u8] = if with_auth { &[0x00, 0x02] } else { &[0x00] };
    let mut greeting = vec![0x05, methods.len() as u8];
    greeting.extend_from_slice(methods);
    stream.write_all(&greeting).await?;
    stream.flush().await?;

    let mut chosen = [0u8; 2];
    stream.read_exact(&mut chosen).await?;
    if chosen[0] != 0x05 {
        return Err(io::Error::other(format!(
            "socks5: proxy answered version {}",
            chosen[0]
        )));
    }
    match chosen[1] {
        0x00 => {}
        0x02 => socks5_auth(stream, proxy).await?,
        0xFF => {
            return Err(io::Error::other(
                "socks5: proxy accepted none of the offered methods",
            ));
        }
        other => {
            return Err(io::Error::other(format!(
                "socks5: proxy chose method {other}"
            )));
        }
    }

    let mut request = vec![0x05, 0x01, 0x00];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            request.push(0x01);
            request.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            request.push(0x04);
            request.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            if host.len() > 255 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "socks5: target host name exceeds 255 bytes",
                ));
            }
            request.push(0x03);
            request.push(host.len() as u8);
            request.extend_from_slice(host.as_bytes());
        }
    }
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await?;
    stream.flush().await?;

    let mut reply = [0u8; 4];
    stream.read_exact(&mut reply).await?;
    if reply[0] != 0x05 {
        return Err(io::Error::other(format!(
            "socks5: proxy answered version {}",
            reply[0]
        )));
    }
    if reply[1] != 0x00 {
        return Err(io::Error::other(format!(
            "socks5: proxy refused the connection: {}",
            socks5_reply_name(reply[1])
        )));
    }
    let skip = match reply[3] {
        0x01 => 4,
        0x04 => 16,
        0x03 => {
            let mut length = [0u8; 1];
            stream.read_exact(&mut length).await?;
            length[0] as usize
        }
        other => {
            return Err(io::Error::other(format!(
                "socks5: proxy answered address type {other}"
            )));
        }
    };
    let mut rest = vec![0u8; skip + 2];
    stream.read_exact(&mut rest).await?;
    Ok(())
}

async fn socks5_auth(stream: &mut BoxedIo, proxy: &Endpoint) -> io::Result<()> {
    let user = proxy.username.as_bytes();
    let pass = proxy.password.as_bytes();
    if user.len() > 255 || pass.len() > 255 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "socks5: username or password exceeds 255 bytes",
        ));
    }
    let mut request = vec![0x01, user.len() as u8];
    request.extend_from_slice(user);
    request.push(pass.len() as u8);
    request.extend_from_slice(pass);
    stream.write_all(&request).await?;
    stream.flush().await?;
    let mut reply = [0u8; 2];
    stream.read_exact(&mut reply).await?;
    if reply[1] != 0x00 {
        return Err(io::Error::other("socks5: proxy rejected the credentials"));
    }
    Ok(())
}

fn socks5_reply_name(code: u8) -> &'static str {
    match code {
        0x01 => "general failure",
        0x02 => "connection not allowed",
        0x03 => "network unreachable",
        0x04 => "host unreachable",
        0x05 => "connection refused",
        0x06 => "TTL expired",
        0x07 => "command not supported",
        0x08 => "address type not supported",
        _ => "unknown error",
    }
}
