// Which launches are the same Studio is the kernel's question: one data home
// is one Studio, canonicalized where it lives. The kernel answers it, because
// the home is resolved from an environment and a platform default this process
// does not own.
//
// The answer scopes two things: the profile the launch owns, and the lock that
// says another launch already owns it. Two homes are two Studios and must
// share neither. An unknown identity leaves both alone — a launch that is
// going to fail must not be reported as "already running".
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const LOCK_NAME: &str = "instance.lock";
/// A kernel that cannot answer in this time is a kernel that cannot answer.
pub const IDENTITY_TIMEOUT: Duration = Duration::from_secs(10);
const SHOW: &str = "show";
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

static HELD: Mutex<Option<Instance>> = Mutex::new(None);

/// The identity the kernel answers for this home, or an empty one when the
/// kernel cannot be run at all.
pub fn identity(host: &Path) -> String {
    let mut child = match Command::new(host)
        .arg("-instance-id")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return String::new(),
    };
    let deadline = Instant::now() + IDENTITY_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return String::new();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return String::new(),
        }
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut out);
    }
    out.trim().to_string()
}

/// The profile a launch of this identity owns. An unknown identity leaves the
/// base alone rather than inventing one.
pub fn profile_for(base: &Path, identity: &str) -> PathBuf {
    if identity.is_empty() {
        base.to_path_buf()
    } else {
        base.join(identity)
    }
}

/// Another live launch holds this profile.
#[derive(Debug)]
pub struct Held {
    pub port: u16,
}

/// The lock this launch holds, and the socket another launch asks it to show
/// its window on.
#[derive(Debug)]
pub struct Instance {
    path: PathBuf,
    listener: TcpListener,
}

impl Instance {
    /// Releases the profile for the next launch.
    pub fn release(&self) {
        let _ = std::fs::remove_file(&self.path);
    }

    /// Answers another launch that found this one holding the profile.
    pub fn serve(&self, on_show: impl Fn() + Send + 'static) {
        let Ok(listener) = self.listener.try_clone() else {
            return;
        };
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 16];
                let Ok(n) = stream.read(&mut buf) else {
                    continue;
                };
                if &buf[..n] == SHOW.as_bytes() {
                    on_show();
                }
            }
        });
    }
}

/// Claims the profile for this launch.
///
/// A lock file whose port no longer answers belongs to a launch that died
/// without releasing it: nothing is listening, so the file is stale and the
/// next launch takes it over.
pub fn acquire(dir: &Path) -> Result<Instance, Held> {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(LOCK_NAME);
    for _ in 0..2 {
        // The listener is bound before the file is written, so a launch that
        // reads the port finds the holder answering on it.
        let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
            return Err(Held { port: 0 });
        };
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let _ = write!(file, "{{\"pid\":{},\"port\":{}}}", std::process::id(), port);
                let _ = file.flush();
                return Ok(Instance { path, listener });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Some(port) = live_port(&path) {
                    return Err(Held { port });
                }
                let _ = std::fs::remove_file(&path);
            }
            Err(_) => return Err(Held { port: 0 }),
        }
    }
    Err(Held { port: 0 })
}

/// Asks the launch holding the profile to show its window.
pub fn ask_to_show(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let Ok(mut stream) = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}")
            .parse()
            .expect("a loopback address parses"),
        CONNECT_TIMEOUT,
    ) else {
        return false;
    };
    stream.write_all(SHOW.as_bytes()).is_ok()
}

/// The port of the launch that holds the profile, when that launch is alive.
fn live_port(path: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(path).ok()?;
    let port = serde_json::from_str::<serde_json::Value>(&text)
        .ok()?
        .get("port")?
        .as_u64()?;
    if port == 0 {
        return None;
    }
    let port = u16::try_from(port).ok()?;
    TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}")
            .parse()
            .expect("a loopback address parses"),
        CONNECT_TIMEOUT,
    )
    .ok()
    .map(|_| port)
}

/// Keeps the lock for as long as the process lives.
pub fn install(instance: Instance) {
    if let Ok(mut held) = HELD.lock() {
        *held = Some(instance);
    }
}

/// Answers another launch that found this one holding the profile.
pub fn serve(on_show: impl Fn() + Send + 'static) {
    if let Ok(held) = HELD.lock()
        && let Some(instance) = held.as_ref()
    {
        instance.serve(on_show);
    }
}

/// Releases the lock, if this launch holds one.
pub fn release() {
    if let Ok(mut held) = HELD.lock()
        && let Some(instance) = held.take()
    {
        instance.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_identity_leaves_the_base_profile_alone() {
        let base = Path::new("/tmp/profile");
        assert_eq!(profile_for(base, ""), base);
        assert_eq!(
            profile_for(base, "io.reasonix.studio.abc"),
            base.join("io.reasonix.studio.abc")
        );
    }

    #[test]
    fn a_kernel_that_cannot_be_run_answers_with_no_identity() {
        let missing = Path::new("/nonexistent/reasonix-studio-host");
        assert_eq!(identity(missing), "");
    }

    #[test]
    fn the_lock_is_claimed_once_and_released_with_the_holder() {
        let dir = crate::scratch("instance-lock");
        let first = acquire(&dir).expect("claims");
        let held = acquire(&dir).expect_err("the second launch finds the lock");
        assert!(held.port > 0, "the holder answers on a port");
        first.release();
        assert!(!dir.join(LOCK_NAME).exists());
        let second = acquire(&dir).expect("claims after the release");
        second.release();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lock_left_by_a_dead_launch_is_taken_over() {
        let dir = crate::scratch("instance-stale");
        std::fs::create_dir_all(&dir).expect("dir");
        // A file with a port nothing answers on: the launch that wrote it is gone.
        std::fs::write(dir.join(LOCK_NAME), "{\"pid\":1,\"port\":9}").expect("write");
        let claimed = acquire(&dir).expect("takes over");
        claimed.release();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_holder_is_asked_to_show_its_window() {
        let dir = crate::scratch("instance-show");
        let first = acquire(&dir).expect("claims");
        let port = first.listener.local_addr().expect("addr").port();
        let (tx, rx) = std::sync::mpsc::channel();
        first.serve(move || {
            let _ = tx.send(());
        });
        assert!(ask_to_show(port));
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        first.release();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
