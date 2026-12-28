//! `cargo xtask lint` — the repository standards the compilers cannot express.
//!
//! Ports the cross-language rules of `tools/repolint` that outlive the Go tree
//! (see `docs/parity/GO-REMOVAL.md`): codeowners, css-important, css-size,
//! doc-language, doc-owner, doc-prose, file-size, release-note, stray-file. The
//! rules whose subject was Go source are retired with it and are not reproduced
//! here.

mod baseline;
mod refusal;
mod rules;
mod rust;
mod wireparity;
mod wireparity_table;

use std::path::PathBuf;
use std::process::ExitCode;

/// Every rule this gate can report. A rule absent from the baseline ceiling map
/// starts at zero on `--update`, so a new rule cannot arrive with debt.
pub const RULES: &[&str] = &[
    "codeowners",
    "commented-code",
    "complexity",
    "css-important",
    "css-size",
    "dead-line-ref",
    "doc-language",
    "doc-owner",
    "doc-prose",
    "file-size",
    "function-size",
    "instruction-budget",
    "refusal-studio-keys",
    "release-note",
    "stray-file",
    "wire-parity",
];

/// Mirrors repolint's Finding: one unit of recorded debt.
#[derive(Clone, Debug)]
pub struct Finding {
    pub file: String,
    pub line: usize,
    pub rule: &'static str,
    pub message: String,
    pub weight: u32,
}

pub fn run(args: &[String]) -> ExitCode {
    match execute(args) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("xtask lint: {err}");
            ExitCode::from(2)
        }
    }
}

struct Options {
    update: bool,
    allow_widen: bool,
    strict: bool,
    only: Option<String>,
    changed: bool,
}

fn parse_options(args: &[String]) -> Result<Options, String> {
    let mut opts = Options {
        update: false,
        allow_widen: false,
        strict: false,
        only: None,
        changed: false,
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--update" => opts.update = true,
            "--allow-widen" => opts.allow_widen = true,
            "--strict" => opts.strict = true,
            "--changed" => opts.changed = true,
            "--only" => {
                opts.only = Some(
                    iter.next()
                        .ok_or_else(|| "--only needs a comma-separated list".to_string())?
                        .clone(),
                );
            }
            other => match other.strip_prefix("--only=") {
                Some(list) => opts.only = Some(list.to_string()),
                None => return Err(format!("unknown argument {other}")),
            },
        }
    }
    if opts.changed && opts.only.is_some() {
        return Err("-changed and -only both name the universe; pass one".to_string());
    }
    Ok(opts)
}

fn execute(args: &[String]) -> Result<ExitCode, String> {
    let opts = parse_options(args)?;
    let root = PathBuf::from(".");
    let baseline_path = PathBuf::from("xtask/lint-baseline.json");

    let only = if opts.changed {
        Some(rules::changed_paths(&root)?)
    } else {
        opts.only.clone()
    };

    let mut findings = rules::collect(&root)?;
    findings.sort_by(|a, b| (a.file.as_str(), a.line).cmp(&(b.file.as_str(), b.line)));

    if opts.update {
        let next = baseline::Baseline::from_findings(&findings);
        let prev = baseline::Baseline::load(&baseline_path).ok();
        if let Some(prev) = &prev {
            let raised = baseline::widenings(prev, &next);
            if !raised.is_empty() && !opts.allow_widen {
                eprintln!(
                    "xtask lint: this --update would raise budgets, which carries debt forward:"
                );
                for line in &raised {
                    eprintln!("  {line}");
                }
                eprintln!(
                    "\nFix the code, or pass --allow-widen and justify the diff in the pull request."
                );
                return Ok(ExitCode::FAILURE);
            }
        }
        next.write(&baseline_path)
            .map_err(|err| format!("{}: {err}", baseline_path.display()))?;
        println!(
            "wrote {} ({} findings across {} files)",
            baseline_path.display(),
            findings.len(),
            baseline::count_files(&findings)
        );
        return Ok(ExitCode::SUCCESS);
    }

    if opts.strict {
        report(&findings);
        let pending = wireparity_table::pending_lines();
        println!(
            "\n{} findings across {} files",
            findings.len(),
            baseline::count_files(&findings)
        );
        println!(
            "{} enforced wire pairs; {} pending recorded as exclusions:",
            wireparity_table::ready_count(),
            pending.len()
        );
        for line in &pending {
            println!("{line}");
        }
        let retired = wireparity_table::retired_lines();
        if !retired.is_empty() {
            println!(
                "{} declared pairs retired with no body to compare:",
                retired.len()
            );
            for line in &retired {
                println!("{line}");
            }
        }
        return Ok(if findings.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    let baseline = baseline::Baseline::load(&baseline_path)
        .map_err(|err| format!("{}: {err}", baseline_path.display()))?;
    println!(
        "xtask lint: {} refusal orphans are recorded debt in {}, an array that only shrinks",
        refusal::recorded_count(&root),
        refusal::ORPHAN_TABLE
    );
    println!(
        "xtask lint: {} route rows whose carriage is unproven are recorded debt in {}, an \
         array that only shrinks",
        wireparity::carriage_recorded_count(&root),
        wireparity::CARRIAGE_TABLE
    );
    let (over, mut overruns) = baseline.exceeded(&findings);
    if let Some(list) = only {
        let paths = split_paths(&list);
        let (kept_findings, kept_overruns) = limit_to_paths(&over, &overruns, &paths);
        overruns = kept_overruns;
        if overruns.is_empty() {
            println!(
                "xtask lint: clean ({} baselined findings, {} pending wire pairs)",
                findings.len(),
                wireparity_table::pending_count()
            );
            report_reclaimable(&baseline, &findings);
            return Ok(ExitCode::SUCCESS);
        }
        report(&kept_findings);
    } else if overruns.is_empty() {
        println!(
            "xtask lint: clean ({} baselined findings, {} pending wire pairs)",
            findings.len(),
            wireparity_table::pending_count()
        );
        report_reclaimable(&baseline, &findings);
        return Ok(ExitCode::SUCCESS);
    } else {
        report(&over);
    }

    eprintln!();
    for overrun in &overruns {
        eprintln!("xtask lint: {overrun}");
    }
    eprintln!(
        "\nNew standards violations. Fix them, or if this is a deliberate\n\
         carry-forward (file rename, extraction), run:\n\n    cargo xtask lint --update\n\n\
         and justify the baseline diff in the pull request."
    );
    Ok(ExitCode::FAILURE)
}

fn report(findings: &[Finding]) {
    for finding in findings {
        eprintln!(
            "{}:{}: [{}] {}",
            finding.file, finding.line, finding.rule, finding.message
        );
    }
}

fn report_reclaimable(baseline: &baseline::Baseline, findings: &[Finding]) {
    let slack = baseline::reclaimable(baseline, findings);
    if slack.is_empty() {
        return;
    }
    let parts: Vec<String> = slack
        .iter()
        .map(|(rule, amount)| format!("{rule} {amount}"))
        .collect();
    println!(
        "xtask lint: {} of budget is no longer used; --update reclaims it",
        parts.join(", ")
    );
}

fn split_paths(list: &str) -> Vec<String> {
    list.split(',')
        .map(normalize_only_path)
        .filter(|path| !path.is_empty())
        .collect()
}

fn normalize_only_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let cleaned = trimmed.replace('\\', "/");
    // Collapse the leading "./" a shell or git may print, so both spellings
    // name the same finding.
    let mut parts: Vec<&str> = Vec::new();
    for segment in cleaned.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn limit_to_paths(
    over: &[Finding],
    overruns: &[baseline::Overrun],
    paths: &[String],
) -> (Vec<Finding>, Vec<baseline::Overrun>) {
    let kept_findings = over
        .iter()
        .filter(|finding| {
            paths
                .iter()
                .any(|path| *path == normalize_only_path(&finding.file))
        })
        .cloned()
        .collect();
    let kept_overruns = overruns
        .iter()
        .filter(|overrun| {
            overrun.file.is_empty()
                || paths
                    .iter()
                    .any(|path| *path == normalize_only_path(&overrun.file))
        })
        .cloned()
        .collect();
    (kept_findings, kept_overruns)
}
