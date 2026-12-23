//! The Reasonix-managed known_hosts file: the addresses a record may carry and
//! durable appends that preserve every line the file already had. The user's
//! OpenSSH files are never written; only this file is.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

use crate::knownhosts::{SshKeyData, normalize_address, split_host_port};

/// The host field known_hosts may carry for an address: OpenSSH never writes
/// an IPv6 zone, and a field with whitespace, a control character or a pattern
/// or list delimiter would be read back as something other than the address.
pub(crate) fn recordable_host(address: &str) -> Option<String> {
    let (host, port) = split_host_port(address);
    let host = match host.find('%') {
        Some(zone) => &host[..zone],
        None => host.as_str(),
    };
    if host.is_empty() || host.chars().any(is_forbidden) {
        return None;
    }
    if port.is_empty() {
        return Some(normalize_address(host));
    }
    let port: u16 = port.parse().ok()?;
    if !(1..=65535).contains(&port) {
        return None;
    }
    Some(normalize_address(&crate::target::join_host_port(
        host, port,
    )))
}

fn is_forbidden(c: char) -> bool {
    c.is_whitespace() || c.is_control() || ",|*?!@\"'#\\[]".contains(c)
}

/// The addresses known_hosts can carry, once each.
pub(crate) fn recordable_hosts(addresses: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for address in addresses {
        if let Some(host) = recordable_host(address)
            && !out.contains(&host)
        {
            out.push(host);
        }
    }
    out
}

/// Creates the managed file's directory and the empty file on first use, the
/// way x/crypto's knownhosts.New requires each input file to exist.
pub(crate) fn ensure_managed_file(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        create_dir_all_with_mode(parent, 0o700)?;
    }
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => Err(std::io::Error::other("managed path is a directory")),
        Ok(_) => Ok(()),
        // A concurrent creator wins the create_new race; the file existing is
        // the outcome this call wanted.
        Err(_) => match create_file_with_mode(path, 0o600) {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            other => other,
        },
    }
}

#[cfg(unix)]
fn create_dir_all_with_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(mode)
        .recursive(true)
        .create(path)
}

#[cfg(not(unix))]
fn create_dir_all_with_mode(path: &Path, _mode: u32) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

#[cfg(unix)]
fn create_file_with_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map(|_| ())
}

#[cfg(not(unix))]
fn create_file_with_mode(path: &Path, _mode: u32) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map(|_| ())
}

/// Appends one record for the key, serialized across connections. The write is
/// a single append that never rewrites what is already there, and the record
/// starts on its own line even when the file lacks a trailing newline. No
/// recordable address means the key is trusted for this session only.
pub(crate) fn append_managed(
    managed: &Path,
    hostname: &str,
    remote_addr: &str,
    key: &SshKeyData,
    lock: &Mutex<()>,
) -> Result<(), String> {
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let addrs = recordable_hosts(&[hostname, remote_addr]);
    if addrs.is_empty() {
        return Ok(());
    }
    let mut line = format!("{} {} {}\n", addrs.join(","), key.algorithm, key.encoded());
    let mut file =
        open_append(managed).map_err(|error| format!("{}: {error}", managed.display()))?;
    let clean =
        ends_in_newline(&mut file).map_err(|error| format!("{}: {error}", managed.display()))?;
    if !clean {
        line.insert(0, '\n');
    }
    file.write_all(line.as_bytes())
        .map_err(|error| format!("{}: {error}", managed.display()))
}

fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.append(true).read(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Reports that the file is empty or ends in a newline, so a record appended
/// to it starts a line of its own.
fn ends_in_newline(file: &mut std::fs::File) -> std::io::Result<bool> {
    let size = file.metadata()?.len();
    if size == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::Start(size - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    Ok(last[0] == b'\n')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrecordable_addresses_are_refused_by_shape() {
        for address in [
            "bad host:22",
            "a,b:22",
            "wild*:22",
            "tab\thost:22",
            "pipe|host:22",
            "@marker:22",
            "quote\"host:22",
            "brack[et:22",
            "bang!host:22",
            "host:0",
            "host:70000",
            ":22",
        ] {
            assert!(recordable_host(address).is_none(), "{address} recorded");
        }
    }

    #[test]
    fn a_zone_is_stripped_and_the_port_is_normalized() {
        assert_eq!(
            recordable_host("[fe80::215:5dff:fee8:5bc1%vEthernet]:2222").as_deref(),
            Some("[fe80::215:5dff:fee8:5bc1]:2222")
        );
        assert_eq!(
            recordable_host("[fe80::215:5dff:fee8:5bc1%vEthernet]:22").as_deref(),
            Some("fe80::215:5dff:fee8:5bc1")
        );
        assert_eq!(
            recordable_host("example.test:22").as_deref(),
            Some("example.test")
        );
        assert_eq!(
            recordable_host("example.test").as_deref(),
            Some("example.test")
        );
        // x/crypto's Normalize brackets every port but 22, plain hostname
        // included, which is the record shape OpenSSH and `ssh-keyscan -p` write.
        assert_eq!(
            recordable_host("example.test:2222").as_deref(),
            Some("[example.test]:2222")
        );
    }

    #[test]
    fn the_same_recordable_host_is_kept_once() {
        let hosts = recordable_hosts(&["example.test:22", "example.test", "other.test:22"]);
        assert_eq!(
            hosts,
            vec!["example.test".to_string(), "other.test".to_string()]
        );
    }

    #[test]
    fn ensure_creates_the_directory_and_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote").join("known_hosts");
        ensure_managed_file(&path).unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        assert!(meta.is_file());
        assert!(std::fs::read(&path).unwrap().is_empty());
        ensure_managed_file(&path).unwrap();
        assert!(std::fs::read(&path).unwrap().is_empty());
    }

    #[test]
    fn an_append_to_an_unrecordable_address_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        ensure_managed_file(&path).unwrap();
        let key = SshKeyData {
            algorithm: "ssh-ed25519".to_string(),
            blob: vec![1u8; 32],
        };
        let lock = Mutex::new(());
        append_managed(&path, "bad host:22", "other,bad:22", &key, &lock).unwrap();
        assert!(std::fs::read(&path).unwrap().is_empty());
    }

    #[test]
    fn concurrent_appends_serialize_and_preserve_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        ensure_managed_file(&path).unwrap();
        let lock = std::sync::Arc::new(Mutex::new(()));
        let mut handles = Vec::new();
        for index in 0..8u8 {
            let path = path.clone();
            let lock = lock.clone();
            handles.push(std::thread::spawn(move || {
                let key = SshKeyData {
                    algorithm: "ssh-ed25519".to_string(),
                    blob: vec![index; 32],
                };
                append_managed(&path, &format!("h{index}.example"), "", &key, &lock).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let body = std::fs::read_to_string(&path).unwrap();
        assert_eq!(body.lines().count(), 8);
        for line in body.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            assert_eq!(fields.len(), 3);
        }
    }
}
