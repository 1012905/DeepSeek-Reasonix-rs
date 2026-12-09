// The shell's own route to the kernel, from the process that holds the
// credential. Routing these through the page would put the token within its
// reach for nothing beyond convenience.
use std::sync::Arc;
use std::time::Duration;

pub const TOKEN_COOKIE: &str = "reasonix_token";
const TIMEOUT: Duration = Duration::from_secs(5);
const REFUSED: u16 = 403;

#[derive(Clone)]
pub struct KernelClient {
    origin: String,
    token: String,
    agent: ureq::Agent,
    streamer: ureq::Agent,
    refusal: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub struct Answer {
    pub status: u16,
    pub body: String,
}

impl KernelClient {
    pub fn new(origin: String, token: String) -> Self {
        // ureq 3 turns 4xx/5xx into Err(Error::StatusCode) by default, but that
        // error carries no response body. The old Error::Status arm existed only
        // to recover the body of a refusal, so we keep that behaviour by asking
        // ureq to return non-2xx responses as Ok(Response). Transport and
        // protocol failures still surface as Err.
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .timeout_global(Some(TIMEOUT))
                .max_redirects(0)
                .http_status_as_error(false)
                .build(),
        );
        let streamer = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .timeout_connect(Some(TIMEOUT))
                .max_redirects(0)
                .http_status_as_error(false)
                .build(),
        );
        Self {
            origin,
            token,
            agent,
            streamer,
            refusal: None,
        }
    }

    /// What to do when the gate refuses a request from this origin: the
    /// credential the page carries may have gone, and the shell holds it.
    pub fn on_refusal(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.refusal = Some(Arc::new(hook));
        self
    }

    fn refused(&self) {
        if let Some(hook) = &self.refusal {
            hook();
        }
    }

    /// A path and query under the kernel's origin. A refusal is an answer like
    /// any other; only a kernel that could not be reached is an error.
    pub fn get(&self, path_and_query: &str) -> Result<Answer, String> {
        if !path_and_query.starts_with('/') {
            return Err("the kernel path must be absolute".into());
        }
        let url = format!("{}{}", self.origin, path_and_query);
        let mut response = self
            .agent
            .get(&url)
            .header("Cookie", &format!("{TOKEN_COOKIE}={}", self.token))
            .call()
            .map_err(|err| format!("the kernel did not answer: {err}"))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("reading the kernel's answer: {e}"))?;
        if status == REFUSED {
            self.refused();
        }
        Ok(Answer { status, body })
    }

    /// A JSON body posted to a kernel path; a refusal is an answer, as in get.
    pub fn post(&self, path: &str, body: &str) -> Result<Answer, String> {
        if !path.starts_with('/') {
            return Err("the kernel path must be absolute".into());
        }
        let url = format!("{}{}", self.origin, path);
        let mut response = self
            .agent
            .post(&url)
            .header("Cookie", &format!("{TOKEN_COOKIE}={}", self.token))
            .header("Content-Type", "application/json")
            .send(body)
            .map_err(|err| format!("the kernel did not answer: {err}"))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("reading the kernel's answer: {e}"))?;
        if status == REFUSED {
            self.refused();
        }
        Ok(Answer { status, body })
    }

    /// The body of a long-lived stream, read until the kernel closes it. No
    /// overall deadline: an event stream is idle by design between frames.
    pub fn stream(&self, path: &str) -> Result<Box<dyn std::io::Read + Send>, String> {
        if !path.starts_with('/') {
            return Err("the kernel path must be absolute".into());
        }
        let url = format!("{}{}", self.origin, path);
        let response = self
            .streamer
            .get(&url)
            .header("Cookie", &format!("{TOKEN_COOKIE}={}", self.token))
            .call()
            .map_err(|err| format!("the kernel did not answer: {err}"))?;
        if response.status().as_u16() != 200 {
            return Err(format!(
                "the kernel refused the stream: {}",
                response.status().as_u16()
            ));
        }
        Ok(Box::new(response.into_body().into_reader()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn serve_once(reply: String) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let origin = format!("http://{}", listener.local_addr().expect("addr"));
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let mut request = Vec::new();
            let header_end = loop {
                let n = stream.read(&mut buf).expect("read");
                request.extend_from_slice(&buf[..n]);
                if n == 0 {
                    break request.len();
                }
                if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at + 4;
                }
            };
            let headers = String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
            let want = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            while request.len() < header_end + want {
                let n = stream.read(&mut buf).expect("read body");
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            stream.write_all(reply.as_bytes()).expect("write");
            String::from_utf8_lossy(&request).into_owned()
        });
        (origin, handle)
    }

    #[test]
    fn get_carries_the_credential_cookie() {
        let (origin, handle) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".into(),
        );
        let client = KernelClient::new(origin, "t3".into());
        let answer = client
            .get("/host/workspaces/locate?root=x")
            .expect("answers");
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body, "ok");
        let request = handle.join().expect("server");
        assert!(request.starts_with("GET /host/workspaces/locate?root=x HTTP/1.1\r\n"));
        assert!(
            request
                .to_ascii_lowercase()
                .contains("cookie: reasonix_token=t3\r\n")
        );
    }

    #[test]
    fn a_refusal_is_an_answer() {
        let body = "{\"code\":\"workspace.unknown\",\"error\":\"no\"}";
        let reply = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (origin, handle) = serve_once(reply);
        let answer = KernelClient::new(origin, "t".into())
            .get("/x")
            .expect("answers");
        assert_eq!(answer.status, 404);
        assert_eq!(answer.body, body);
        handle.join().expect("server");
    }

    #[test]
    fn a_refusal_from_the_origin_is_told_to_the_shell() {
        let reply =
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string();
        let (origin, handle) = serve_once(reply);
        let (tx, rx) = std::sync::mpsc::channel();
        let client = KernelClient::new(origin, "t".into()).on_refusal(move || {
            let _ = tx.send(());
        });
        let answer = client.get("/x").expect("answers");
        assert_eq!(answer.status, 403);
        assert!(
            rx.recv_timeout(Duration::from_secs(5)).is_ok(),
            "a refusal is the moment the credential is checked"
        );
        handle.join().expect("server");
    }

    #[test]
    fn get_refuses_a_relative_path() {
        let client = KernelClient::new("http://127.0.0.1:1".into(), "t".into());
        assert!(client.get("host/x").is_err());
    }

    #[test]
    fn post_carries_the_credential_and_the_json_body() {
        let (origin, handle) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".into(),
        );
        let answer = KernelClient::new(origin, "t3".into())
            .post("/browser-host/frames", "[{\"conn\":\"c\"}]")
            .expect("answers");
        assert_eq!(answer.status, 200);
        let request = handle.join().expect("server");
        assert!(request.starts_with("POST /browser-host/frames HTTP/1.1\r\n"));
        assert!(
            request
                .to_ascii_lowercase()
                .contains("cookie: reasonix_token=t3\r\n")
        );
        assert!(request.ends_with("[{\"conn\":\"c\"}]"));
    }

    #[test]
    fn stream_reads_the_body_and_refuses_a_non_200() {
        let (origin, handle) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\ndata!".into(),
        );
        let mut reader = KernelClient::new(origin, "t".into())
            .stream("/browser-host/stream")
            .expect("opens");
        let mut body = String::new();
        reader.read_to_string(&mut body).expect("reads");
        assert_eq!(body, "data!");
        handle.join().expect("server");

        let (origin, handle) = serve_once(
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
        );
        assert!(KernelClient::new(origin, "t".into()).stream("/x").is_err());
        handle.join().expect("server");
    }
}
