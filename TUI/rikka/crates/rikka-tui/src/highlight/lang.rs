//! 语言识别：围栏标签与文件路径 → `Language`
//!
//! 只认表里的标签与后缀；认不得就是 `None`，由调用方回落正文色。不做"看起来像
//! 某种语言"的猜测：`text` 围栏、无后缀文件、`Dockerfile` 一类一律素色

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Json,
    Toml,
    Yaml,
    Bash,
    Markdown,
}

/// 围栏标签 → 语言：只取第一个词，大小写不敏感
pub fn from_tag(tag: &str) -> Option<Language> {
    let tag = tag.split_whitespace().next()?.to_ascii_lowercase();
    let language = match tag.as_str() {
        "rust" | "rs" => Language::Rust,
        "python" | "py" | "python3" => Language::Python,
        "js" | "javascript" | "jsx" | "mjs" | "cjs" => Language::JavaScript,
        "ts" | "typescript" | "tsx" => Language::TypeScript,
        "json" | "jsonc" => Language::Json,
        "toml" => Language::Toml,
        "yaml" | "yml" => Language::Yaml,
        "bash" | "sh" | "shell" | "zsh" | "console" => Language::Bash,
        "md" | "markdown" => Language::Markdown,
        _ => return None,
    };
    Some(language)
}

/// 路径 → 语言：先认固定文件名，再认后缀，两者都不中返回 `None`
pub fn from_path(path: &str) -> Option<Language> {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase();
    if let Some(language) = fixed_name(&name) {
        return Some(language);
    }
    let extension = name.rsplit_once('.')?.1;
    let language = match extension {
        "rs" => Language::Rust,
        "py" | "pyi" => Language::Python,
        "js" | "mjs" | "cjs" | "jsx" => Language::JavaScript,
        "ts" | "tsx" | "mts" | "cts" => Language::TypeScript,
        "json" | "jsonc" => Language::Json,
        "toml" => Language::Toml,
        "yaml" | "yml" => Language::Yaml,
        "sh" | "bash" | "zsh" => Language::Bash,
        "md" | "markdown" => Language::Markdown,
        _ => return None,
    };
    Some(language)
}

/// 没有后缀但约定俗成的文件；`Cargo.toml` 已由后缀覆盖，这里只补点开头的配置
fn fixed_name(name: &str) -> Option<Language> {
    match name {
        ".bashrc" | ".bash_profile" | ".bash_aliases" | ".zshrc" | ".profile" => {
            Some(Language::Bash)
        }
        _ => None,
    }
}
