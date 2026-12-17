//! 落地页提示语：随组件层嵌入，按当前语言取一条

use std::sync::OnceLock;

use crate::i18n::Lang;

/// 当前语言的提示语列表；空表由资源维护者补齐
pub fn all() -> &'static [&'static str] {
    match crate::i18n::current() {
        Lang::ZhCn => zh(),
        Lang::EnUs => en(),
    }
}

fn zh() -> &'static [&'static str] {
    static RESOURCE: OnceLock<Vec<&'static str>> = OnceLock::new();
    RESOURCE
        .get_or_init(|| load(include_str!("../locales/tips.zh-CN.json")))
        .as_slice()
}

fn en() -> &'static [&'static str] {
    static RESOURCE: OnceLock<Vec<&'static str>> = OnceLock::new();
    RESOURCE
        .get_or_init(|| load(include_str!("../locales/tips.en-US.json")))
        .as_slice()
}

fn load(text: &str) -> Vec<&'static str> {
    let parsed: Vec<String> =
        serde_json::from_str(text).expect("embedded tips must be a JSON string array");
    parsed
        .into_iter()
        .map(|tip| -> &'static str { Box::leak(tip.into_boxed_str()) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_catalogs_are_embedded_and_non_empty() {
        assert!(!zh().is_empty());
        assert!(!en().is_empty());
    }
}
