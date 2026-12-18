//! 内置语言资源。所有前端自有文案必须经 `t`；未知 key 原样返回，方便回归发现漏项

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    ZhCn,
    EnUs,
}

impl Lang {
    /// 系统 locale 只决定首次启动的默认值；`zh` 开头用中文，其余英文
    pub fn from_locale(locale: &str) -> Self {
        if locale.to_ascii_lowercase().starts_with("zh") {
            Self::ZhCn
        } else {
            Self::EnUs
        }
    }
}

thread_local! {
    /// UI 是单线程的；线程局部让并行测试可以各自切换语言，不互相污染
    static LANGUAGE: Cell<Lang> = const { Cell::new(Lang::ZhCn) };
}

pub fn set_language(language: Lang) {
    LANGUAGE.with(|current| current.set(language));
}

/// 当前语言。媒体 worker 之类的主线程外场景用它在提交任务时取快照
pub fn current() -> Lang {
    LANGUAGE.with(Cell::get)
}

fn language() -> Lang {
    current()
}

pub fn t(key: &'static str) -> &'static str {
    t_opt(key).unwrap_or(key)
}

/// 动态 key（如媒体错误 code 拼出的 key）；未命中返回 `None`
pub fn t_opt(key: &str) -> Option<&'static str> {
    lookup(language(), key).or_else(|| lookup(Lang::ZhCn, key))
}

/// 固定语言查询：worker 线程拿不到主线程的线程局部语言
pub fn t_in(language: Lang, key: &'static str) -> &'static str {
    t_in_opt(language, key).unwrap_or(key)
}

/// 固定语言 + 动态 key；未命中返回 `None`
pub fn t_in_opt(language: Lang, key: &str) -> Option<&'static str> {
    lookup(language, key).or_else(|| lookup(Lang::ZhCn, key))
}

/// 按 `{name}` 占位符组装文案。locale 由前端自己维护，不做转义
pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut text = template.to_owned();
    for (name, value) in args {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

pub fn tf(key: &'static str, args: &[(&str, &str)]) -> String {
    fill(t(key), args)
}

fn lookup(language: Lang, key: &str) -> Option<&'static str> {
    let resource = match language {
        Lang::ZhCn => zh(),
        Lang::EnUs => en(),
    };
    resource.get(key).copied()
}

fn zh() -> &'static HashMap<&'static str, &'static str> {
    static RESOURCE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    RESOURCE.get_or_init(|| load(include_str!("../locales/zh-CN.json")))
}

fn en() -> &'static HashMap<&'static str, &'static str> {
    static RESOURCE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    RESOURCE.get_or_init(|| load(include_str!("../locales/en-US.json")))
}

fn load(text: &str) -> HashMap<&'static str, &'static str> {
    let parsed: HashMap<String, String> =
        serde_json::from_str(text).expect("embedded locale must be valid JSON");
    parsed
        .into_iter()
        .map(|(key, value)| {
            let key: &'static str = Box::leak(key.into_boxed_str());
            let value: &'static str = Box::leak(value.into_boxed_str());
            (key, value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<String> {
        let mut keys = serde_json::from_str::<HashMap<String, String>>(text)
            .unwrap()
            .into_keys()
            .collect::<Vec<_>>();
        keys.sort();
        keys
    }

    #[test]
    fn locales_have_identical_keys() {
        assert_eq!(
            keys(include_str!("../locales/zh-CN.json")),
            keys(include_str!("../locales/en-US.json"))
        );
    }

    #[test]
    fn lookup_and_fallback_work() {
        assert_eq!(lookup(Lang::ZhCn, "status.idle"), Some("空闲"));
        assert_eq!(lookup(Lang::EnUs, "status.idle"), Some("Idle"));
        assert_eq!(lookup(Lang::EnUs, "missing.key"), None);
        assert_eq!(t("missing.key"), "missing.key");
        assert_eq!(t_opt("missing.key"), None);
    }

    #[test]
    fn locales_map_to_supported_languages() {
        assert_eq!(Lang::from_locale("zh-CN"), Lang::ZhCn);
        assert_eq!(Lang::from_locale("zh_TW"), Lang::ZhCn);
        assert_eq!(Lang::from_locale("en-US"), Lang::EnUs);
        assert_eq!(Lang::from_locale("fr-FR"), Lang::EnUs);
    }

    #[test]
    fn placeholders_are_filled_in_both_languages() {
        assert_eq!(
            fill(
                "capability `{capability}` is unavailable",
                &[("capability", "chat.tools")]
            ),
            "capability `chat.tools` is unavailable"
        );
        assert_eq!(fill("a {missing} b", &[("other", "x")]), "a {missing} b");
        assert_eq!(t_in(Lang::EnUs, "format.colon"), ": ");
    }
}
