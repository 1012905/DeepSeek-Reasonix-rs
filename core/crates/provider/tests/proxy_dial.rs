//! The proxy dialer against local stand-in proxies: the bytes on the wire, the
//! refusal paths, and a direct dial that never touches a proxy.

use reasonix_provider::proxy::{Dialer, Endpoint, Scheme};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn accept_one(listener: TcpListener) -> TcpStream {
    let (stream, _) = listener.accept().await.expect("accept");
    stream
}

async fn read_head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stream.read_exact(&mut byte).await.expect("read head");
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            return String::from_utf8_lossy(&head).into_owned();
        }
    }
}

async fn echo_until_eof(mut stream: TcpStream) {
    let mut buffer = [0u8; 1024];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                if stream.write_all(&buffer[..n]).await.is_err() {
                    return;
                }
            }
        }
    }
}

#[tokio::test]
async fn a_connect_tunnel_carries_the_target_and_the_basic_credentials() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let mut stream = accept_one(listener).await;
        let head = read_head(&mut stream).await;
        stream
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .unwrap();
        echo_until_eof(stream).await;
        head
    });

    let dialer = Dialer::new(
        &["http/1.1"],
        Some(Endpoint {
            scheme: Scheme::Http,
            host: "127.0.0.1".to_owned(),
            port,
            username: "ada".to_owned(),
            password: "s3cret".to_owned(),
        }),
    )
    .unwrap();
    let mut dialed = dialer.connect("api.example", 443, false).await.unwrap();
    assert!(!dialed.negotiated_h2);
    dialed.io.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    dialed.io.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping");
    drop(dialed);

    let head = server.await.unwrap();
    assert!(
        head.starts_with("CONNECT api.example:443 HTTP/1.1\r\n"),
        "{head}"
    );
    assert!(head.contains("Host: api.example:443\r\n"), "{head}");
    // base64("ada:s3cret") == "YWRhOnMzY3JldA=="
    assert!(
        head.contains("Proxy-Authorization: Basic YWRhOnMzY3JldA=="),
        "{head}"
    );
}

#[tokio::test]
async fn a_connect_refusal_is_an_error_and_never_a_direct_dial() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut stream = accept_one(listener).await;
        let _ = read_head(&mut stream).await;
        stream
            .write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n")
            .await
            .unwrap();
    });

    let dialer = Dialer::new(
        &["http/1.1"],
        Some(Endpoint {
            scheme: Scheme::Http,
            host: "127.0.0.1".to_owned(),
            port,
            username: String::new(),
            password: String::new(),
        }),
    )
    .unwrap();
    let error = dialer
        .connect("api.example", 443, false)
        .await
        .err()
        .expect("a refusal");
    assert!(error.to_string().contains("403"), "{error}");
}

#[tokio::test]
async fn a_socks5_tunnel_negotiates_auth_and_the_target() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let mut stream = accept_one(listener).await;
        let mut greeting = [0u8; 4];
        stream.read_exact(&mut greeting).await.unwrap();
        assert_eq!(greeting, [0x05, 0x02, 0x00, 0x02]);
        stream.write_all(&[0x05, 0x02]).await.unwrap();

        let mut auth_head = [0u8; 2];
        stream.read_exact(&mut auth_head).await.unwrap();
        let mut user = vec![0u8; auth_head[1] as usize];
        stream.read_exact(&mut user).await.unwrap();
        let mut plen = [0u8; 1];
        stream.read_exact(&mut plen).await.unwrap();
        let mut pass = vec![0u8; plen[0] as usize];
        stream.read_exact(&mut pass).await.unwrap();
        stream.write_all(&[0x01, 0x00]).await.unwrap();

        let mut request = [0u8; 4];
        stream.read_exact(&mut request).await.unwrap();
        assert_eq!(request, [0x05, 0x01, 0x00, 0x03]);
        let mut length = [0u8; 1];
        stream.read_exact(&mut length).await.unwrap();
        let mut host = vec![0u8; length[0] as usize];
        stream.read_exact(&mut host).await.unwrap();
        let mut port_bytes = [0u8; 2];
        stream.read_exact(&mut port_bytes).await.unwrap();
        stream
            .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
            .await
            .unwrap();
        let facts = (
            String::from_utf8(user).unwrap(),
            String::from_utf8(pass).unwrap(),
            String::from_utf8(host).unwrap(),
            u16::from_be_bytes(port_bytes),
        );
        echo_until_eof(stream).await;
        facts
    });

    let dialer = Dialer::new(
        &["http/1.1"],
        Some(Endpoint {
            scheme: Scheme::Socks5h,
            host: "127.0.0.1".to_owned(),
            port,
            username: "ada".to_owned(),
            password: "s3cret".to_owned(),
        }),
    )
    .unwrap();
    let mut dialed = dialer.connect("api.example", 443, false).await.unwrap();
    dialed.io.write_all(b"pong").await.unwrap();
    let mut echoed = [0u8; 4];
    dialed.io.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"pong");
    drop(dialed);

    let (user, pass, host, target_port) = server.await.unwrap();
    assert_eq!(user, "ada");
    assert_eq!(pass, "s3cret");
    assert_eq!(host, "api.example");
    assert_eq!(target_port, 443);
}

#[tokio::test]
async fn a_socks5_refusal_carries_the_reply_code() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut stream = accept_one(listener).await;
        let mut greeting = [0u8; 3];
        stream.read_exact(&mut greeting).await.unwrap();
        stream.write_all(&[0x05, 0x00]).await.unwrap();
        let mut request = [0u8; 4];
        stream.read_exact(&mut request).await.unwrap();
        let mut length = [0u8; 1];
        stream.read_exact(&mut length).await.unwrap();
        let mut skip = vec![0u8; length[0] as usize + 2];
        stream.read_exact(&mut skip).await.unwrap();
        stream
            .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
    });

    let dialer = Dialer::new(
        &["http/1.1"],
        Some(Endpoint {
            scheme: Scheme::Socks5,
            host: "127.0.0.1".to_owned(),
            port,
            username: String::new(),
            password: String::new(),
        }),
    )
    .unwrap();
    let error = dialer
        .connect("api.example", 443, false)
        .await
        .err()
        .expect("a refusal");
    assert!(error.to_string().contains("connection refused"), "{error}");
}

#[tokio::test]
async fn a_direct_dial_skips_the_proxy() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let stream = accept_one(listener).await;
        echo_until_eof(stream).await;
    });

    let dialer = Dialer::new(&["http/1.1"], None).unwrap();
    assert!(dialer.proxy().is_none());
    let mut dialed = dialer.connect("127.0.0.1", port, false).await.unwrap();
    dialed.io.write_all(b"direct").await.unwrap();
    let mut echoed = [0u8; 6];
    dialed.io.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"direct");
}
