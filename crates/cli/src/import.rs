//! `reasonix-rs import`: the non-interactive, one-way import from an upstream
//! or previous install into this build's data root.
//!
//! The interactive first-launch wizard reads the same `reasonix_config::import`
//! service; this module is its scriptable entry point for CI and shell use.

use reasonix_config::{Category, ImportOptions, RootEnv, run_import};

/// Parsed `import` flags.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportCliOptions {
    /// Source directory; `None` means the first detected legacy install.
    pub from: Option<String>,
    /// Plan only: resolve entries, take no backup, write nothing.
    pub dry_run: bool,
    /// Categories to import; empty means every category.
    pub only: Vec<Category>,
}

/// Parses the trailing `import` arguments into structured options.
pub fn parse_import_args(rest: &[String]) -> Result<ImportCliOptions, String> {
    let mut opts = ImportCliOptions::default();
    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i].as_str();
        match arg {
            "--dry-run" => opts.dry_run = true,
            "--from" => {
                i += 1;
                let Some(value) = rest.get(i) else {
                    return Err("--from requires a directory".to_owned());
                };
                opts.from = Some(value.clone());
            }
            "--only" => {
                i += 1;
                let Some(value) = rest.get(i) else {
                    return Err("--only requires a category list".to_owned());
                };
                opts.only = parse_only(value)?;
            }
            other if let Some(value) = other.strip_prefix("--from=") => {
                opts.from = Some(value.to_owned());
            }
            other if let Some(value) = other.strip_prefix("--only=") => {
                opts.only = parse_only(value)?;
            }
            other => return Err(format!("unknown import flag: {other}")),
        }
        i += 1;
    }
    Ok(opts)
}

/// Splits a comma-separated `--only` list into categories.
fn parse_only(raw: &str) -> Result<Vec<Category>, String> {
    let mut out = Vec::new();
    for token in raw.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let Some(category) = Category::from_token(token) else {
            return Err(format!("unknown import category: {token}"));
        };
        if !out.contains(&category) {
            out.push(category);
        }
    }
    Ok(out)
}

/// Runs the import and returns `(stdout, stderr, exit code)`.
pub fn execute(opts: &ImportCliOptions) -> (String, String, i32) {
    let source = match &opts.from {
        Some(dir) => std::path::PathBuf::from(dir),
        None => match reasonix_config::detected_sources().into_iter().next() {
            Some(first) => first,
            None => {
                return (
                    String::new(),
                    "no source install found; pass --from <dir>\n".to_owned(),
                    crate::exit_codes::USAGE,
                );
            }
        },
    };

    let root = RootEnv::process();
    let options = ImportOptions {
        only: opts.only.clone(),
        dry_run: opts.dry_run,
    };

    match run_import(&source, &root, &options) {
        Ok(report) => {
            let mut out = String::new();
            if report.dry_run {
                out.push_str(&format!(
                    "Dry run: {} entries would be imported ({} skipped, {} failed).\n",
                    report.imported_count(),
                    report.skipped_count(),
                    report.failed_count()
                ));
            } else {
                out.push_str(&format!(
                    "Imported {} ({} skipped, {} failed) from {}.\n",
                    report.imported_count(),
                    report.skipped_count(),
                    report.failed_count(),
                    source.display()
                ));
            }
            for item in &report.skipped {
                out.push_str(&format!(
                    "  skipped [{}] {}: {}\n",
                    item.category.token(),
                    item.rel,
                    item.reason
                ));
            }
            for item in &report.failed {
                out.push_str(&format!(
                    "  failed [{}] {}: {}\n",
                    item.category.token(),
                    item.rel,
                    item.reason
                ));
            }
            let code = if report.failed_count() > 0 {
                crate::exit_codes::RUNTIME_FAILURE
            } else {
                crate::exit_codes::SUCCESS
            };
            (out, String::new(), code)
        }
        Err(error) => (
            String::new(),
            format!("import failed: {error}\n"),
            crate::exit_codes::RUNTIME_FAILURE,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_config::Category;

    #[test]
    fn parses_from_dry_run_and_only() {
        let opts = parse_import_args(&[
            "--from".to_owned(),
            "~/.reasonix".to_owned(),
            "--dry-run".to_owned(),
            "--only".to_owned(),
            "sessions,config".to_owned(),
        ])
        .unwrap();
        assert_eq!(opts.from.as_deref(), Some("~/.reasonix"));
        assert!(opts.dry_run);
        assert_eq!(opts.only, vec![Category::Sessions, Category::Config]);
    }

    #[test]
    fn parses_equals_form_flags() {
        let opts = parse_import_args(&["--only=credentials,mcp".to_owned()]).unwrap();
        assert_eq!(opts.only, vec![Category::Credentials, Category::Mcp]);
    }

    #[test]
    fn rejects_an_unknown_category() {
        let err = parse_import_args(&["--only".to_owned(), "nope".to_owned()]).unwrap_err();
        assert!(err.contains("unknown import category"));
    }

    #[test]
    fn rejects_an_unknown_flag() {
        let err = parse_import_args(&["--bogus".to_owned()]).unwrap_err();
        assert!(err.contains("unknown import flag"));
    }
}
