//! The OpenSSH client config as a source of dial fields (sshconfig.go).
//!
//! Two authorities with one order: the installed `ssh -G` answer when an
//! OpenSSH client exists — the same source VS Code Remote-SSH trusts, covering
//! Include, wildcards, Match rules and token expansion — and an embedded parser
//! kept for machines without the executable. The parser is a fallback, never an
//! authority: it deliberately does not evaluate `Match exec`, so a config using
//! it resolves through the resolver or not at all.
//!
//! The resolver is a seam: tests inject canned `ssh -G` bytes and never spawn a
//! process, the way the reference tests stub `resolveOpenSSH`.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::error::ResolverError;

/// One bounded `ssh -G` run; zero means the default budget.
pub const OPENSSH_DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

/// The subset of `ssh -G` output a dial consumes. Every IdentityFile is kept
/// because OpenSSH allows the directive to repeat and probes the identities in
/// order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectiveConfig {
    pub host_name: String,
    pub user: String,
    /// 0 when the source names no port.
    pub port: u16,
    pub identity_files: Vec<String>,
    /// `IdentityFile none`: the source suppresses the default identities.
    pub identity_file_none: bool,
    pub proxy_jump: String,
    pub identities_only: bool,
}

/// The seam that answers one alias from the installed OpenSSH client.
pub trait EffectiveResolver: Send + Sync {
    /// The raw `ssh -G` bytes for `alias`, or why the client could not answer.
    fn resolve(&self, path: &str, alias: &str) -> Result<Vec<u8>, ResolverError>;
}

/// The production resolver: one `ssh -G [-F path] -- alias` subprocess.
pub struct OpenSshResolver {
    program: String,
    timeout: Duration,
}

impl OpenSshResolver {
    pub fn new() -> Self {
        Self {
            program: "ssh".to_owned(),
            timeout: OPENSSH_DEFAULT_TIMEOUT,
        }
    }

    #[cfg(test)]
    fn with_program(program: &str, timeout: Duration) -> Self {
        Self {
            program: program.to_owned(),
            timeout,
        }
    }
}

impl Default for OpenSshResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl EffectiveResolver for OpenSshResolver {
    fn resolve(&self, path: &str, alias: &str) -> Result<Vec<u8>, ResolverError> {
        let mut command = Command::new(&self.program);
        command.arg("-G");
        if !path.trim().is_empty() {
            command.arg("-F").arg(path);
        }
        command.arg("--").arg(alias);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().map_err(|err| map_spawn_error(alias, err))?;
        let deadline = Instant::now() + self.timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return finish(child, alias, status);
                }
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ResolverError::Failed {
                        alias: alias.to_owned(),
                        message: "ssh -G did not answer in time".to_owned(),
                    });
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(err) => {
                    return Err(ResolverError::Failed {
                        alias: alias.to_owned(),
                        message: err.to_string(),
                    });
                }
            }
        }
    }
}

fn finish(
    mut child: std::process::Child,
    alias: &str,
    status: std::process::ExitStatus,
) -> Result<Vec<u8>, ResolverError> {
    let mut stdout = Vec::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_end(&mut stdout);
    }
    if status.success() {
        return Ok(stdout);
    }
    Err(ResolverError::Failed {
        alias: alias.to_owned(),
        message: format!("ssh -G exited with {status}"),
    })
}

fn map_spawn_error(alias: &str, err: std::io::Error) -> ResolverError {
    if err.kind() == std::io::ErrorKind::NotFound {
        return ResolverError::Unavailable;
    }
    ResolverError::Failed {
        alias: alias.to_owned(),
        message: err.to_string(),
    }
}

/// One parsed block: its Host patterns, an optional Match-host restriction, and
/// the directives in written order.
#[derive(Debug, Clone)]
struct SshEntry {
    patterns: Vec<String>,
    match_host: Option<Vec<String>>,
    directives: Vec<(String, String)>,
}

struct CachedEffective {
    effective: EffectiveConfig,
    error: Option<ResolverError>,
}

/// A parsed OpenSSH client config plus its resolver.
pub struct SshConfigSource {
    path: PathBuf,
    /// The path handed to `ssh -G -F`; empty means OpenSSH's normal stack
    /// (the per-user file plus the system config), which is what loading the
    /// user's own config resolves through.
    ssh_path: String,
    home: PathBuf,
    entries: Vec<SshEntry>,
    aliases: Vec<String>,
    resolver: Option<Arc<dyn EffectiveResolver>>,
    cache: Mutex<HashMap<String, CachedEffective>>,
}

/// Parses one OpenSSH client config file. A missing file yields an empty
/// source, not an error.
pub fn load_ssh_config(path: &Path) -> SshConfigSource {
    load_ssh_config_with_home(path, home_dir())
}

/// Parses the user's own `~/.ssh/config`. `ssh -G` runs without `-F` so the
/// system configuration stays in the resolution.
pub fn load_user_ssh_config() -> SshConfigSource {
    load_user_ssh_config_from(&home_dir().unwrap_or_default())
}

/// The testable form of [`load_user_ssh_config`], against an explicit home.
pub fn load_user_ssh_config_from(home: &Path) -> SshConfigSource {
    let path = home.join(".ssh").join("config");
    let mut source = load_ssh_config_with_home(&path, Some(home.to_path_buf()));
    source.ssh_path = String::new();
    source
}

fn load_ssh_config_with_home(path: &Path, home: Option<PathBuf>) -> SshConfigSource {
    let home = home.unwrap_or_else(|| PathBuf::from(""));
    let mut entries = Vec::new();
    let mut aliases = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Ok(contents) = std::fs::read(path) {
        parse_tree(
            &contents,
            path,
            &home,
            0,
            &mut seen,
            &mut entries,
            &mut aliases,
        );
    }
    SshConfigSource {
        path: path.to_path_buf(),
        ssh_path: path.display().to_string(),
        home,
        entries,
        aliases,
        resolver: Some(Arc::new(OpenSshResolver::new())),
        cache: Mutex::new(HashMap::new()),
    }
}

impl SshConfigSource {
    /// The file this source was parsed from (it may not exist).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Replaces the resolver; a `None` models a machine without OpenSSH.
    pub fn with_resolver(mut self, resolver: Option<Arc<dyn EffectiveResolver>>) -> Self {
        self.resolver = resolver;
        self
    }

    /// Overrides the home directory `~/` paths expand against.
    pub fn with_home(mut self, home: PathBuf) -> Self {
        self.home = home;
        self
    }

    /// Resolves `alias` through the resolver, falling back to the embedded
    /// parser only when OpenSSH is genuinely unavailable.
    pub fn effective_with_error(&self, alias: &str) -> Result<EffectiveConfig, ResolverError> {
        let alias = alias.trim();
        if alias.is_empty() {
            return Ok(EffectiveConfig::default());
        }
        if let Some(cached) = self.cache.lock().expect("sshconfig cache").get(alias) {
            return match &cached.error {
                Some(error) => Err(error.clone()),
                None => Ok(cached.effective.clone()),
            };
        }
        let mut effective = EffectiveConfig::default();
        let mut resolve_error = None;
        if let Some(resolver) = &self.resolver {
            match resolver.resolve(&self.ssh_path, alias) {
                Ok(output) => match parse_effective_output(&output, alias, &self.home) {
                    Ok(parsed) => effective = parsed,
                    Err(message) => {
                        resolve_error = Some(ResolverError::Failed {
                            alias: alias.to_owned(),
                            message,
                        });
                    }
                },
                Err(ResolverError::Unavailable) => {}
                Err(error) => resolve_error = Some(error),
            }
        }
        if resolve_error.is_none() && effective.host_name.is_empty() {
            effective = self.parser_effective(alias);
        }
        self.cache.lock().expect("sshconfig cache").insert(
            alias.to_owned(),
            CachedEffective {
                effective: effective.clone(),
                error: resolve_error.clone(),
            },
        );
        match resolve_error {
            Some(error) => Err(error),
            None => Ok(effective),
        }
    }

    /// The `ssh -G` answer, with the resolver's failure swallowed the way the
    /// reference's `Effective` does.
    pub fn effective(&self, alias: &str) -> EffectiveConfig {
        self.effective_with_error(alias).unwrap_or_default()
    }

    /// Whether `alias` is a concrete declared Host entry — deliberately
    /// stricter than `ssh -G`, which answers for arbitrary names and would let
    /// a display label override an older saved Host lookup key.
    pub fn has_alias(&self, alias: &str) -> bool {
        let alias = alias.trim();
        !alias.is_empty()
            && self
                .aliases
                .iter()
                .any(|candidate| candidate == alias && !candidate.contains(['*', '?', '!']))
    }

    /// The embedded parser's answer for `alias`.
    fn parser_effective(&self, alias: &str) -> EffectiveConfig {
        let mut effective = EffectiveConfig {
            host_name: alias.to_owned(),
            ..EffectiveConfig::default()
        };
        for (key, value) in self.matching_directives(alias) {
            match key.as_str() {
                "hostname" if effective.host_name == alias => {
                    effective.host_name = value;
                }
                "user" if effective.user.is_empty() => {
                    effective.user = value;
                }
                "port" if effective.port == 0 => {
                    effective.port = parse_port(&value);
                }
                "identityfile" => {
                    if value.eq_ignore_ascii_case("none") {
                        effective.identity_file_none = true;
                    } else if !value.is_empty() {
                        effective
                            .identity_files
                            .push(expand_home(&value, &self.home));
                    }
                }
                "proxyjump" if effective.proxy_jump.is_empty() => {
                    effective.proxy_jump = value;
                }
                "identitiesonly" if !effective.identities_only => {
                    effective.identities_only = value.eq_ignore_ascii_case("yes");
                }
                _ => {}
            }
        }
        effective
    }

    /// The directives of every block `alias` lands in, in file order.
    fn matching_directives(&self, alias: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for entry in &self.entries {
            if !entry_matches(entry, alias) {
                continue;
            }
            out.extend(entry.directives.iter().cloned());
        }
        out
    }

    /// The ssh_config HostName for `alias`, or "" when it would only echo the
    /// alias back.
    pub fn host_name(&self, alias: &str) -> String {
        let value = self.effective(alias).host_name;
        if value.is_empty() || value == alias {
            return String::new();
        }
        value
    }

    pub fn user(&self, alias: &str) -> String {
        self.effective(alias).user
    }

    /// The port from ssh_config; 22 reads as "no opinion".
    pub fn port(&self, alias: &str) -> u16 {
        let port = self.effective(alias).port;
        if port == 22 {
            return 0;
        }
        port
    }

    pub fn identity_files(&self, alias: &str) -> Vec<String> {
        self.effective(alias).identity_files
    }

    pub fn identity_file_none(&self, alias: &str) -> bool {
        self.effective(alias).identity_file_none
    }

    pub fn proxy_jump(&self, alias: &str) -> String {
        self.effective(alias).proxy_jump
    }

    pub fn identities_only(&self, alias: &str) -> bool {
        self.effective(alias).identities_only
    }

    /// Concrete (non-wildcard, non-negated) Host aliases in file order, without
    /// running `ssh -G` or evaluating a Match block.
    pub fn aliases(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for alias in &self.aliases {
            if alias.is_empty() || alias.contains(['*', '?', '!']) || !seen.insert(alias.clone()) {
                continue;
            }
            out.push(alias.clone());
        }
        out
    }
}

/// One imported Host alias surfaced to `remote import`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportedHost {
    pub alias: String,
    pub host_name: String,
    pub user: String,
    pub port: u16,
    pub identity_file: String,
    pub proxy_jump: String,
}

fn entry_matches(entry: &SshEntry, alias: &str) -> bool {
    if entry
        .match_host
        .as_ref()
        .is_some_and(|match_host| !pattern_list_matches(match_host, alias))
    {
        return false;
    }
    pattern_list_matches(&entry.patterns, alias)
}

/// OpenSSH pattern-list semantics: a negated pattern that matches excludes the
/// whole list; a list with only negations never matches.
pub fn pattern_list_matches(patterns: &[String], name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let mut positive = false;
    for pattern in patterns {
        let pattern = pattern.to_ascii_lowercase();
        if let Some(rest) = pattern.strip_prefix('!') {
            if wildcard_matches(rest, &name) {
                return false;
            }
            continue;
        }
        positive |= wildcard_matches(&pattern, &name);
    }
    positive
}

/// OpenSSH `*`/`?` glob matching over one pattern.
pub fn wildcard_matches(pattern: &str, name: &str) -> bool {
    wildcard_matches_bytes(pattern.as_bytes(), name.as_bytes())
}

fn wildcard_matches_bytes(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some(b'*'), _) => {
            (0..=name.len()).any(|skip| wildcard_matches_bytes(&pattern[1..], &name[skip..]))
        }
        (Some(b'?'), Some(_)) => wildcard_matches_bytes(&pattern[1..], &name[1..]),
        (Some(a), Some(b)) if a == b => wildcard_matches_bytes(&pattern[1..], &name[1..]),
        _ => false,
    }
}

fn parse_port(text: &str) -> u16 {
    text.trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
        .unwrap_or(0)
}

pub(crate) fn expand_home(path: &str, home: &Path) -> String {
    let Some(rest) = path.strip_prefix('~') else {
        return path.to_owned();
    };
    let rest = rest
        .trim_start_matches(['/', '\\'])
        .replace('/', std::path::MAIN_SEPARATOR_STR);
    if rest.is_empty() {
        home.display().to_string()
    } else {
        home.join(rest).display().to_string()
    }
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::home_dir()
}

/// Parses one file tree: Host blocks and Include directives in file order.
/// An unparseable construct degrades the parser's authority without ever
/// inventing a value for it.
fn parse_tree(
    contents: &[u8],
    origin: &Path,
    home: &Path,
    depth: usize,
    seen: &mut std::collections::HashSet<PathBuf>,
    entries: &mut Vec<SshEntry>,
    aliases: &mut Vec<String>,
) {
    if depth > 5
        || !seen.insert(
            origin
                .canonicalize()
                .unwrap_or_else(|_| origin.to_path_buf()),
        )
    {
        return;
    }
    let mut current: Option<usize> = None;
    let text = String::from_utf8_lossy(contents);
    for raw_line in text.lines() {
        let line = strip_ssh_comment(raw_line.trim());
        if line.is_empty() {
            continue;
        }
        let line = normalize_assignment(line);
        let Some((key, rest)) = line.split_once(|ch: char| ch.is_whitespace()) else {
            continue;
        };
        let rest = rest.trim();
        if rest.is_empty() {
            continue;
        }
        let dequoted = |part: &str| part.trim().trim_matches(['"', '\'']).to_owned();
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                let patterns: Vec<String> = rest.split([',', ' ', '\t']).map(dequoted).collect();
                aliases.extend(
                    patterns
                        .iter()
                        .map(|p| p.trim_matches(['"', '\'']).to_owned()),
                );
                entries.push(SshEntry {
                    patterns,
                    match_host: None,
                    directives: Vec::new(),
                });
                current = Some(entries.len() - 1);
            }
            "match" => {
                match_block(rest, entries);
                current = Some(entries.len() - 1);
            }
            "include" => {
                for directive in rest.split_whitespace() {
                    let target = expand_home(&dequoted(directive), home);
                    let resolved = include_target(target, home);
                    for candidate in glob_paths(&resolved) {
                        if let Ok(included) = std::fs::read(&candidate) {
                            parse_tree(
                                &included,
                                &candidate,
                                home,
                                depth + 1,
                                seen,
                                entries,
                                aliases,
                            );
                        }
                    }
                }
            }
            _ => {
                if let Some(index) = current {
                    entries[index]
                        .directives
                        .push((key.to_ascii_lowercase(), dequoted(rest)));
                }
            }
        }
    }
}

/// A Match block opens a block whose directives apply when its host criterion
/// matches the alias. Any other criterion (`exec`, `final`, an unknown
/// keyword) is unreadable here: the block's own directives are dropped, so the
/// parser never invents a value for a rule it cannot evaluate, and the
/// resolver stays authoritative.
fn match_block(rest: &str, entries: &mut Vec<SshEntry>) {
    let mut parts = rest.split_whitespace();
    let criterion = parts.next().map(|v| v.to_ascii_lowercase());
    let entry = match criterion.as_deref() {
        Some("all") => SshEntry {
            patterns: vec!["*".to_owned()],
            match_host: None,
            directives: Vec::new(),
        },
        Some("host") => SshEntry {
            patterns: Vec::new(),
            match_host: Some(
                rest.split_whitespace()
                    .skip(1)
                    .flat_map(|v| v.split(','))
                    .map(|p| p.trim().trim_matches(['"', '\'']).to_owned())
                    .filter(|p| !p.is_empty())
                    .collect(),
            ),
            directives: Vec::new(),
        },
        _ => SshEntry {
            patterns: Vec::new(),
            match_host: Some(Vec::new()),
            directives: Vec::new(),
        },
    };
    entries.push(entry);
}

/// `Key=Value` is legal OpenSSH spelling when no space precedes the `=`.
fn normalize_assignment(line: &str) -> String {
    let Some(eq) = line.find('=') else {
        return line.to_owned();
    };
    match line.find([' ', '\t']) {
        Some(space) if space < eq => line.to_owned(),
        _ => format!("{} {}", &line[..eq], &line[eq + 1..]),
    }
}

/// Quote-aware `#` comment strip.
fn strip_ssh_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    for (index, ch) in line.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            None if ch == '#' => return &line[..index],
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            _ => {}
        }
    }
    line
}

fn include_target(target: String, home: &Path) -> PathBuf {
    let path = Path::new(&target);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    home.join(".ssh").join(path)
}

/// Expands a glob pattern (`*`, `?`) over path components.
fn glob_paths(pattern: &Path) -> Vec<PathBuf> {
    let mut results = vec![PathBuf::new()];
    for component in pattern.components() {
        let text = component.as_os_str().to_string_lossy().to_string();
        let next = if text.contains(['*', '?']) {
            let mut matched = Vec::new();
            for base in &results {
                let base = if base.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    base.clone()
                };
                if let Ok(entries) = std::fs::read_dir(&base) {
                    for entry in entries.flatten() {
                        if wildcard_matches(&text, &entry.file_name().to_string_lossy()) {
                            matched.push(entry.path());
                        }
                    }
                }
            }
            matched
        } else {
            results.iter().map(|base| base.join(component)).collect()
        };
        results = next;
    }
    results.retain(|path| path.is_file());
    results
}

/// The `ssh -G` output projector. The output is one `key value` pair per line.
pub fn parse_effective_output(
    output: &[u8],
    alias: &str,
    home: &Path,
) -> Result<EffectiveConfig, String> {
    let mut effective = EffectiveConfig::default();
    let text = String::from_utf8_lossy(output);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };
        let value = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "hostname" => effective.host_name = value.to_owned(),
            "user" => effective.user = value.to_owned(),
            "port" => effective.port = parse_port(value),
            "identityfile" => {
                if value.eq_ignore_ascii_case("none") {
                    effective.identity_file_none = true;
                } else if !value.is_empty() {
                    effective.identity_files.push(expand_home(value, home));
                }
            }
            "proxyjump" => {
                if !value.eq_ignore_ascii_case("none") {
                    effective.proxy_jump = value.to_owned();
                }
            }
            "identitiesonly" => effective.identities_only = value.eq_ignore_ascii_case("yes"),
            _ => {}
        }
    }
    if effective.host_name.is_empty() {
        effective.host_name = alias.to_owned();
    }
    Ok(effective)
}

#[cfg(test)]
mod tests {
    use super::{
        EffectiveConfig, EffectiveResolver, OpenSshResolver, ResolverError, SshConfigSource,
        load_ssh_config, parse_effective_output, pattern_list_matches,
    };
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct StubResolver {
        output: Option<&'static str>,
        error: Option<ResolverError>,
        calls: AtomicUsize,
        seen_path: std::sync::Mutex<String>,
        seen_alias: std::sync::Mutex<String>,
    }

    impl StubResolver {
        fn output(output: &'static str) -> Arc<Self> {
            Arc::new(Self {
                output: Some(output),
                error: None,
                calls: AtomicUsize::new(0),
                seen_path: std::sync::Mutex::new(String::new()),
                seen_alias: std::sync::Mutex::new(String::new()),
            })
        }
        fn error(error: ResolverError) -> Arc<Self> {
            Arc::new(Self {
                output: None,
                error: Some(error),
                calls: AtomicUsize::new(0),
                seen_path: std::sync::Mutex::new(String::new()),
                seen_alias: std::sync::Mutex::new(String::new()),
            })
        }
    }

    impl super::EffectiveResolver for StubResolver {
        fn resolve(&self, path: &str, alias: &str) -> Result<Vec<u8>, ResolverError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            *self.seen_path.lock().expect("seen path") = path.to_owned();
            *self.seen_alias.lock().expect("seen alias") = alias.to_owned();
            if let Some(error) = &self.error {
                return Err(error.clone());
            }
            Ok(self.output.unwrap_or_default().as_bytes().to_vec())
        }
    }

    const SAMPLE: &str = r#"
Host gpu
    HostName 203.0.113.9
    User dev
    Port 2222
    IdentityFile ~/.ssh/gpu_ed25519

Host bastion-*
    User jump

Host viajump
    HostName 10.1.1.1
    ProxyJump bastion-1

Match host somehost
    User shouldbeignored
"#;

    fn sample(temp: &Path) -> PathBuf {
        let path = temp.join("config");
        std::fs::write(&path, SAMPLE).expect("sample written");
        path
    }

    fn embedded(path: &Path) -> SshConfigSource {
        load_ssh_config(path).with_resolver(None)
    }

    #[test]
    fn effective_uses_the_resolver_answer_and_keeps_every_identity() {
        let temp = tempfile();
        let path = sample(&temp);
        let home = temp.join("home");
        let stub = StubResolver::output(
            "hostname resolved.example\nuser effective-user\nport 2207\nidentityfile ~/.ssh/first\nidentityfile ~/.ssh/second\nproxyjump jump-a,jump-b\nidentitiesonly yes\n",
        );
        let source = load_ssh_config(&path)
            .with_home(home.clone())
            .with_resolver(Some(stub.clone()));
        let got = source.effective_with_error("gpu").expect("resolved");
        assert_eq!(got.host_name, "resolved.example");
        assert_eq!(got.user, "effective-user");
        assert_eq!(got.port, 2207);
        assert_eq!(got.proxy_jump, "jump-a,jump-b");
        assert!(got.identities_only);
        assert_eq!(
            got.identity_files,
            vec![
                home.join(".ssh").join("first").display().to_string(),
                home.join(".ssh").join("second").display().to_string(),
            ]
        );
        assert_eq!(
            stub.seen_path.lock().expect("path").as_str(),
            path.display().to_string()
        );
        assert_eq!(stub.seen_alias.lock().expect("alias").as_str(), "gpu");
        // The answer is cached: a second read never re-runs the client.
        let _ = source.effective_with_error("gpu");
        assert_eq!(stub.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_match_exec_block_reads_through_the_resolver_and_still_names_its_alias() {
        let temp = tempfile();
        let path = temp.join("config");
        std::fs::write(
            &path,
            "Host matched-box\n  HostName 192.0.2.10\nMatch exec \"true\"\n  User matched-user\n",
        )
        .expect("written");
        let stub = StubResolver::output(
            "hostname 192.0.2.10\nuser matched-user\nport 22\nidentitiesonly no\n",
        );
        let source = load_ssh_config(&path).with_resolver(Some(stub));
        assert_eq!(source.aliases(), vec!["matched-box".to_owned()]);
        let got = source
            .effective_with_error("matched-box")
            .expect("resolved");
        assert_eq!(got.user, "matched-user");
    }

    #[test]
    fn the_embedded_parser_answers_the_tracked_directives() {
        let temp = tempfile();
        let source = embedded(&sample(&temp));
        assert_eq!(source.host_name("gpu"), "203.0.113.9");
        assert_eq!(source.user("gpu"), "dev");
        assert_eq!(source.port("gpu"), 2222);
        assert_eq!(source.proxy_jump("viajump"), "bastion-1");
    }

    #[test]
    fn aliases_skip_wildcards_and_never_run_the_resolver() {
        let temp = tempfile();
        let stub = StubResolver::error(ResolverError::Failed {
            alias: "x".into(),
            message: "must not be called".into(),
        });
        let source = load_ssh_config(&sample(&temp)).with_resolver(Some(stub));
        let names = source.aliases();
        assert!(names.contains(&"gpu".to_owned()));
        assert!(names.contains(&"viajump".to_owned()));
        assert!(!names.iter().any(|name| name == "bastion-*"));
        assert!(source.has_alias("gpu"));
        assert!(!source.has_alias("gpu-nope"));
    }

    #[test]
    fn included_files_expand_in_file_order_and_resolve_on_demand() {
        let temp = tempfile();
        let included = temp.join("hosts.conf");
        std::fs::write(&included, "Host included-box\n  HostName 192.0.2.10\n")
            .expect("included written");
        let main = temp.join("config");
        std::fs::write(
            &main,
            format!(
                "Include {}\nHost direct-box\n  HostName 192.0.2.9\n",
                included.display()
            ),
        )
        .expect("main written");
        let source = embedded(&main);
        assert_eq!(
            source.aliases(),
            vec!["included-box".to_owned(), "direct-box".to_owned()]
        );
        let got = source
            .effective_with_error("included-box")
            .expect("resolved");
        assert_eq!(got.host_name, "192.0.2.10");
    }

    #[test]
    fn identity_file_none_is_kept_from_both_authorities() {
        let temp = tempfile();
        let stub = StubResolver::output(
            "hostname host.test\nidentityfile none\nidentityfile ~/.ssh/explicit\n",
        );
        let source = load_ssh_config(&sample(&temp))
            .with_home(temp.join("home"))
            .with_resolver(Some(stub));
        let got = source.effective_with_error("gpu").expect("resolved");
        assert!(got.identity_file_none);
        assert_eq!(got.identity_files.len(), 1);
        assert!(got.identity_files[0].ends_with("explicit"));

        let path = temp.join("none-box");
        std::fs::write(
            &path,
            "Host none-box\n  IdentityFile none\n  IdentitiesOnly yes\n",
        )
        .expect("written");
        let embedded = embedded(&path);
        let got = embedded.effective_with_error("none-box").expect("resolved");
        assert!(got.identity_file_none);
        assert!(got.identity_files.is_empty());
        assert!(got.identities_only);
    }

    #[test]
    fn a_resolver_failure_propagates_and_an_unavailable_client_falls_back() {
        let temp = tempfile();
        let path = sample(&temp);
        let failing = StubResolver::error(ResolverError::Failed {
            alias: "gpu".into(),
            message: "deadline".into(),
        });
        let source = load_ssh_config(&path).with_resolver(Some(failing));
        let error = source.effective_with_error("gpu").expect_err("propagated");
        assert!(matches!(error, ResolverError::Failed { .. }), "{error}");

        let missing = StubResolver::error(ResolverError::Unavailable);
        let source = load_ssh_config(&path).with_resolver(Some(missing));
        let got = source.effective_with_error("gpu").expect("fallback");
        assert_eq!(got.host_name, "203.0.113.9");
        assert_eq!(got.user, "dev");
    }

    #[test]
    fn a_missing_executable_is_detectable_through_the_production_resolver() {
        let resolver = OpenSshResolver::with_program(
            "reasonix-ssh-missing-executable",
            Duration::from_secs(5),
        );
        let error = resolver
            .resolve("", "missing-ssh-box")
            .expect_err("no such program");
        assert_eq!(error, ResolverError::Unavailable);
    }

    #[test]
    fn a_missing_file_is_an_empty_source() {
        let temp = tempfile();
        let source = embedded(&temp.join("does-not-exist"));
        assert!(source.aliases().is_empty());
        assert_eq!(source.host_name("anything"), "");
    }

    #[test]
    fn the_user_stack_loads_without_passing_the_default_file_to_ssh_g() {
        let home = tempfile();
        let ssh_dir = home.join(".ssh");
        std::fs::create_dir_all(&ssh_dir).expect("ssh dir");
        std::fs::write(
            ssh_dir.join("config"),
            "Host user-box\n  HostName 192.0.2.55\n",
        )
        .expect("written");
        let stub = StubResolver::output("hostname 192.0.2.55\n");
        let source = super::load_user_ssh_config_from(&home).with_resolver(Some(stub.clone()));
        source.effective_with_error("user-box").expect("resolved");
        assert_eq!(stub.seen_path.lock().expect("path").as_str(), "");
    }

    #[test]
    fn pattern_lists_obey_negation_and_wildcards() {
        let patterns =
            |list: &[&str]| -> Vec<String> { list.iter().map(|p| p.to_string()).collect() };
        assert!(pattern_list_matches(&patterns(&["bastion-*"]), "bastion-1"));
        assert!(!pattern_list_matches(&patterns(&["bastion-*"]), "web-1"));
        assert!(pattern_list_matches(
            &patterns(&["*", "!bastion-*"]),
            "web-1"
        ));
        assert!(!pattern_list_matches(
            &patterns(&["*", "!bastion-*"]),
            "bastion-1"
        ));
        assert!(!pattern_list_matches(&patterns(&["!bastion-*"]), "web-1"));
        assert!(pattern_list_matches(&patterns(&["h?st"]), "host"));
    }

    #[test]
    fn the_ssh_g_projection_defaults_the_hostname_to_the_alias() {
        let got =
            parse_effective_output(b"\n", "bare.example", Path::new("/home/x")).expect("parsed");
        assert_eq!(
            got,
            EffectiveConfig {
                host_name: "bare.example".to_owned(),
                ..EffectiveConfig::default()
            }
        );
    }

    fn tempfile() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "reasonix-remote-sshconfig-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }
}
