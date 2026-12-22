//! The one quoting this file layer uses for a word handed to a remote shell.

/// Wraps `s` in single quotes safe for POSIX sh, escaping an embedded single
/// quote as `'\''`.
// Go: execfs/quote.go:8 ShellQuote.
pub fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str(r"'\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// The one-line form of running `body` under `/bin/sh` with `args` as `$1...`,
/// for a transport that only takes a command string. The script and every
/// argument are quoted whole, so the account's shell sees data, not syntax.
// Go: execfs/quote.go:15 CommandLine.
pub fn command_line(body: &str, args: &[&str]) -> String {
    let mut out = String::from("/bin/sh -c ");
    out.push_str(&shell_quote(body));
    out.push_str(" sh");
    for arg in args {
        out.push(' ');
        out.push_str(&shell_quote(arg));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execfs::tests::posix_words;

    /// The adversarial set: each of these would split a word, run a command, or
    /// become an option if it reached the shell unquoted.
    const HOSTILE: &[&str] = &[
        "/tmp/it's",
        "/tmp/say\"this",
        "/tmp/line\nbreak",
        "/tmp/tab\there",
        "/tmp/$(id)",
        "/tmp/`id`",
        "/tmp/;rm -rf /",
        "-n",
        "/tmp/100%done",
        "",
        "/dev/null",
        "/tmp/back\\slash",
        "/tmp/..",
        " ",
    ];

    #[test]
    fn shell_quote_reproduces_the_reference() {
        // Go execfs/quote.go:8 is `'` + ReplaceAll(`'`, `'\''`) + `'`. A naive
        // double-quote wrap fails on `$(` and backtick; this is the wire.
        let table: &[(&str, &str)] = &[
            ("", "''"),
            ("a", "'a'"),
            ("/srv/state.json", "'/srv/state.json'"),
            ("it's", r"'it'\''s'"),
            ("'", r"''\'''"),
            ("''", r"''\'''\'''"),
            ("$(id)", "'$(id)'"),
            ("`id`", "'`id`'"),
            (";rm -rf /", "';rm -rf /'"),
            ("a\"b", "'a\"b'"),
            ("a b", "'a b'"),
            ("\n", "'\n'"),
            ("\\", r"'\'"),
            ("100%", "'100%'"),
        ];
        for (input, want) in table {
            assert_eq!(&shell_quote(input), want, "quoting {input:?}");
            // The same fact read structurally: one word, unchanged content.
            assert_eq!(
                posix_words(&shell_quote(input)).pop().as_deref(),
                Some(*input),
                "round trip of {input:?}"
            );
        }
        assert_eq!(
            posix_words(&shell_quote("a'b'c")).pop().as_deref(),
            Some("a'b'c"),
            "two embedded quotes must not close the word early"
        );
    }

    #[test]
    fn every_hostile_word_survives_as_exactly_one_argument() {
        for path in HOSTILE {
            let line = command_line("exec cat -- \"$1\"", &[path]);
            let words = posix_words(&line);
            assert_eq!(
                words,
                vec![
                    "/bin/sh".to_string(),
                    "-c".to_string(),
                    "exec cat -- \"$1\"".to_string(),
                    "sh".to_string(),
                    path.to_string()
                ],
                "the path {path:?} did not survive as one word: {words:?}"
            );
        }
    }

    #[test]
    fn a_script_full_of_shell_syntax_is_still_one_word() {
        // The bodies carry newlines, quotes, $() and redirections; a word
        // splitting there would run the tail of a script as the account's shell.
        let body = crate::execfs::scripts::write_script();
        let words = posix_words(&command_line(&body, &["/srv/x"]));
        assert_eq!(words.len(), 5, "{words:?}");
        assert_eq!(words[2], body);
        assert_eq!(words[4], "/srv/x");
    }

    #[test]
    fn the_command_line_leads_with_the_shell_and_the_probe_name() {
        let line = command_line("exit 0", &[]);
        assert_eq!(posix_words(&line), vec!["/bin/sh", "-c", "exit 0", "sh"]);
        assert_eq!(line, r#"/bin/sh -c 'exit 0' sh"#);
    }

    #[test]
    fn an_empty_argument_list_still_names_the_shell_position_zero() {
        // `$0` is `sh`, so the script's `$1` is the first real argument: a
        // dropped `sh` here would shift every positional off by one.
        let line = command_line("printf %s \"$1\"", &["first"]);
        assert_eq!(
            posix_words(&line),
            vec!["/bin/sh", "-c", r#"printf %s "$1""#, "sh", "first"]
        );
    }
}
