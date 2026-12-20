//! The environment a person's own shell inherits (env.go).

/// The host's environment minus what only the host is meant to hold: the
/// shell is not a tool the model drives, so provider keys and host settings
/// stay behind.
pub fn person_env(env: &[String]) -> Vec<String> {
    env.iter()
        .filter(|kv| {
            let key = kv.split('=').next().unwrap_or_default().to_uppercase();
            !key.starts_with("REASONIX_") && !key.ends_with("_API_KEY")
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_the_hosts_own_secrets_behind() {
        let env: Vec<String> = [
            "PATH=/bin".to_string(),
            "DEEPSEEK_API_KEY=k".to_string(),
            "REASONIX_HOME=/h".to_string(),
            "reasonix_token=t".to_string(),
            "HOME=/u".to_string(),
        ]
        .to_vec();
        assert_eq!(person_env(&env), ["PATH=/bin", "HOME=/u"]);
    }
}
