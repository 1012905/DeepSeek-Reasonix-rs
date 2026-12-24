//! The ssh-agent half of authentication: which endpoint to ask, which keys may
//! be asked of it, and what each way of not answering costs. An agent that is
//! not named is not a failure either — it contributes no method to the plan.

use std::path::Path;

use russh::keys::PublicKey;
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::{AgentClient, AgentStream};

use crate::auth::identity_files_for;
use crate::host::ResolvedHost;
use crate::knownhosts::SshKeyData;
use crate::sshconfig::{expand_home, home_dir};

/// One agent's address, spelled the way this platform's dial takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint(pub String);

/// An agent connection, transport boxed so an authentication step never learns
/// which kind of socket it rode.
pub type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin + 'static>>;

/// What one dial asks of an agent, settled before the handshake starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub endpoint: Endpoint,
    /// The dial's identity files as ssh_config named them. They back the
    /// IdentitiesOnly filter, which expands each path itself.
    pub identity_files: Vec<String>,
    pub identities_only: bool,
}

/// Why an agent that was named could not carry the public-key attempt. Absence
/// is deliberately absent from this list: no endpoint means no method.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentFailure {
    #[error("did not answer: {message}")]
    Unreachable { message: String },
    #[error("could not be read: {message}")]
    Read { message: String },
    #[error("would not sign {key}: {message}")]
    Sign { key: String, message: String },
}

/// Where this platform would ask for keys, given the raw `SSH_AUTH_SOCK`.
///
/// Unix knows an agent only through that variable, so a blank or unset one
/// names none. Windows prefers a set variable — a port of the Unix agent puts
/// its own pipe name there — and falls back to the fixed service pipe.
#[cfg(unix)]
pub fn endpoint_from(named: Option<&str>) -> Option<Endpoint> {
    {
        named
            .filter(|socket| !socket.is_empty())
            .map(|socket| Endpoint(socket.to_string()))
    }
}

/// See [`endpoint_from`].
#[cfg(windows)]
pub fn endpoint_from(named: Option<&str>) -> Option<Endpoint> {
    {
        let pipe = named.unwrap_or_default().trim();
        let pipe = if pipe.is_empty() { WINDOWS_PIPE } else { pipe };
        Some(Endpoint(pipe.to_string()))
    }
}

/// The pipe Windows' own OpenSSH agent listens on. The service fixes the name,
/// so unlike Unix there is nothing to read it from.
#[cfg(windows)]
const WINDOWS_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Whether this platform names an agent to ask.
pub fn endpoint() -> Option<Endpoint> {
    let named = std::env::var("SSH_AUTH_SOCK").ok();
    let endpoint = endpoint_from(named.as_deref())?;
    #[cfg(windows)]
    if !answers(&endpoint) {
        return None;
    }
    Some(endpoint)
}

/// The fixed Windows pipe name means nothing proves an agent listens until the
/// pipe is opened, and a source that can only fail costs the handshake more
/// than it is worth.
#[cfg(windows)]
fn answers(endpoint: &Endpoint) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&endpoint.0)
        .is_ok()
}

/// The agent request for one host, once an endpoint is known to exist.
pub fn target_from(endpoint: Endpoint, host: &ResolvedHost) -> Target {
    Target {
        endpoint,
        identity_files: identity_files_for(host),
        identities_only: host.identities_only,
    }
}

/// The agent request this dial would make, or nothing when no agent is named.
pub fn target_for(host: &ResolvedHost) -> Option<Target> {
    Some(target_from(endpoint()?, host))
}

/// Dials the agent named by `endpoint`.
pub async fn connect(endpoint: &Endpoint) -> Result<Agent, AgentFailure> {
    #[cfg(unix)]
    let dialed = AgentClient::connect_uds(&endpoint.0).await;
    #[cfg(windows)]
    let dialed = AgentClient::connect_named_pipe(&endpoint.0).await;
    dialed
        .map(|client| client.dynamic())
        .map_err(|error| AgentFailure::Unreachable {
            message: format!("{error}"),
        })
}

/// The keys an agent will talk about, in the order it offered them.
pub async fn identities(agent: &mut Agent) -> Result<Vec<AgentIdentity>, AgentFailure> {
    agent
        .request_identities()
        .await
        .map_err(|error| AgentFailure::Read {
            message: format!("{error}"),
        })
}

/// The identities a dial may present: everything the agent holds, or — under
/// IdentitiesOnly — only those an identity file can vouch for, still in the
/// agent's order. An agent key is never invented from an identity file: the
/// agent has to be holding it.
pub fn offered<'a>(held: &'a [AgentIdentity], target: &Target) -> Vec<&'a AgentIdentity> {
    if !target.identities_only {
        return held.iter().collect();
    }
    let allowed = allowed_keys(&target.identity_files);
    if allowed.is_empty() {
        return Vec::new();
    }
    held.iter()
        .filter(|identity| {
            wire_key(&identity.public_key()).is_some_and(|key| allowed.contains(&key))
        })
        .collect()
}

/// The public halves every identity file names, deduped across the list.
pub fn allowed_keys(files: &[String]) -> Vec<SshKeyData> {
    let mut allowed: Vec<SshKeyData> = Vec::new();
    for path in files {
        for key in identity_public_keys(path) {
            if !allowed.contains(&key) {
                allowed.push(key);
            }
        }
    }
    allowed
}

/// One identity file's public half: the file itself, then its `.pub` sibling.
/// A missing file contributes nothing, which is how an identity list full of
/// names that exist nowhere still authenticates.
pub fn identity_public_keys(path: &str) -> Vec<SshKeyData> {
    let expanded = expand_home(path, &home_dir().unwrap_or_default());
    let mut candidates = vec![expanded.clone()];
    if !expanded.to_ascii_lowercase().ends_with(".pub") {
        candidates.push(format!("{expanded}.pub"));
    }
    let mut keys: Vec<SshKeyData> = Vec::new();
    for candidate in candidates {
        if let Some(key) = file_public_key(Path::new(&candidate))
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }
    keys
}

/// The public half inside one file, whichever form it is in: an authorized-key
/// line, an OpenSSH private key — encrypted ones keep their public half outside
/// the ciphertext — or a PEM or PuTTY private key.
fn file_public_key(path: &Path) -> Option<SshKeyData> {
    if let Some(key) = russh::keys::load_public_key(path)
        .ok()
        .and_then(|key| wire_key(&key))
    {
        return Some(key);
    }
    let text = std::fs::read_to_string(path).ok()?;
    if let Some(key) = russh::keys::PrivateKey::from_openssh(&text)
        .ok()
        .and_then(|key| wire_key(key.public_key()))
    {
        return Some(key);
    }
    let secret = russh::keys::decode_secret_key(&text, None).ok()?;
    wire_key(secret.public_key())
}

/// A public key as the key store names one: algorithm plus encoded material.
/// A certificate is already reduced to the key inside it, which is how the
/// agent, the private half, and the `.pub` file all agree on one identity.
fn wire_key(key: &PublicKey) -> Option<SshKeyData> {
    let blob = key.to_bytes().ok()?;
    Some(SshKeyData {
        algorithm: key.algorithm().as_str().to_string(),
        blob,
    })
}

/// The way an agent's client names one of its keys back to a caller: OpenSSH's
/// SHA-256 fingerprint, or the algorithm when the key will not encode.
pub fn label(key: &PublicKey) -> String {
    wire_key(key)
        .map(|key| key.fingerprint())
        .unwrap_or_else(|| key.algorithm().as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(files: Vec<String>, identities_only: bool) -> Target {
        Target {
            endpoint: Endpoint("unused".to_string()),
            identity_files: files,
            identities_only,
        }
    }

    /// A synthetic keypair generated in these tests, never a real one: its
    /// private half and the PKCS#8 PEM form a loader reads.
    fn generated_keypair() -> (russh::keys::PrivateKey, String) {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pkcs8.as_ref())
        );
        (russh::keys::decode_secret_key(&pem, None).unwrap(), pem)
    }

    fn generated_key() -> PublicKey {
        generated_keypair().0.public_key().clone()
    }

    fn agent_key(key: &PublicKey) -> AgentIdentity {
        AgentIdentity::from(key.clone())
    }

    #[test]
    fn the_agent_variable_is_read_the_way_this_platform_names_an_agent() {
        #[cfg(unix)]
        {
            assert_eq!(endpoint_from(None), None, "unset names no agent");
            assert_eq!(
                endpoint_from(Some("")),
                None,
                "an empty value names no agent either"
            );
            assert_eq!(
                endpoint_from(Some("/run/user/1000/vscode-ssh-auth-sock")),
                Some(Endpoint("/run/user/1000/vscode-ssh-auth-sock".into())),
                "Unix dials exactly what it is told"
            );
        }
        #[cfg(windows)]
        {
            assert_eq!(
                endpoint_from(None).unwrap(),
                Endpoint(WINDOWS_PIPE.to_string()),
                "the service pipe is the fallback"
            );
            assert_eq!(
                endpoint_from(Some("   ")).unwrap(),
                Endpoint(WINDOWS_PIPE.to_string()),
                "a blank value is no answer either"
            );
            assert_eq!(
                endpoint_from(Some(r"\\.\pipe\other-agent ")).unwrap(),
                Endpoint(r"\\.\pipe\other-agent".to_string()),
                "a set variable wins, and the trailing space is not part of it"
            );
        }
    }

    #[tokio::test]
    async fn a_dead_endpoint_refuses_with_its_own_identity() {
        #[cfg(unix)]
        let dead = Endpoint("/nonexistent/ssh-auth.sock".to_string());
        #[cfg(windows)]
        let dead = Endpoint(r"\\.\pipe\reasonix-no-such-agent".to_string());
        let error = match connect(&dead).await {
            Err(error) => error,
            Ok(_) => panic!("an endpoint nobody listens on must not answer"),
        };
        assert!(
            matches!(error, AgentFailure::Unreachable { .. }),
            "a vanished agent is an unreachable endpoint, not a rejection: {error:?}"
        );
    }

    #[test]
    fn the_target_carries_the_dials_identity_list_and_the_filter_flag() {
        let mut host = ResolvedHost {
            identity_files: vec!["/home/u/.ssh/id_work".to_string()],
            identities_only: true,
            ..Default::default()
        };
        let got = target_from(Endpoint("/run/agent".into()), &host);
        assert_eq!(got.endpoint, Endpoint("/run/agent".into()));
        assert_eq!(got.identity_files, host.identity_files);
        assert!(got.identities_only);
        host.identities_only = false;
        host.identity_files.clear();
        host.identity_file_none = true;
        let suppressed = target_from(Endpoint("/run/agent".into()), &host);
        assert!(
            suppressed.identity_files.is_empty(),
            "a host that names no identity leaves the filter nothing to name"
        );
        assert!(!suppressed.identities_only);
    }

    #[test]
    fn identities_only_keeps_only_the_agent_key_an_identity_file_names() {
        let dir = tempfile::tempdir().unwrap();
        let named = generated_key();
        let other = generated_key();
        let public_file = dir.path().join("id_named.pub");
        std::fs::write(&public_file, format!("{}\n", named.to_openssh().unwrap())).unwrap();
        let held = vec![agent_key(&other), agent_key(&named)];
        let strict = target(vec![public_file.display().to_string()], true);
        let got = offered(&held, &strict);
        assert_eq!(got.len(), 1, "the unrelated agent key is not offered");
        assert_eq!(
            wire_key(got[0].public_key().as_ref()),
            wire_key(&named),
            "and what survives is the key the identity file named, in the agent's order"
        );
        let loose = target(vec![public_file.display().to_string()], false);
        assert_eq!(offered(&held, &loose).len(), 2);
    }

    #[test]
    fn identities_only_without_a_named_identity_offers_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let held = vec![agent_key(&generated_key())];
        let missing = dir.path().join("id_absent").display().to_string();
        assert!(
            offered(&held, &target(vec![missing.clone()], true)).is_empty(),
            "an identity file that is not there cannot vouch for an agent key"
        );
        assert!(offered(&held, &target(Vec::new(), true)).is_empty());
        assert_eq!(offered(&held, &target(vec![missing], false)).len(), 1);
    }

    #[test]
    fn an_identity_file_names_one_key_whatever_form_it_is_in() {
        let dir = tempfile::tempdir().unwrap();
        let (keypair, pem) = generated_keypair();
        let key = keypair.public_key().clone();
        let identity = vec![wire_key(&key).unwrap()];
        let openssh = dir.path().join("id_ed25519");
        std::fs::write(
            &openssh,
            keypair
                .to_openssh(russh::keys::ssh_key::LineEnding::LF)
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("id_ed25519.pub"),
            format!("{}\n", key.to_openssh().unwrap()),
        )
        .unwrap();
        assert_eq!(
            identity_public_keys(&openssh.display().to_string()),
            identity,
            "a private file and its public sibling are one identity, not two"
        );
        let public_only = dir.path().join("id_ed25519.pub");
        assert_eq!(
            identity_public_keys(&public_only.display().to_string()),
            identity,
            "naming the sibling directly gains no second candidate"
        );
        let pkcs8 = dir.path().join("id_pkcs8");
        std::fs::write(&pkcs8, &pem).unwrap();
        assert_eq!(
            identity_public_keys(&pkcs8.display().to_string()),
            identity,
            "a PEM private key answers with no public file beside it"
        );
        assert!(
            label(&key).starts_with("SHA256:"),
            "a key is named back the way an agent and a user both name it"
        );
        assert!(identity_public_keys(&dir.path().join("nowhere").display().to_string()).is_empty());
    }

    #[test]
    fn an_encrypted_identity_names_its_key_without_a_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let (keypair, _) = generated_keypair();
        let public = keypair.public_key().clone();
        let encrypted = keypair
            .encrypt_with(
                russh::keys::ssh_key::Cipher::Aes256Ctr,
                russh::keys::ssh_key::Kdf::Bcrypt {
                    salt: vec![7; 16],
                    rounds: 1,
                },
                42,
                "a-passphrase",
            )
            .expect("an unencrypted key encrypts");
        assert!(
            encrypted.is_encrypted(),
            "the fixture must really be encrypted"
        );
        let identity = dir.path().join("id_encrypted");
        std::fs::write(
            &identity,
            encrypted
                .to_openssh(russh::keys::ssh_key::LineEnding::LF)
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        let named = vec![wire_key(&public).unwrap()];
        assert_eq!(
            identity_public_keys(&identity.display().to_string()),
            named,
            "the public half sits outside the ciphertext; no `.pub` is owed to name it"
        );
        // The same reading is what lets an encrypted file vouch for an agent key
        // under IdentitiesOnly, so the arm is proven on that path too.
        let held = vec![agent_key(&generated_key()), agent_key(&public)];
        let strict = target(vec![identity.display().to_string()], true);
        let got = offered(&held, &strict);
        assert_eq!(got.len(), 1, "only the key the file names survives");
        assert_eq!(
            wire_key(got[0].public_key().as_ref()),
            Some(named[0].clone())
        );
    }

    #[test]
    fn an_unreadable_identity_file_contributes_no_key() {
        let dir = tempfile::tempdir().unwrap();
        let junk = dir.path().join("id_junk");
        std::fs::write(&junk, "not a key at all\n").unwrap();
        assert!(allowed_keys(&[junk.display().to_string()]).is_empty());
    }
}
