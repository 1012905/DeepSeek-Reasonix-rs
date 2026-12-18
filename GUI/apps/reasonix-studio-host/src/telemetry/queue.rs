//! The durable pending queue. A ping that cannot leave the machine is kept
//! across restarts and retried; the file is bounded so an offline install
//! cannot grow it forever.

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::telemetry::event::TelemetryEvent;

/// The queue is a retry buffer, not an archive: 64 unsent events cover a long
/// outage (one ping a day) without letting a broken endpoint pin disk forever.
pub const MAX_PENDING: usize = 64;

pub const INSTALL_ID_FILE: &str = "install-id";
pub const PENDING_FILE: &str = "pending.json";

#[derive(Debug)]
pub struct PendingQueue {
    path: PathBuf,
    events: VecDeque<TelemetryEvent>,
}

impl PendingQueue {
    /// A missing file is an empty queue; a file that does not parse is treated
    /// the same way. A corrupt retry buffer must not stop a launch.
    pub fn load(path: PathBuf) -> PendingQueue {
        let mut events: VecDeque<TelemetryEvent> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        while events.len() > MAX_PENDING {
            events.pop_front();
        }
        PendingQueue { path, events }
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&TelemetryEvent> {
        self.events.get(index)
    }

    /// Appends one event and persists it. The oldest event is dropped when the
    /// bound is already reached: the newest consent state is the one worth
    /// reporting.
    pub fn push(&mut self, event: TelemetryEvent) -> std::io::Result<()> {
        while self.events.len() >= MAX_PENDING {
            self.events.pop_front();
        }
        self.events.push_back(event);
        self.save()
    }

    pub fn remove(&mut self, index: usize) -> std::io::Result<()> {
        self.events.remove(index);
        self.save()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(&self.events).map_err(std::io::Error::other)?;
        write_atomic(&self.path, &bytes)
    }

    #[cfg(test)]
    pub fn events(&self) -> &VecDeque<TelemetryEvent> {
        &self.events
    }
}

/// Persists the installation id at most once. A file that is not 32 lowercase
/// hex is replaced rather than trusted; the id is the only join key the worker
/// has, so a malformed one would silently break deduplication.
pub fn load_or_create_install_id(dir: &Path) -> std::io::Result<String> {
    let path = dir.join(INSTALL_ID_FILE);
    if let Ok(text) = std::fs::read_to_string(&path) {
        let id = text.trim().to_ascii_lowercase();
        if is_install_id(&id) {
            return Ok(id);
        }
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
    let id: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    write_atomic(&path, id.as_bytes())?;
    Ok(id)
}

pub fn is_install_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    {
        let mut file = File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    match std::fs::rename(&temporary, path) {
        Ok(()) => Ok(()),
        // Windows refuses a rename over an existing file. The fallback is a
        // replace, and a crash between the two steps leaves a corrupt queue
        // that `load` already tolerates.
        Err(_) => {
            let _ = std::fs::remove_file(path);
            std::fs::rename(&temporary, path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::event::{Metrics, Ping};

    fn temp_dir(name: &str) -> PathBuf {
        let base =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/host-telemetry");
        let dir = base.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ping() -> TelemetryEvent {
        TelemetryEvent::Ping(Ping::now("0123456789abcdef0123456789abcdef", "1.0.0"))
    }

    #[test]
    fn a_queued_event_survives_a_new_queue_over_the_same_file() {
        let dir = temp_dir("queue-roundtrip");
        let path = dir.join(PENDING_FILE);
        let mut queue = PendingQueue::load(path.clone());
        assert!(queue.is_empty());
        queue.push(ping()).unwrap();
        queue
            .push(TelemetryEvent::Metrics(Metrics::market_install(
                "1.0.0", "plugin",
            )))
            .unwrap();

        let reloaded = PendingQueue::load(path);
        assert_eq!(reloaded.len(), 2);
        assert_eq!(reloaded.events(), queue.events());
    }

    #[test]
    fn the_queue_drops_the_oldest_event_at_the_bound() {
        let dir = temp_dir("queue-bound");
        let path = dir.join(PENDING_FILE);
        let mut queue = PendingQueue::load(path);
        for _ in 0..(MAX_PENDING + 5) {
            queue.push(ping()).unwrap();
        }
        assert_eq!(queue.len(), MAX_PENDING);
        let stored: Vec<TelemetryEvent> =
            serde_json::from_slice(&std::fs::read(dir.join(PENDING_FILE)).unwrap()).unwrap();
        assert_eq!(stored.len(), MAX_PENDING);
    }

    #[test]
    fn a_corrupt_queue_reads_as_empty_instead_of_failing_the_launch() {
        let dir = temp_dir("queue-corrupt");
        let path = dir.join(PENDING_FILE);
        std::fs::write(&path, "{not json").unwrap();
        assert!(PendingQueue::load(path).is_empty());
    }

    #[test]
    fn the_installation_id_is_stable_across_reads_and_is_the_shape_the_worker_accepts() {
        let dir = temp_dir("install-id");
        let first = load_or_create_install_id(&dir).unwrap();
        assert!(is_install_id(&first));
        assert_eq!(first.len(), 32);
        let second = load_or_create_install_id(&dir).unwrap();
        assert_eq!(second, first, "the id must not be re-minted per launch");
    }

    #[test]
    fn a_malformed_installation_id_is_replaced() {
        let dir = temp_dir("install-id-bad");
        std::fs::write(dir.join(INSTALL_ID_FILE), "not-an-id").unwrap();
        let id = load_or_create_install_id(&dir).unwrap();
        assert!(is_install_id(&id));
        assert_eq!(
            std::fs::read_to_string(dir.join(INSTALL_ID_FILE)).unwrap(),
            id
        );
    }

    #[test]
    fn only_lowercase_hex_of_the_right_length_is_an_installation_id() {
        for value in ["", "xyz", &"A".repeat(32), &"a".repeat(31), &"g".repeat(32)] {
            assert!(!is_install_id(value), "{value}");
        }
        assert!(is_install_id(&"a".repeat(32)));
    }
}
