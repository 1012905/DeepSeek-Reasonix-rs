//! 模型名 → 供应商的静态规则表
//!
//! 主关键词与 `pattern` 先按表序匹配，全未命中再走
//! `fallbackKeywords`/`fallbackPattern` 兜底。`icon` 是图标标识名
//! （如 `DeepSeek.Color`），仅作元数据，不涉及任何渲染
//!
//! 原型正则里的 lookahead（`(?=$|[-.:])`）在 Rust `regex` 中不支持，统一改写
//! 为边界消耗写法；这里只做布尔匹配，两种写法结果一致

use std::sync::LazyLock;

use regex::Regex;

/// 供应商标识：`name` 是供应商全名，`label` 是可选的对外显示名
/// （Anthropic 显示为 Claude），`icon` 是图标名（如 `DeepSeek.Color`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelProvider {
    pub name: &'static str,
    pub icon: &'static str,
    pub label: Option<&'static str>,
}

/// 一条匹配规则：`pattern` 与 `fallback_pattern` 是预编译正则的惰性求值入口
struct ProviderRule {
    provider: ModelProvider,
    keywords: &'static [&'static str],
    pattern: Option<fn(&str) -> bool>,
    fallback_keywords: &'static [&'static str],
    fallback_pattern: Option<fn(&str) -> bool>,
}

/// OpenAI：o1/o3/o4 与 tts- 必须跟边界（串尾或分隔符），避免误伤如 `o3` 出现在
/// 词中段的情况
fn openai_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|[/.:])(?:o(?:1|3|4)(?:[-.:]|$)|tts-)").unwrap());
    RE.is_match(model)
}

fn openai_fallback_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bo(?:1|3|4)(?:-|$)").unwrap());
    RE.is_match(model)
}

fn gemini_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[/.:])aqa$").unwrap());
    RE.is_match(model)
}

fn qwen_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[/.:])(?:text-embedding-v\d+|gui-plus|z-image)(?:$|[-_.:])").unwrap()
    });
    RE.is_match(model)
}

fn wan_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|[/.:])wan(?:x?\d|[-_])").unwrap());
    RE.is_match(model)
}

fn minimax_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:t2v|i2v|s2v)-01(?:-|$)").unwrap());
    RE.is_match(model)
}

fn zhipu_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|[/._-])glm(?:[-._]|$)").unwrap());
    RE.is_match(model)
}

fn yi_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[/.:])yi(?:[-_]|$)").unwrap());
    RE.is_match(model)
}

fn tencent_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|[/.:])hy\d*(?:[-_.:]|$)").unwrap());
    RE.is_match(model)
}

fn cohere_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[/.:])command$").unwrap());
    RE.is_match(model)
}

fn microsoft_pattern(model: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|[/.:])phi(?:[-._]|$)").unwrap());
    RE.is_match(model)
}

/// 规则表：顺序敏感 —— 具体供应商在泛规则之前（`360gpt` 先于 `gpt-`、
/// Perplexity 的 `sonar-` 先于 Meta 的 Llama 家族）
static PROVIDER_RULES: &[ProviderRule] = &[
    ProviderRule {
        provider: ModelProvider {
            name: "360 AI",
            icon: "Ai360.Color",
            label: None,
        },
        keywords: &["360gpt", "360zhinao"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Perplexity",
            icon: "Perplexity.Color",
            label: None,
        },
        keywords: &["perplexity", "sonar-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "NVIDIA",
            icon: "Nvidia.Color",
            label: None,
        },
        keywords: &[
            "nvidia/",
            "nvidia.",
            "nemotron",
            "nv-embed",
            "nv-rerank",
            "riva-",
            "parakeet-",
            "canary-",
            "nemoretriever",
        ],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Cloudflare",
            icon: "Cloudflare.Color",
            label: None,
        },
        keywords: &["clef"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "OpenAI",
            icon: "OpenAI.Color",
            label: None,
        },
        keywords: &[
            "openai/",
            "openai.",
            "gpt-",
            "chatgpt-",
            "codex-",
            "dall-e-",
            "whisper-",
            "omni-moderation-",
            "text-moderation-",
            "text-embedding-ada-",
            "text-embedding-3-",
            "text-ada-",
            "text-babbage-",
            "text-curie-",
            "davinci-",
            "babbage-",
            "computer-use-preview",
            "sora",
        ],
        pattern: Some(openai_pattern),
        fallback_keywords: &[
            "text-embedding-",
            "omni-moderation",
            "dall-e",
            "whisper",
            "tts-",
        ],
        fallback_pattern: Some(openai_fallback_pattern),
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Anthropic",
            icon: "Claude.Color",
            label: Some("Claude"),
        },
        keywords: &["anthropic", "claude"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Gemini",
            icon: "Gemini.Color",
            label: None,
        },
        keywords: &[
            "gemini",
            "gemma",
            "learnlm",
            "imagen",
            "veo",
            "nano-banana",
            "palm-",
        ],
        pattern: Some(gemini_pattern),
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "xAI",
            icon: "Grok.Color",
            label: Some("Grok"),
        },
        keywords: &["x-ai/", "xai/", "xai-", "grok"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "DeepSeek",
            icon: "DeepSeek.Color",
            label: None,
        },
        keywords: &["deepseek"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Qwen",
            icon: "Qwen.Color",
            label: None,
        },
        keywords: &["qwen", "qwq-", "qvq-", "tongyi", "gte-"],
        pattern: Some(qwen_pattern),
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Wan",
            icon: "Wan",
            label: None,
        },
        keywords: &[],
        pattern: Some(wan_pattern),
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Moonshot",
            icon: "Moonshot.Color",
            label: None,
        },
        keywords: &["moonshot", "kimi-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "MiniMax",
            icon: "Minimax.Color",
            label: None,
        },
        keywords: &["minimax", "abab", "hailuo"],
        pattern: Some(minimax_pattern),
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Doubao",
            icon: "Doubao.Color",
            label: None,
        },
        keywords: &["doubao", "volcengine", "seedance", "seedream", "seed-1-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Zhipu",
            icon: "Zhipu.Color",
            label: None,
        },
        keywords: &[
            "zhipu", "zai-org", "thudm", "chatglm", "cogview", "cogvideo",
        ],
        pattern: Some(zhipu_pattern),
        fallback_keywords: &["glm-"],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Baidu",
            icon: "Wenxin.Color",
            label: None,
        },
        keywords: &["baidu", "wenxin", "ernie"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Yi",
            icon: "Yi.Color",
            label: None,
        },
        keywords: &["01-ai/"],
        pattern: Some(yi_pattern),
        fallback_keywords: &["yi-"],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "iFlytek",
            icon: "Spark.Color",
            label: Some("iFlyTek"),
        },
        keywords: &["iflytek", "sparkdesk"],
        pattern: None,
        fallback_keywords: &["spark"],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Tencent",
            icon: "Hunyuan.Color",
            label: None,
        },
        keywords: &["tencent", "hunyuan"],
        pattern: Some(tencent_pattern),
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Baichuan",
            icon: "Baichuan.Color",
            label: None,
        },
        keywords: &["baichuan"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "InternLM",
            icon: "InternLM.Color",
            label: None,
        },
        keywords: &["internlm"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "StepFun",
            icon: "Stepfun.Color",
            label: None,
        },
        keywords: &["stepfun", "step-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "MiMo",
            icon: "XiaomiMiMo",
            label: None,
        },
        keywords: &["xiaomi", "mimo-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Mistral",
            icon: "Mistral.Color",
            label: None,
        },
        keywords: &[
            "mistral",
            "mixtral",
            "codestral",
            "ministral",
            "pixtral",
            "magistral",
        ],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Meta",
            icon: "Meta.Color",
            label: None,
        },
        keywords: &["meta-llama", "meta/", "muse-", "llama-", "llama2", "llama3"],
        pattern: None,
        fallback_keywords: &["meta-"],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Cohere",
            icon: "Cohere.Color",
            label: None,
        },
        keywords: &["cohere", "command-", "c4ai-aya", "aya-"],
        pattern: Some(cohere_pattern),
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Jina",
            icon: "Jina",
            label: None,
        },
        keywords: &["jinaai", "jina-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "BAAI",
            icon: "BAAI",
            label: None,
        },
        keywords: &["baai/", "bge-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Black Forest Labs",
            icon: "Bfl",
            label: None,
        },
        keywords: &["black-forest-labs", "flux."],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Microsoft",
            icon: "Microsoft.Color",
            label: None,
        },
        keywords: &["microsoft/"],
        pattern: Some(microsoft_pattern),
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Amazon",
            icon: "Aws.Color",
            label: None,
        },
        keywords: &["amazon/", "amazon.", "nova-", "titan-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "AI21 Labs",
            icon: "Ai21",
            label: None,
        },
        keywords: &["ai21", "jamba"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Stability AI",
            icon: "Stability.Color",
            label: None,
        },
        keywords: &["stabilityai", "stable-diffusion", "stable-image", "sdxl-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Nous Research",
            icon: "NousResearch",
            label: None,
        },
        keywords: &["nousresearch", "hermes-"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Midjourney",
            icon: "Midjourney",
            label: None,
        },
        keywords: &["midjourney", "mj_", "mj-", "swap_face"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Kling",
            icon: "Kling.Color",
            label: None,
        },
        keywords: &["kling"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Vidu",
            icon: "Vidu.Color",
            label: None,
        },
        keywords: &["vidu"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Suno",
            icon: "Suno",
            label: None,
        },
        keywords: &["suno"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
    ProviderRule {
        provider: ModelProvider {
            name: "Jimeng",
            icon: "Jimeng.Color",
            label: None,
        },
        keywords: &["jimeng"],
        pattern: None,
        fallback_keywords: &[],
        fallback_pattern: None,
    },
];

fn rule_matches(rule: &ProviderRule, model: &str, fallback: bool) -> bool {
    if fallback {
        rule.fallback_keywords.iter().any(|k| model.contains(k))
            || rule.fallback_pattern.is_some_and(|p| p(model))
    } else {
        rule.keywords.iter().any(|k| model.contains(k)) || rule.pattern.is_some_and(|p| p(model))
    }
}

/// 由模型 id/名称推断供应商；入参先 trim 再小写化。
/// 主关键词全未命中才走兜底关键词，未识别返回 `None`
pub fn resolve_provider(model: &str) -> Option<&'static ModelProvider> {
    let model = model.trim().to_lowercase();
    if model.is_empty() {
        return None;
    }
    PROVIDER_RULES
        .iter()
        .find(|rule| rule_matches(rule, &model, false))
        .or_else(|| {
            PROVIDER_RULES
                .iter()
                .find(|rule| rule_matches(rule, &model, true))
        })
        .map(|rule| &rule.provider)
}
