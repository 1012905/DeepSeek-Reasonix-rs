//! Guards the shell's webview security policy. The CSP in `tauri.conf.json` is
//! the second line of defense behind the markdown sanitizer; these tests pin
//! it so the policy cannot drift back to `null` or open a remote origin by
//! accident.

#[cfg(test)]
mod tests {
    use serde_json::Value;

    fn csp() -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json");
        let text = std::fs::read_to_string(&path).expect("tauri.conf.json reads");
        let conf: Value = serde_json::from_str(&text).expect("tauri.conf.json parses");
        conf.pointer("/app/security/csp")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
            .expect("app.security.csp is a non-null string")
    }

    #[test]
    fn csp_is_present_and_bounds_the_origin_surface() {
        let csp = csp();
        for directive in [
            "default-src 'self'",
            "script-src 'self'",
            "style-src 'self' 'unsafe-inline'",
            "img-src 'self' data: blob:",
            "font-src 'self' data:",
            "connect-src 'self' http://127.0.0.1:* ws://127.0.0.1:*",
            "worker-src 'self'",
        ] {
            assert!(
                csp.contains(directive),
                "csp missing directive `{directive}`:\n{csp}"
            );
        }
    }

    #[test]
    fn csp_names_no_remote_script_style_or_connect_origin() {
        let csp = csp();
        assert!(
            !csp.contains("https://"),
            "the desktop shell must not name a remote origin in its CSP:\n{csp}"
        );
    }
}
