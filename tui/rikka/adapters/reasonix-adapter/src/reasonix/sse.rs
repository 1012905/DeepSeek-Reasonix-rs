use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::io::StreamReader;
use tokio_util::sync::CancellationToken;

use super::client::Client;

const SILENCE_TIMEOUT: Duration = Duration::from_secs(45);
const RECONNECT_MIN: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct SseEvent {
    pub kind: String,
    pub seq: Option<u64>,
    pub raw: Value,
}

#[derive(Default)]
struct SseParser {
    data: String,
    id: Option<u64>,
}

impl SseParser {
    fn feed_line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            return self.finish();
        }
        if line.starts_with(':') {
            return None;
        }
        if let Some(data) = line.strip_prefix("data:") {
            if !self.data.is_empty() {
                self.data.push('\n');
            }
            self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
            return None;
        }
        if let Some(id) = line.strip_prefix("id:") {
            self.id = id.trim().parse().ok();
        }
        None
    }

    fn finish(&mut self) -> Option<SseEvent> {
        if self.data.is_empty() {
            self.id = None;
            return None;
        }
        let raw = serde_json::from_str::<Value>(&self.data).ok();
        let id = self.id.take();
        self.data.clear();
        let raw = raw?;
        let kind = raw.get("kind")?.as_str()?.to_owned();
        let seq = id.or_else(|| raw.get("seq").and_then(Value::as_u64));
        Some(SseEvent { kind, seq, raw })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamEnd {
    Eof,
    Gap,
}

pub async fn subscribe<F>(
    client: Client,
    runtime_id: String,
    shutdown: CancellationToken,
    initial_last_event_id: Option<u64>,
    gap_tx: UnboundedSender<String>,
    mut on_event: F,
) where
    F: FnMut(SseEvent) + Send + 'static,
{
    let mut last_event_id = initial_last_event_id;
    let mut backoff = RECONNECT_MIN;
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            result = client.events(&runtime_id, last_event_id) => {
                match result {
                    Ok(response) => {
                        backoff = RECONNECT_MIN;
                        match read_stream(
                            response,
                            &runtime_id,
                            &mut last_event_id,
                            &shutdown,
                            &mut on_event,
                        )
                        .await
                        {
                            Ok(StreamEnd::Gap) => {
                                let _ = gap_tx.send(runtime_id.clone());
                                return;
                            }
                            Ok(StreamEnd::Eof) => {}
                            Err(error) => {
                                tracing::warn!(runtime = %runtime_id, %error, "SSE stream ended");
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(runtime = %runtime_id, %error, "SSE connect failed");
                    }
                }
            }
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(RECONNECT_MAX);
    }
}

async fn read_stream<F>(
    response: reqwest::Response,
    runtime_id: &str,
    last_event_id: &mut Option<u64>,
    shutdown: &CancellationToken,
    on_event: &mut F,
) -> Result<StreamEnd, String>
where
    F: FnMut(SseEvent) + Send + 'static,
{
    let stream = response
        .bytes_stream()
        .map(|result| result.map_err(std::io::Error::other));
    let reader = StreamReader::new(stream);
    let mut reader = BufReader::new(reader);
    let mut parser = SseParser::default();
    let mut line = String::new();
    loop {
        line.clear();
        let read = tokio::select! {
            _ = shutdown.cancelled() => return Ok(StreamEnd::Eof),
            result = tokio::time::timeout(SILENCE_TIMEOUT, reader.read_line(&mut line)) => {
                result.map_err(|_| "SSE silence timeout".to_string())?.map_err(|error| error.to_string())?
            }
        };
        if read == 0 {
            return Ok(StreamEnd::Eof);
        }
        if let Some(event) = parser.feed_line(line.trim_end_matches(&['\r', '\n'][..])) {
            if event.kind == "stream_gap" {
                return Ok(StreamEnd::Gap);
            }
            if let Some(seq) = event.seq {
                if last_event_id.is_some_and(|last| seq > last + 1 || seq < last) {
                    return Ok(StreamEnd::Gap);
                }
                *last_event_id = Some(seq);
            }
            match event.kind.as_str() {
                "stream_watermark" => {
                    tracing::debug!(runtime = %runtime_id, seq = ?event.seq, "SSE watermark")
                }
                "stream_gap" => tracing::warn!(runtime = %runtime_id, seq = ?event.seq, "SSE gap"),
                _ => {
                    tracing::trace!(runtime = %runtime_id, kind = %event.kind, seq = ?event.seq, "SSE event")
                }
            }
            on_event(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Endpoint;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use zeroize::Zeroizing;

    #[test]
    fn parses_data_id_and_comment() {
        let mut parser = SseParser::default();
        assert!(parser.feed_line(": ping").is_none());
        assert!(parser.feed_line("id: 42").is_none());
        assert!(
            parser
                .feed_line("data: {\"kind\":\"stream_watermark\",\"seq\":42}")
                .is_none()
        );
        let event = parser.feed_line("").unwrap();
        assert_eq!(event.kind, "stream_watermark");
        assert_eq!(event.seq, Some(42));
    }

    #[test]
    fn parses_multiline_data_as_one_json_value() {
        let mut parser = SseParser::default();
        parser.feed_line("data: {\"kind\":\"text\",");
        parser.feed_line("data: \"text\":\"hello\"}");
        let event = parser.feed_line("").unwrap();
        assert_eq!(event.kind, "text");
    }

    #[tokio::test]
    async fn reconnects_with_last_event_id() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let client = Client::new(Endpoint {
            origin: origin.clone(),
            token: Zeroizing::new("secret".into()),
            pid: None,
        })
        .unwrap();
        let shutdown = CancellationToken::new();
        let task_shutdown = shutdown.clone();
        let (gap_tx, _gap_rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            subscribe(client, "r1".into(), task_shutdown, None, gap_tx, |_| {}).await;
        });

        let (mut first, _) = listener.accept().await.unwrap();
        assert!(
            read_request(&mut first)
                .await
                .contains("GET /rt/r1/events ")
        );
        first
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nid: 7\ndata: {\"kind\":\"stream_watermark\",\"seq\":7}\n\n",
            )
            .await
            .unwrap();
        first.shutdown().await.unwrap();

        let (mut second, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let request = read_request(&mut second).await;
        assert!(request.contains("GET /rt/r1/events "));
        assert!(
            request
                .to_ascii_lowercase()
                .contains("last-event-id: 7\r\n")
        );

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }

    async fn read_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut request = Vec::new();
        let mut buffer = [0u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream.read(&mut buffer).await.unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
        }
        String::from_utf8_lossy(&request).into_owned()
    }
}
