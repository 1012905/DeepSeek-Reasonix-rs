//! The record a bootstrapped serve leaves on the far side, and the name of
//! every file it is made of. Only name derivation lives here; reads and writes
//! go through the volume seam.
//!
//! `reasonix-remote` carries no JSON codec, so this module holds the one this
//! record needs: an object of strings, one integer and one boolean, written in
//! Go's field order with its `omitempty` set, and read tolerantly enough that a
//! record from an older or newer kernel still decodes. The codec is `json.rs`.

use crate::bootstrap::json::Object;

/// The directory under the remote `~/.reasonix` holding all remote-module state.
// Go: store/remote.go:20 RemoteDirName.
pub const REMOTE_DIR_NAME: &str = "remote";
/// Holds an uploaded reasonix binary: `~/.reasonix/remote/bin/reasonix`.
// Go: store/remote.go:24 RemoteBinDirName.
pub const REMOTE_BIN_DIR_NAME: &str = "bin";

/// Flattens a remote workspace path into a filename component. A readable stem
/// is always suffixed with an FNV-1a hash of the exact original, so lossy
/// separator replacement cannot make two workspaces share serve state.
// Go: store/remote.go:34 RemoteWorkspaceSlug.
pub fn workspace_slug(remote_path: &str) -> String {
    let clean = remote_path.strip_suffix('/').unwrap_or(remote_path);
    let mut stem = clean.replace('/', "-").replace(':', "-");
    stem = stem.trim_matches('-').to_string();
    if stem.is_empty() {
        stem = "root".to_string();
    }
    let sum = fnv1a(clean);
    stem = bound_component(&stem, 180);
    format!("{stem}-{sum}")
}

fn fnv1a(s: &str) -> String {
    // FNV-1a 64: the same offset basis and prime Go's hash/fnv uses.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in s.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Inputs at or under the budget pass through byte-identical; longer ones are
/// truncated at a UTF-8 boundary with an FNV-1a hash of the full input appended.
// Go: store/remote.go:86 boundRemoteComponent.
fn bound_component(s: &str, max_len: usize) -> String {
    if max_len == 0 || s.len() <= max_len {
        return s.to_string();
    }
    let sum = fnv1a(s);
    let mut budget = max_len - 17;
    while !s.is_char_boundary(budget) {
        budget -= 1;
    }
    let prefix = &s[..budget];
    format!("{prefix}-{sum}")
}

/// The absolute remote-side paths for one workspace's serve state.
// Go: bootstrap/state.go:11 StatePaths.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatePaths {
    pub dir: String,
    pub state_json: String,
    pub token_file: String,
    /// Authenticates this serve to the provider broker on the starting machine.
    pub broker_token_file: String,
    /// Where that broker is and the token it takes, rewritten whole per connect.
    pub broker_endpoint: String,
    pub log_file: String,
    pub port_file: String,
    pub pid_file: String,
    pub lock_dir: String,
    pub lock_owner: String,
}

/// The `~/.reasonix/remote` directory given the resolved remote home.
fn remote_dir(home: &str) -> String {
    join_posix(&join_posix(home, ".reasonix"), REMOTE_DIR_NAME)
}

fn join_posix(base: &str, name: &str) -> String {
    if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

/// Derives every per-workspace state path from the resolved home and workspace.
// Go: bootstrap/state.go:50 pathsFor.
pub fn paths_for(home: &str, workspace: &str) -> StatePaths {
    let dir = remote_dir(home);
    let slug = workspace_slug(workspace);
    StatePaths {
        state_json: join_posix(&dir, &format!("serve-{slug}.json")),
        token_file: join_posix(&dir, &format!("serve-{slug}.token")),
        broker_token_file: join_posix(&dir, &format!("serve-{slug}.broker")),
        broker_endpoint: join_posix(&dir, &format!("serve-{slug}.broker-endpoint")),
        log_file: join_posix(&dir, &format!("serve-{slug}.log")),
        port_file: join_posix(&dir, &format!("serve-{slug}.port")),
        pid_file: join_posix(&dir, &format!("serve-{slug}.pid")),
        lock_dir: join_posix(&dir, &format!("serve-{slug}.lock")),
        lock_owner: String::new(),
        dir,
    }
    .with_lock_owner()
}

impl StatePaths {
    fn with_lock_owner(mut self) -> Self {
        self.lock_owner = join_posix(&self.lock_dir, "owner");
        self
    }
}

/// The fallback location for an uploaded binary. The name carries the platform's
/// own suffix: Windows will not run a file it cannot see as an executable.
// Go: bootstrap/state.go:70 uploadedBinPath.
pub fn uploaded_bin_path(home: &str, executable: &str) -> String {
    join_posix(
        &join_posix(&remote_dir(home), REMOTE_BIN_DIR_NAME),
        executable,
    )
}

/// What a bootstrapped serve records so a later connect can find and reuse it.
/// Optional fields are skipped when empty so an older record still round-trips.
// Go: bootstrap/state.go:14 ServeState.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServeState {
    pub pid: i64,
    /// `127.0.0.1:<port>` on the remote host.
    pub addr: String,
    pub workspace: String,
    pub version: String,
    pub token_file: String,
    /// The loopback address this serve resolves providers over.
    pub broker: String,
    /// Marks a serve that reads its broker from a file per request.
    pub broker_file: bool,
    pub log_file: String,
    /// Unix seconds.
    pub started_at: i64,
}

impl ServeState {
    /// Renders the record as two-space-indented JSON in Go's field order.
    // Go: bootstrap/state.go:30 MarshalState.
    pub fn marshal(&self) -> String {
        let mut out = String::from("{\n");
        let mut fields: Vec<(String, String)> = vec![
            ("pid".to_string(), self.pid.to_string()),
            ("addr".to_string(), quote_str(&self.addr)),
            ("workspace".to_string(), quote_str(&self.workspace)),
        ];
        if !self.version.is_empty() {
            fields.push(("version".to_string(), quote_str(&self.version)));
        }
        fields.push(("token_file".to_string(), quote_str(&self.token_file)));
        if !self.broker.is_empty() {
            fields.push(("broker".to_string(), quote_str(&self.broker)));
        }
        if self.broker_file {
            fields.push(("broker_file".to_string(), "true".to_string()));
        }
        if !self.log_file.is_empty() {
            fields.push(("log_file".to_string(), quote_str(&self.log_file)));
        }
        if self.started_at != 0 {
            fields.push(("started_at".to_string(), self.started_at.to_string()));
        }
        for (index, (key, value)) in fields.iter().enumerate() {
            out.push_str(&format!("  \"{}\": {value}", key.replace('"', "\\\"")));
            if index + 1 < fields.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push('}');
        out
    }

    /// Parses a record. Unknown members are ignored and absent optional members
    /// read as zero, which is what lets an older kernel's file decode.
    // Go: bootstrap/state.go:35 UnmarshalState.
    pub fn unmarshal(data: &[u8]) -> Result<Self, String> {
        let object = Object::parse(data).map_err(|error| format!("serve state: {error}"))?;
        Ok(ServeState {
            pid: object.integer("pid").unwrap_or(0),
            addr: object.string("addr").unwrap_or_default().to_string(),
            workspace: object.string("workspace").unwrap_or_default().to_string(),
            version: object.string("version").unwrap_or_default().to_string(),
            token_file: object.string("token_file").unwrap_or_default().to_string(),
            broker: object.string("broker").unwrap_or_default().to_string(),
            broker_file: object.boolean("broker_file").unwrap_or(false),
            log_file: object.string("log_file").unwrap_or_default().to_string(),
            started_at: object.integer("started_at").unwrap_or(0),
        })
    }
}

fn quote_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests;
