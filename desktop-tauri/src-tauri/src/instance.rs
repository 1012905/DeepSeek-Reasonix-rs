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
/// Protocol probe a second launch sends to prove the holder speaks this
/// protocol, not merely that something owns the loopback port (B-03).
const PROBE: &str = "probe";
/// Protocol version echoed back in the probe reply, so an unrelated listener
/// speaking a different dialect cannot be mistaken for this holder.
const PROTOCOL_VERSION: u64 = 1;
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
    port: u16,
}

impl Instance {
    /// Releases the profile for the next launch.
    pub fn release(&self) {
        remove_lock_file(&self.path);
    }

    /// Answers another launch that found this one holding the profile.
    pub fn serve(&self, on_show: impl Fn() + Send + 'static) {
        let Ok(listener) = self.listener.try_clone() else {
            return;
        };
        let port = self.port;
        let pid = std::process::id();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 32];
                let Ok(n) = stream.read(&mut buf) else {
                    continue;
                };
                match &buf[..n] {
                    b"show" => on_show(),
                    b"probe" => {
                        let reply = format!(
                            "{{\"protocol\":{PROTOCOL_VERSION},\"pid\":{pid},\"port\":{port}}}\n"
                        );
                        let _ = stream.write_all(reply.as_bytes());
                    }
                    _ => {}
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
                return Ok(Instance { path, listener, port });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Some(port) = live_port(&path) {
                    return Err(Held { port });
                }
                remove_lock_file(&path);
            }
            Err(_) => return Err(Held { port: 0 }),
        }
    }
    Err(Held { port: 0 })
}

/// Deletes a stale lock file, clearing a read-only attribute first where the
/// platform preserves one: a lock the kernel died holding may sit read-only,
/// and a plain `remove_file` would leave it behind to block the takeover.
fn remove_lock_file(path: &Path) {
    #[cfg(windows)]
    {
        if let Ok(metadata) = std::fs::metadata(path) {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                // Windows-only: clearing the read-only file attribute so the
                // stale lock can be deleted; the Unix world-writable concern
                // does not apply to this cfg(windows) path.
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(path, permissions);
            }
        }
    }
    let _ = std::fs::remove_file(path);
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
///
/// Alive is a protocol verdict, not a TCP one: a second launch sends a `probe`
/// and accepts only a reply that parses as this protocol's JSON and echoes the
/// lock's own pid and port. A port held by an unrelated program that accepts
/// connections but speaks no instance protocol cannot be mistaken for a live
/// holder (B-03).
fn live_port(path: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let lock_pid = value.get("pid")?.as_u64()?;
    let lock_port = value.get("port")?.as_u64()?;
    if lock_port == 0 {
        return None;
    }
    let port = u16::try_from(lock_port).ok()?;
    let mut stream = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}")
            .parse()
            .expect("a loopback address parses"),
        CONNECT_TIMEOUT,
    )
    .ok()?;
    stream.set_read_timeout(Some(CONNECT_TIMEOUT)).ok()?;
    stream.write_all(PROBE.as_bytes()).ok()?;
    let mut buf = [0u8; 256];
    let n = stream.read(&mut buf).ok()?;
    if n == 0 {
        return None;
    }
    let reply: serde_json::Value = serde_json::from_slice(&buf[..n]).ok()?;
    reply
        .get("protocol")?
        .as_u64()?
        .eq(&PROTOCOL_VERSION)
        .then_some(())?;
    reply.get("pid")?.as_u64()?.eq(&lock_pid).then_some(())?;
    reply.get("port")?.as_u64()?.eq(&lock_port).then_some(())?;
    Some(port)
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
        // The holder answers the protocol probe on its show socket; without
        // the serve thread a second launch correctly treats the port as dead.
        first.serve(|| {});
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

    #[test]
    fn a_port_held_by_a_non_speaking_listener_is_not_a_live_holder() {
        let dir = crate::scratch("instance-foreign-port");
        // An unrelated loopback acceptor that speaks no instance protocol: it
        // takes the connection but answers nothing, so the probe must fail and
        // the stale lock is taken over (B-03).
        let foreign = TcpListener::bind("127.0.0.1:0").expect("foreign bind");
        let foreign_port = foreign.local_addr().expect("foreign addr").port();
        std::thread::spawn(move || {
            for stream in foreign.incoming() {
                let Ok(_stream) = stream else { continue };
                // Drop the stream without replying.
            }
        });
        std::fs::write(
            dir.join(LOCK_NAME),
            format!("{{\"pid\":1,\"port\":{foreign_port}}}"),
        )
        .expect("write stale lock");

        let claimed = acquire(&dir).expect("takes over from the non-speaking port");
        claimed.release();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_malformed_lock_file_is_taken_over() {
        let dir = crate::scratch("instance-malformed");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(LOCK_NAME), "{not json").expect("write");
        let claimed = acquire(&dir).expect("takes over");
        claimed.release();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_zero_byte_lock_file_is_taken_over() {
        let dir = crate::scratch("instance-empty-lock");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(LOCK_NAME), b"").expect("write");
        let claimed = acquire(&dir).expect("takes over");
        claimed.release();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_only_stale_lock_file_is_cleared_on_takeover() {
        let dir = crate::scratch("instance-readonly");
        std::fs::create_dir_all(&dir).expect("dir");
        let lock = dir.join(LOCK_NAME);
        std::fs::write(&lock, "{\"pid\":1,\"port\":9}").expect("write");
        let mut permissions = std::fs::metadata(&lock).expect("metadata").permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&lock, permissions).expect("set readonly");

        let claimed = acquire(&dir).expect("takes over the read-only lock");
        claimed.release();
        assert!(!lock.exists(), "the read-only stale lock must be removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_probe_reply_with_a_mismatched_pid_is_not_a_live_holder() {
        let dir = crate::scratch("instance-probe-mismatch");
        let holder = acquire(&dir).expect("claims");
        let port = holder.port;
        // Replace the holder's serve with a speaker that echoes a foreign pid,
        // so the protocol verdict must reject the reply (B-03).
        let listener = holder.listener.try_clone().expect("clone");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 32];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    format!("{{\"protocol\":1,\"pid\":99999,\"port\":{port}}}\n").as_bytes(),
                );
            }
        });
        // Rewrite the lock with a different recorded pid; the reply's pid must
        // not match it.
        std::fs::write(
            dir.join(LOCK_NAME),
            format!("{{\"pid\":{},\"port\":{port}}}", std::process::id()),
        )
        .expect("rewrite lock");
        assert!(live_port(&dir.join(LOCK_NAME)).is_none());
        holder.release();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
