//! `reasonix docs-manifest`: the embedded documentation corpus manifest and
//! its Markdown section extractor (CLI-042).
//!
//! Parity target: `internal/frontend/cli/docs_manifest.go:17-69`. The command
//! is an intentionally undocumented release/diagnostic surface: it prints the
//! identity of the documentation corpus compiled into this exact binary as one
//! JSON line, and `--verify-source` diffs that identity against a source tree.
//!
//! The corpus identity (version, revision, digest, document and section
//! counts) belongs to `reasonix-tools`, whose build script stamps the Markdown
//! tree into the binary; this module reads it back and adds the section detail
//! the release job inspects — each section's stable anchor (`s001`), heading
//! trail, and source line range — with the same split rules as the catalog
//! loader (`internal/tools/productdocs/docs.go` `parseDocument`).

use std::path::Path;

use reasonix_tools::builtin::{embedded_entries, embedded_manifest, source_manifest};

/// One Markdown section as the manifest lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionEntry {
    /// Corpus path in `docs/NAME.md` display form.
    pub path: String,
    /// The catalog section id, `docs/NAME.md::sNNN` in display form.
    pub section: String,
    /// The in-document anchor (`sNNN`), stable across releases for one split.
    pub anchor: String,
    /// The heading trail (`H1 > H2`) or the document title for the leading
    /// section before the first heading.
    pub title: String,
    /// 1-based first line of the section body.
    pub start_line: usize,
    /// 1-based last line of the section body.
    pub end_line: usize,
}

/// The embedded corpus manifest with its per-section detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsManifest {
    /// Product version stamped into the binary (`dev` in a bare source build).
    pub version: String,
    /// Product revision stamped into the binary (`unknown` in a bare source
    /// build).
    pub revision: String,
    /// `sha256:`-prefixed digest binding the sorted Markdown sources.
    pub digest: String,
    /// Documents in the corpus (only files that yield at least one section).
    pub documents: usize,
    /// Indexed sections in the corpus.
    pub sections: usize,
    /// Every section, in catalog order.
    pub entries: Vec<SectionEntry>,
}

impl DocsManifest {
    /// One JSON line: the reference `Manifest` fields followed by the section
    /// entries the release job inspects.
    pub fn json(&self) -> String {
        let entries: Vec<serde_json::Value> = self
            .entries
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "path": entry.path,
                    "section": entry.section,
                    "anchor": entry.anchor,
                    "title": entry.title,
                    "start_line": entry.start_line,
                    "end_line": entry.end_line,
                })
            })
            .collect();
        serde_json::json!({
            "version": self.version,
            "revision": self.revision,
            "digest": self.digest,
            "documents": self.documents,
            "sections": self.sections,
            "entries": entries,
        })
        .to_string()
    }
}

/// Loads the compiled-in manifest, adding each section's anchor, title and
/// line range. The identity (version, revision, digest) is the catalog
/// owner's; the section detail and its counts are extracted from the corpus
/// bytes staged by `reasonix-tools`' build script with the reference split
/// rules, so a release job can read title/anchor/line without a docs tree.
pub fn embedded_docs_manifest() -> Result<DocsManifest, String> {
    let manifest = embedded_manifest()?;
    let mut entries = Vec::new();
    let mut documents = 0usize;
    for (name, content) in embedded_entries() {
        let sections = extract_document_sections(name, content);
        if sections.is_empty() {
            continue;
        }
        documents += 1;
        entries.extend(sections);
    }
    let sections = entries.len();
    Ok(DocsManifest {
        version: manifest.version().to_owned(),
        revision: manifest.revision().to_owned(),
        digest: manifest.digest().to_owned(),
        documents,
        sections,
        entries,
    })
}

/// A source tree's corpus identity (Go `SourceManifest`): the digest binds the
/// raw bytes of the top-level `.md` files under `<source_root>/docs`, so it
/// comes from the catalog loader; the counts are this module's own extraction,
/// the same split the embedded manifest was printed from.
pub fn source_docs_manifest(source_root: &Path) -> Result<SourceIdentity, String> {
    let manifest = source_manifest(&source_root.join("docs"))?;
    let docs = source_root.join("docs");
    let entries = match std::fs::read_dir(&docs) {
        Ok(entries) => entries,
        Err(error) => {
            return Err(format!(
                "read source documentation directory {docs:?}: {error}"
            ));
        }
    };
    let mut documents = 0usize;
    let mut sections = 0usize;
    for entry in entries.flatten() {
        if !entry.metadata().is_ok_and(|meta| meta.is_file()) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.ends_with(".md") {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let extracted = extract_document_sections(&name, &content);
        if extracted.is_empty() {
            continue;
        }
        documents += 1;
        sections += extracted.len();
    }
    Ok(SourceIdentity {
        digest: manifest.digest().to_owned(),
        documents,
        sections,
    })
}

/// What `--verify-source` compares: digest and the two counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIdentity {
    pub digest: String,
    pub documents: usize,
    pub sections: usize,
}

/// Extracts the sections of one Markdown document with the catalog loader's
/// split rules (`parseDocument`): a leading `---` metadata fence is blanked
/// (never read as a heading), headings are line-start `#`..`####` with one
/// space and non-empty text, one section per heading plus the leading section
/// before the first heading, and each body is trimmed of surrounding blank
/// space while its line range stays absolute.
pub fn extract_document_sections(name: &str, content: &str) -> Vec<SectionEntry> {
    let source = blank_metadata_header(content);
    let path = clean_name(name);
    let stem = name
        .strip_suffix(".md")
        .unwrap_or(name)
        .trim_end_matches(".zh-CN")
        .to_owned();
    let mut title = stem;
    let headings = parse_headings(&source);
    for heading in &headings {
        if heading.level == 1 {
            title = heading.text.clone();
            break;
        }
    }

    let line_starts = source_line_starts(&source);
    let mut trail: [String; 4] = Default::default();
    let mut number = 0usize;
    let mut entries = Vec::new();

    let mut append = |start: usize, end: usize, heading: &str, entries: &mut Vec<SectionEntry>| {
        let (start, end) = trim_source_bounds(&source, start, end);
        if end <= start {
            return;
        }
        number += 1;
        let anchor = format!("s{number:03}");
        entries.push(SectionEntry {
            path: format!("docs/{path}"),
            section: format!("{path}::{anchor}"),
            anchor,
            title: heading.to_owned(),
            start_line: source_line_number(&line_starts, start),
            end_line: source_line_number(&line_starts, end.saturating_sub(1)),
        });
    };

    let Some(first) = headings.first() else {
        append(0, source.len(), &title, &mut entries);
        return entries;
    };
    if first.start > 0 {
        append(0, first.start, &title, &mut entries);
    }
    for (index, heading) in headings.iter().enumerate() {
        let end = headings
            .get(index + 1)
            .map(|next| next.start)
            .unwrap_or(source.len());
        trail[heading.level - 1] = heading.text.clone();
        for slot in trail.iter_mut().skip(heading.level) {
            *slot = String::new();
        }
        let joined: Vec<&str> = trail
            .iter()
            .filter(|value| !value.is_empty())
            .map(String::as_str)
            .collect();
        append(heading.start, end, &joined.join(" > "), &mut entries);
    }
    entries
}

struct Heading {
    start: usize,
    level: usize,
    text: String,
}

/// `blankMetadataHeader`: the `---` ownership fence at the top of a file
/// becomes spaces, so Markdown never reads `---`, key lines, `---` as a
/// heading that surfaces owner names. The closing fence is part of the fence;
/// offsets and line numbers stay put.
fn blank_metadata_header(source: &str) -> String {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    if lines.is_empty() || !lines[0].trim().eq("---") {
        return source.to_owned();
    }
    let Some(end) = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| line.trim().eq("---"))
        .map(|(index, _)| index)
    else {
        return source.to_owned();
    };
    let mut out = source.as_bytes().to_vec();
    let mut offset = 0;
    for line in &lines[..=end] {
        for byte in out[offset..offset + line.len()].iter_mut() {
            if *byte != b'\n' && *byte != b'\r' {
                *byte = b' ';
            }
        }
        offset += line.len();
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_owned())
}

/// Line-based heading scan: `#`..`####` at line start, one space, non-empty
/// text (the catalog loader's `parseHeadings`).
fn parse_headings(source: &str) -> Vec<Heading> {
    let mut nodes = Vec::new();
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let hash_len = body.bytes().take_while(|&byte| byte == b'#').count();
        if hash_len > 0 && hash_len <= 4 {
            let rest = &body[hash_len..];
            if let Some(after) = rest.strip_prefix(' ') {
                let text = after.trim();
                if !text.is_empty() {
                    nodes.push(Heading {
                        start: offset,
                        level: hash_len,
                        text: text.to_owned(),
                    });
                }
            }
        }
        offset += line.len();
    }
    nodes
}

fn clean_name(name: &str) -> String {
    name.strip_prefix("./").unwrap_or(name).to_owned()
}

/// Trims `' '`, `'\t'`, `'\r'`, `'\n'` off both ends of a byte range.
fn trim_source_bounds(source: &str, start: usize, end: usize) -> (usize, usize) {
    let start = start.min(source.len());
    let end = end.min(source.len());
    if end <= start {
        return (start, start);
    }
    let trimmed_left = source[start..end].trim_start_matches([' ', '\t', '\r', '\n']);
    let left = end - trimmed_left.len();
    let trimmed = trimmed_left.trim_end_matches([' ', '\t', '\r', '\n']);
    (left, left + trimmed.len())
}

fn source_line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (index, byte) in source.bytes().enumerate() {
        if byte == b'\n' && index + 1 < source.len() {
            starts.push(index + 1);
        }
    }
    starts
}

fn source_line_number(starts: &[usize], offset: usize) -> usize {
    match starts.partition_point(|&start| start <= offset) {
        0 => 1,
        n => n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_tools::builtin::load_catalog;

    #[test]
    fn headings_become_anchors_with_heading_trails_and_line_ranges() {
        let body = "# Guide\n\nIntro prose.\n\n## Setup\n\nInstall it.\n\n### Windows\n\nUse the installer.\n";
        let entries = extract_document_sections("GUIDE.md", body);

        assert_eq!(entries.len(), 3, "leading body + h2 + h3");
        assert_eq!(entries[0].title, "Guide");
        assert_eq!(entries[0].anchor, "s001");
        assert_eq!(entries[0].start_line, 1);
        assert_eq!(entries[0].end_line, 3, "trailing blank lines are trimmed");
        assert_eq!(entries[1].section, "GUIDE.md::s002");
        assert_eq!(entries[1].title, "Guide > Setup");
        assert_eq!(entries[1].start_line, 5);
        assert_eq!(entries[1].end_line, 7);
        assert_eq!(entries[2].title, "Guide > Setup > Windows");
        assert_eq!(entries[2].start_line, 9);
        assert_eq!(entries[2].end_line, 11);
    }

    #[test]
    fn a_metadata_fence_never_becomes_a_section() {
        let body = "---\nowner: docs\n---\n\n# Title\n\nBody.\n";
        let entries = extract_document_sections("DOC.md", body);
        // The blanked fence leaves only whitespace before `# Title`, so there
        // is no leading section and the key lines never surface as text.
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].title, "Title");
        assert_eq!(entries[0].start_line, 5);
        assert_eq!(entries[0].end_line, 7);
        assert!(!entries[0].title.contains("owner"));
    }

    /// The ownership header is metadata for maintainers: no key line, and no
    /// fence line, may surface as a section (Go `TestOwnershipHeaderIsNotASection`).
    #[test]
    fn the_ownership_header_is_not_a_section() {
        let body = "---\nowner: @a\nbackup: @b\nstatus: active\nreviewed: 2026-09-17\n---\n\n# Runbook\n\n## Steps\n\nDo it.\n";
        let entries = extract_document_sections("RUNBOOK.md", body);
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(entries[0].title, "Runbook");
        assert_eq!(entries[0].start_line, 8);
        assert_eq!(entries[1].title, "Runbook > Steps");
        assert_eq!(entries[1].start_line, 10);
        assert!(
            entries
                .iter()
                .all(|entry| !entry.title.contains('@') && !entry.title.contains("owner")),
            "the header never leaks into a heading: {entries:?}"
        );
    }

    #[test]
    fn a_document_without_headings_is_one_titled_section() {
        let entries = extract_document_sections("PLAIN.zh-CN.md", "Just prose.\n");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "PLAIN");
        assert_eq!(entries[0].path, "docs/PLAIN.zh-CN.md");
        assert_eq!(entries[0].start_line, 1);
        assert_eq!(entries[0].end_line, 1);
    }

    #[test]
    fn the_extractor_agrees_with_the_catalog_on_fence_free_documents() {
        let corpus = [
            ("A.md".to_owned(), "# Setup\n\nInstall first.\n".to_owned()),
            (
                "B.md".to_owned(),
                "# Config\n\n## Environment\n\nSet the language.\n## Keys\n\nOne key.\n".to_owned(),
            ),
        ];
        let catalog = load_catalog(&corpus).expect("catalog loads");
        let extracted: usize = corpus
            .iter()
            .map(|(name, body)| extract_document_sections(name, body).len())
            .sum();
        assert_eq!(extracted, catalog.manifest().sections());
        assert_eq!(catalog.manifest().documents(), 2);
    }

    #[test]
    fn the_embedded_manifest_lists_every_section_with_its_anchor() {
        let manifest = embedded_docs_manifest().expect("embedded corpus loads");
        assert_eq!(manifest.entries.len(), manifest.sections);
        assert_eq!(
            manifest.documents,
            manifest
                .entries
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        );
        assert!(manifest.digest.starts_with("sha256:"));
        assert!(!manifest.version.trim().is_empty());
        let mut paths: Vec<&str> = manifest
            .entries
            .iter()
            .map(|entry| entry.section.as_str())
            .collect();
        paths.dedup();
        assert_eq!(paths.len(), manifest.sections, "section ids are unique");
        assert!(
            manifest
                .entries
                .iter()
                .all(|entry| entry.start_line >= 1 && entry.end_line >= entry.start_line),
            "line ranges are 1-based and ordered"
        );
        assert!(
            manifest
                .entries
                .iter()
                .all(|entry| entry.anchor.starts_with('s') && entry.anchor.len() == 4),
            "anchors are sNNN"
        );
        assert!(
            manifest.entries.iter().all(|entry| entry.title != "---"),
            "no fence line is ever a section title"
        );
    }
}
