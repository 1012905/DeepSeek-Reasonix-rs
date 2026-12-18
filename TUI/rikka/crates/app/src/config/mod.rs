//! 用户配置：跨平台路径、TOML 读取、逐字段回退与保留注释的写回

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;
use toml_edit::{DocumentMut, Item, Table, value};
#[cfg(feature = "media")]
use tui_render::ImageProtocol;
use tui_ui::{Theme, ThemeChoice, parse_theme_file};

pub(crate) mod inject;
pub(crate) mod settings;
pub(crate) mod startup;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageSetting {
    Auto,
    ZhCn,
    EnUs,
}

impl LanguageSetting {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "zh" | "zh-cn" | "zh_cn" => Some(Self::ZhCn),
            "en" | "en-us" | "en_us" => Some(Self::EnUs),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }
}

#[cfg(feature = "media")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaSetting {
    Auto,
    Text,
    Graphics,
}

#[cfg(feature = "media")]
impl MediaSetting {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "text" => Some(Self::Text),
            "graphics" => Some(Self::Graphics),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Text => "text",
            Self::Graphics => "graphics",
        }
    }
}

/// 终端图片协议：auto 跟随终端探测，其余值锁死对应路径
#[cfg(feature = "media")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageProtocolSetting {
    #[default]
    Auto,
    Halfblocks,
    None,
    Sixel,
}

#[cfg(feature = "media")]
impl ImageProtocolSetting {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "sixel" => Some(Self::Sixel),
            "halfblocks" => Some(Self::Halfblocks),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    pub const fn protocol(self) -> Option<ImageProtocol> {
        match self {
            Self::Auto => None,
            Self::Halfblocks => Some(ImageProtocol::Halfblocks),
            Self::None => Some(ImageProtocol::None),
            Self::Sixel => Some(ImageProtocol::Sixel),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationSetting {
    Off,
    On,
}

impl NotificationSetting {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "on" => Some(Self::On),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdapterConfig {
    pub command: Option<String>,
    pub args: Vec<String>,
}

/// 代码文本是否按语言着色；`off` 时所有出口回落素色
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxSetting {
    Auto,
    Off,
}

impl SyntaxSetting {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// 着色是否生效
    pub const fn enabled(self) -> bool {
        matches!(self, Self::Auto)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiConfig {
    pub theme: String,
    pub language: LanguageSetting,
    pub mouse: bool,
    #[cfg(feature = "media")]
    pub media_mode: MediaSetting,
    /// 会话名片头像的资产引用，形如 `group/id`；只接受按格像素分档的 tiers 资产
    #[cfg(feature = "media")]
    pub avatar: String,
    pub notifications: NotificationSetting,
    #[cfg(feature = "media")]
    pub image: ImageConfig,
    pub file_picker: FilePickerConfig,
    pub syntax: SyntaxSetting,
    /// 提示词草稿的 vim 输入；默认开
    #[cfg(feature = "vim")]
    pub vim: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: "purple".to_owned(),
            language: LanguageSetting::Auto,
            mouse: true,
            #[cfg(feature = "media")]
            media_mode: MediaSetting::Auto,
            #[cfg(feature = "media")]
            avatar: "portraits/rikka".to_owned(),
            notifications: NotificationSetting::On,
            #[cfg(feature = "media")]
            image: ImageConfig::default(),
            file_picker: FilePickerConfig::default(),
            syntax: SyntaxSetting::Auto,
            #[cfg(feature = "vim")]
            vim: true,
        }
    }
}

/// 文件选择器的列：名称与修改日期恒开，大小由配置决定
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilePickerConfig {
    pub show_size: bool,
}

/// 图片协议、几何与编码预算
///
/// 协议决定走半块还是图形路径；几何决定请求多大的像素盒；预算按图片来源分三档，帧预算全局共享。
/// 这些都由配置驱动，不写死在渲染层
#[cfg(feature = "media")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageConfig {
    /// 终端图片协议；auto 用探测结果，配置值覆盖探测
    pub protocol: ImageProtocolSetting,
    /// 正文缩略图格盒上限（列, 行）
    pub thumbnail: (u16, u16),
    /// 预览占内容区的百分比（宽, 高）
    pub preview_ratio: (u16, u16),
    /// 预览正文的硬上限（列, 行），不含边框与内边距
    pub preview_max: (u16, u16),
    /// 每格像素覆盖；缺省用终端探测值
    pub cell_px: Option<(u16, u16)>,
    /// 一帧内新发射的载荷总量上限；三档共享
    pub frame_budget: usize,
    /// 普通图片
    pub photo: ClassLimits,
    /// Mermaid 栅格
    pub mermaid: ClassLimits,
    /// 数学栅格
    pub math: ClassLimits,
}

/// 单档编码上限
#[cfg(feature = "media")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassLimits {
    /// 单张图编码后的字节上限
    pub payload_limit: usize,
    /// 降采样下限（百分比，相对原始目标像素）
    pub min_scale_percent: u16,
}

#[cfg(feature = "media")]
impl Default for ImageConfig {
    fn default() -> Self {
        Self {
            protocol: ImageProtocolSetting::Auto,
            thumbnail: (40, 12),
            preview_ratio: (90, 85),
            preview_max: (160, 48),
            cell_px: None,
            frame_budget: 2 * 1024 * 1024,
            photo: ClassLimits {
                payload_limit: 1024 * 1024,
                min_scale_percent: 50,
            },
            mermaid: ClassLimits {
                payload_limit: 512 * 1024,
                min_scale_percent: 75,
            },
            math: ClassLimits {
                payload_limit: 512 * 1024,
                min_scale_percent: 75,
            },
        }
    }
}

/// 提示词注入：设置屏可修改的自动注入开关
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InjectConfig {
    /// 落地页首条消息自动附带 RCIP 说明
    pub rcip_brief: bool,
    /// 每条用户消息前注入本地时间上下文
    pub time_context: bool,
}

/// 编排的可见/可操作范围
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeSetting {
    Children,
    Frontend,
    All,
}

impl ScopeSetting {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "children" => Some(Self::Children),
            "frontend" => Some(Self::Frontend),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    pub const fn scope(self) -> tui_orch::Scope {
        match self {
            Self::Children => tui_orch::Scope::Children,
            Self::Frontend => tui_orch::Scope::Frontend,
            Self::All => tui_orch::Scope::All,
        }
    }
}

/// 编排策略：审批与提问开关、可见/可操作范围、资源白名单与子代理上限
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchConfig {
    pub respond_approvals: bool,
    pub respond_questions: bool,
    pub visibility: ScopeSetting,
    pub operability: ScopeSetting,
    /// 空即禁止覆盖模型
    pub allowed_models: Vec<String>,
    /// 空即禁止覆盖 agent
    pub allowed_agents: Vec<String>,
    /// 空即禁止覆盖权限档位
    pub allowed_permissions: Vec<String>,
    pub max_children: usize,
}

impl Default for OrchConfig {
    fn default() -> Self {
        Self {
            respond_approvals: false,
            respond_questions: false,
            visibility: ScopeSetting::Children,
            operability: ScopeSetting::Children,
            allowed_models: Vec::new(),
            allowed_agents: Vec::new(),
            allowed_permissions: Vec::new(),
            max_children: 999,
        }
    }
}

impl OrchConfig {
    pub fn policy(&self) -> tui_orch::OrchPolicy {
        tui_orch::OrchPolicy {
            respond_approvals: self.respond_approvals,
            respond_questions: self.respond_questions,
            visibility: self.visibility.scope(),
            operability: self.operability.scope(),
            allowed_models: self.allowed_models.clone(),
            allowed_agents: self.allowed_agents.clone(),
            allowed_permissions: self.allowed_permissions.clone(),
            max_children: self.max_children,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub adapter: AdapterConfig,
    pub ui: UiConfig,
    pub inject: InjectConfig,
    pub orch: OrchConfig,
    /// 动作名 → chord 字符串列表；解析与冲突校验在装配阶段完成
    pub keys: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: Config,
    pub path: PathBuf,
    pub warnings: Vec<String>,
}

impl LoadedConfig {
    pub fn themes_dir(&self) -> PathBuf {
        self.path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("themes")
    }
}

#[derive(Debug, Clone)]
pub struct LoadedThemes {
    pub choices: Vec<ThemeChoice>,
    pub selected: ThemeChoice,
    pub warnings: Vec<String>,
}

/// 内置 purple/light/dark 在前，用户主题按文件名排序追加；坏文件只告警跳过
pub fn load_themes(loaded: &LoadedConfig) -> LoadedThemes {
    let mut warnings = Vec::new();
    let mut choices = vec![
        ThemeChoice {
            name: "purple".to_owned(),
            display_name: None,
            theme: Theme::purple(),
        },
        ThemeChoice {
            name: "light".to_owned(),
            display_name: None,
            theme: Theme::light(),
        },
        ThemeChoice {
            name: "dark".to_owned(),
            display_name: None,
            theme: Theme::dark(),
        },
    ];
    match fs::read_dir(loaded.themes_dir()) {
        Ok(entries) => {
            let mut paths = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
                })
                .collect::<Vec<_>>();
            paths.sort();
            for path in paths {
                let text = match fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(error) => {
                        warnings.push(format!("{}: {error}; ignored", path.display()));
                        continue;
                    }
                };
                let file = match parse_theme_file(&text) {
                    Ok(file) => file,
                    Err(error) => {
                        warnings.push(format!("{}: {error}; ignored", path.display()));
                        continue;
                    }
                };
                let fallback = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or_default()
                    .to_owned();
                let name = file.name.clone().unwrap_or_else(|| fallback.clone());
                if !safe_theme_name(&name) {
                    warnings.push(format!(
                        "{}: theme name `{name}` must be 1..=64 ASCII letters, digits, `-` or `_`; ignored",
                        path.display()
                    ));
                    continue;
                }
                if matches!(name.as_str(), "light" | "purple" | "dark") {
                    warnings.push(format!(
                        "{}: theme name `{name}` is built in; ignored",
                        path.display()
                    ));
                    continue;
                }
                if choices.iter().any(|choice| choice.name == name) {
                    warnings.push(format!(
                        "{}: duplicate theme name `{name}`; ignored",
                        path.display()
                    ));
                    continue;
                }
                let (theme, theme_warnings) = file.resolve();
                for warning in theme_warnings {
                    warnings.push(format!("{}: {warning}", path.display()));
                }
                let fallback_display = (!fallback.is_empty()).then_some(fallback);
                choices.push(ThemeChoice {
                    name,
                    display_name: file.display_name.or(fallback_display),
                    theme,
                });
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => warnings.push(format!(
            "cannot read theme directory {}: {error}",
            loaded.themes_dir().display()
        )),
    }
    let selected = choices
        .iter()
        .find(|choice| choice.name == loaded.config.ui.theme)
        .cloned()
        .unwrap_or_else(|| {
            warnings.push(format!(
                "theme `{}` was not found; falling back to purple",
                loaded.config.ui.theme
            ));
            choices[0].clone()
        });
    LoadedThemes {
        choices,
        selected,
        warnings,
    }
}

fn safe_theme_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

/// 校验头像引用：必须命中生成资产，并且所在分组支持按格像素分档
#[cfg(feature = "media")]
pub fn validate_avatar(value: &str) -> Result<tui_media::asset::AssetRef, String> {
    let Some(asset) = tui_media::asset::resolve(value) else {
        return Err(format!(
            "ui.avatar `{value}` is unknown; available: {}",
            avatar_choices()
        ));
    };
    if !tui_media::asset::fits_cells(asset) {
        return Err(format!(
            "ui.avatar `{value}` must reference a tiers asset; available: {}",
            avatar_choices()
        ));
    }
    Ok(asset)
}

/// 可配置为会话名片头像的资产，逗号分隔
#[cfg(feature = "media")]
fn avatar_choices() -> String {
    let mut choices = Vec::new();
    for group in tui_media::asset::groups() {
        for id in tui_media::asset::ids(group) {
            let asset = tui_media::asset::AssetRef::new(group, id);
            if tui_media::asset::fits_cells(asset) {
                choices.push(format!("{group}/{id}"));
            }
        }
    }
    choices.join(", ")
}

/// `--config` 优先，其次 `RIKKA_TUI_CONFIG`，再落到平台用户目录
pub fn load(cli_path: Option<&Path>) -> LoadedConfig {
    let path = cli_path.map(Path::to_path_buf).unwrap_or_else(default_path);
    let mut loaded = LoadedConfig {
        config: Config::default(),
        path,
        warnings: Vec::new(),
    };
    let text = match fs::read_to_string(&loaded.path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return loaded,
        Err(error) => {
            loaded.warnings.push(format!(
                "cannot read {}: {error}; using defaults",
                loaded.path.display()
            ));
            return loaded;
        }
    };
    let doc: DocumentMut = match text.parse() {
        Ok(doc) => doc,
        Err(error) => {
            loaded.warnings.push(format!(
                "cannot parse {}: {error}; using defaults",
                loaded.path.display()
            ));
            return loaded;
        }
    };
    loaded.config = Config::from_document(&doc, &mut loaded.warnings);
    loaded
}

pub(crate) const EXE_DIR_ENV: &str = "RIKKA_TUI_EXE_DIR";

/// 可执行文件所在目录：`RIKKA_TUI_EXE_DIR` 的取值与出厂 `startup.toml` 的查找根
pub(crate) fn exe_dir() -> Option<PathBuf> {
    env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

/// 展开字符串里的 `${VAR}`：`RIKKA_TUI_EXE_DIR` 取可执行文件目录，其余取进程环境。
/// 未定义或格式错误的引用原样保留并告警
pub(crate) fn expand_env(text: &str, path: &str, warnings: &mut Vec<String>) -> String {
    expand_env_with(text, path, warnings, &env_lookup)
}

fn env_lookup(name: &str) -> Option<String> {
    if name == EXE_DIR_ENV {
        return exe_dir().map(|dir| dir.to_string_lossy().into_owned());
    }
    env::var(name).ok()
}

fn expand_env_with(
    text: &str,
    path: &str,
    warnings: &mut Vec<String>,
    lookup: &impl Fn(&str) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            warnings.push(format!("{path}: unclosed `${{`; kept literal"));
            out.push_str(&rest[start..]);
            return out;
        };
        let reference = &rest[start..start + 2 + end + 1];
        let name = &after[..end];
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
        if !valid {
            warnings.push(format!(
                "{path}: invalid environment reference `{reference}`; kept literal"
            ));
            out.push_str(reference);
        } else if let Some(value) = lookup(name) {
            out.push_str(&value);
        } else {
            warnings.push(format!(
                "{path}: undefined environment variable `{name}`; kept literal"
            ));
            out.push_str(reference);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

pub fn default_path() -> PathBuf {
    if let Some(path) = env::var_os("RIKKA_TUI_CONFIG") {
        return PathBuf::from(path);
    }
    data_dir_with(
        env::var_os("APPDATA").map(PathBuf::from),
        env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        home_dir(),
    )
    .join("config.toml")
}

/// 用户数据目录：与 config.toml 同根，不受 `--config`/`RIKKA_TUI_CONFIG` 影响
pub fn data_dir() -> PathBuf {
    data_dir_with(
        env::var_os("APPDATA").map(PathBuf::from),
        env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        home_dir(),
    )
}

/// worktree 根：用户数据目录下的 `worktrees`
pub fn worktree_root() -> PathBuf {
    data_dir().join("worktrees")
}

fn data_dir_with(
    _appdata: Option<PathBuf>,
    xdg: Option<PathBuf>,
    home: Option<PathBuf>,
) -> PathBuf {
    #[cfg(windows)]
    if let Some(appdata) = _appdata {
        return appdata.join("agent-tui");
    }
    if let Some(xdg) = xdg {
        return xdg.join("agent-tui");
    }
    home.unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("agent-tui")
}

fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

impl Config {
    fn from_document(doc: &DocumentMut, warnings: &mut Vec<String>) -> Self {
        let mut config = Self::default();
        if let Some(adapter) = table(doc, "adapter", warnings) {
            config.adapter.command = string(adapter, "command", "adapter.command", warnings)
                .filter(|command| !command.trim().is_empty());
            if let Some(args) = string_array(adapter, "args", "adapter.args", warnings) {
                config.adapter.args = args;
            }
        }
        if let Some(ui) = table(doc, "ui", warnings) {
            if let Some(theme) = string(ui, "theme", "ui.theme", warnings)
                && !theme.trim().is_empty()
            {
                config.ui.theme = theme;
            }
            if let Some(language) = string(ui, "language", "ui.language", warnings) {
                match LanguageSetting::parse(&language) {
                    Some(language) => config.ui.language = language,
                    None => warnings.push(format!(
                        "ui.language `{language}` is unknown; falling back to auto"
                    )),
                }
            }
            if let Some(mouse) = boolean(ui, "mouse", "ui.mouse", warnings) {
                config.ui.mouse = mouse;
            }
            #[cfg(feature = "vim")]
            if let Some(vim) = boolean(ui, "vim", "ui.vim", warnings) {
                config.ui.vim = vim;
            }
            #[cfg(feature = "media")]
            if let Some(media) = string(ui, "media_mode", "ui.media_mode", warnings) {
                match MediaSetting::parse(&media) {
                    Some(media) => config.ui.media_mode = media,
                    None => warnings.push(format!(
                        "ui.media_mode `{media}` is unknown; falling back to auto"
                    )),
                }
            }
            #[cfg(feature = "media")]
            if let Some(avatar) = string(ui, "avatar", "ui.avatar", warnings) {
                config.ui.avatar = avatar;
            }
            if let Some(syntax) = string(ui, "syntax", "ui.syntax", warnings) {
                match SyntaxSetting::parse(&syntax) {
                    Some(syntax) => config.ui.syntax = syntax,
                    None => warnings.push(format!(
                        "ui.syntax `{syntax}` is unknown; falling back to auto"
                    )),
                }
            }
            if let Some(notifications) = string(ui, "notifications", "ui.notifications", warnings) {
                match NotificationSetting::parse(&notifications) {
                    Some(notifications) => config.ui.notifications = notifications,
                    None => warnings.push(format!(
                        "ui.notifications `{notifications}` is unknown; falling back to on"
                    )),
                }
            }
            #[cfg(feature = "media")]
            if let Some(image) = sub_table(ui, "image", "ui.image", warnings) {
                config.ui.image = image_config(image, warnings);
            }
            if let Some(file_picker) = sub_table(ui, "file_picker", "ui.file_picker", warnings)
                && let Some(show_size) = boolean(
                    file_picker,
                    "show_size",
                    "ui.file_picker.show_size",
                    warnings,
                )
            {
                config.ui.file_picker.show_size = show_size;
            }
        }
        if let Some(inject) = table(doc, "inject", warnings) {
            if let Some(rcip_brief) = boolean(inject, "rcip_brief", "inject.rcip_brief", warnings) {
                config.inject.rcip_brief = rcip_brief;
            }
            if let Some(time_context) =
                boolean(inject, "time_context", "inject.time_context", warnings)
            {
                config.inject.time_context = time_context;
            }
        }
        if let Some(orch) = table(doc, "orch", warnings) {
            if let Some(value) = boolean(
                orch,
                "respond_approvals",
                "orch.respond_approvals",
                warnings,
            ) {
                config.orch.respond_approvals = value;
            }
            if let Some(value) = boolean(
                orch,
                "respond_questions",
                "orch.respond_questions",
                warnings,
            ) {
                config.orch.respond_questions = value;
            }
            if let Some(value) = string(orch, "visibility", "orch.visibility", warnings) {
                match ScopeSetting::parse(&value) {
                    Some(scope) => config.orch.visibility = scope,
                    None => warnings.push(format!(
                        "orch.visibility `{value}` is unknown; expected children|frontend|all"
                    )),
                }
            }
            if let Some(value) = string(orch, "operability", "orch.operability", warnings) {
                match ScopeSetting::parse(&value) {
                    Some(scope) => config.orch.operability = scope,
                    None => warnings.push(format!(
                        "orch.operability `{value}` is unknown; expected children|frontend|all"
                    )),
                }
            }
            if let Some(value) =
                string_array(orch, "allowed_models", "orch.allowed_models", warnings)
            {
                config.orch.allowed_models = value;
            }
            if let Some(value) =
                string_array(orch, "allowed_agents", "orch.allowed_agents", warnings)
            {
                config.orch.allowed_agents = value;
            }
            if let Some(value) = string_array(
                orch,
                "allowed_permissions",
                "orch.allowed_permissions",
                warnings,
            ) {
                config.orch.allowed_permissions = value;
            }
            if let Some(value) = integer(orch, "max_children", "orch.max_children", warnings) {
                match usize::try_from(value) {
                    Ok(value) if value <= 999 => config.orch.max_children = value,
                    _ => warnings
                        .push("orch.max_children must be within 0..=999; ignoring".to_owned()),
                }
            }
        }
        if let Some(keys) = table(doc, "keys", warnings) {
            for (name, item) in keys.iter() {
                let field = format!("keys.{name}");
                let chords = match item {
                    Item::Value(value) => match value.as_str() {
                        Some(chord) => Some(vec![expand_env(chord, &field, warnings)]),
                        None => value.as_array().map(|array| {
                            array
                                .iter()
                                .filter_map(|item| {
                                    item.as_str()
                                        .map(|chord| expand_env(chord, &field, warnings))
                                })
                                .collect()
                        }),
                    },
                    _ => None,
                };
                match chords {
                    Some(chords) if !chords.is_empty() => {
                        config.keys.insert(name.to_owned(), chords);
                    }
                    _ => warnings.push(format!(
                        "keys.{name} must be a chord string or string array; ignored"
                    )),
                }
            }
        }
        config
    }

    /// 只写设置屏管理的键；其余段、注释与未知键保持原样
    pub fn save_settings(&self, path: &Path) -> Result<(), String> {
        let mut doc = match fs::read_to_string(path) {
            Ok(text) => text
                .parse::<DocumentMut>()
                .map_err(|error| format!("{}: {error}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => DocumentMut::new(),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        if !doc.contains_key("ui") {
            doc["ui"] = Item::Table(Table::new());
        }
        let ui = doc
            .get_mut("ui")
            .and_then(Item::as_table_mut)
            .ok_or_else(|| format!("{}: [ui] must be a table", path.display()))?;
        set_value(ui, "theme", value(self.ui.theme.clone()));
        set_value(ui, "language", value(self.ui.language.as_str()));
        set_value(ui, "mouse", value(self.ui.mouse));
        #[cfg(feature = "vim")]
        set_value(ui, "vim", value(self.ui.vim));
        #[cfg(feature = "media")]
        set_value(ui, "media_mode", value(self.ui.media_mode.as_str()));
        set_value(ui, "notifications", value(self.ui.notifications.as_str()));

        if !doc.contains_key("inject") {
            doc["inject"] = Item::Table(Table::new());
        }
        let inject = doc
            .get_mut("inject")
            .and_then(Item::as_table_mut)
            .ok_or_else(|| format!("{}: [inject] must be a table", path.display()))?;
        set_value(inject, "rcip_brief", value(self.inject.rcip_brief));
        set_value(inject, "time_context", value(self.inject.time_context));

        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
        let mut temp = NamedTempFile::new_in(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
        temp.write_all(doc.to_string().as_bytes())
            .map_err(|error| format!("{}: {error}", path.display()))?;
        temp.flush()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        temp.persist(path)
            .map(|_| ())
            .map_err(|error| format!("{}: {}", path.display(), error.error))
    }
}

/// 覆盖托管键时沿用原有装饰，保留行尾注释与缩进
fn set_value(table: &mut dyn toml_edit::TableLike, key: &str, item: Item) {
    let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) else {
        table.insert(key, item);
        return;
    };
    let Item::Value(value) = item else {
        table.insert(key, item);
        return;
    };
    let decor = existing.decor().clone();
    *existing = value;
    *existing.decor_mut() = decor;
}

fn sub_table<'a>(
    parent: &'a dyn toml_edit::TableLike,
    key: &str,
    path: &str,
    warnings: &mut Vec<String>,
) -> Option<&'a dyn toml_edit::TableLike> {
    let item = parent.get(key)?;
    match item.as_table_like() {
        Some(table) => Some(table),
        None => {
            warnings.push(format!("{path} must be a table; ignored"));
            None
        }
    }
}

#[cfg(feature = "media")]
fn image_config(table: &dyn toml_edit::TableLike, warnings: &mut Vec<String>) -> ImageConfig {
    let mut image = ImageConfig::default();
    if let Some((cols, rows)) = pair(table, "thumbnail", "ui.image.thumbnail", warnings) {
        image.thumbnail = (
            bounded(cols, 1, 200, "ui.image.thumbnail width", warnings),
            bounded(rows, 1, 100, "ui.image.thumbnail height", warnings),
        );
    }
    if let Some((width, height)) = pair(table, "preview_ratio", "ui.image.preview_ratio", warnings)
    {
        image.preview_ratio = (
            bounded(width, 1, 100, "ui.image.preview_ratio width", warnings),
            bounded(height, 1, 100, "ui.image.preview_ratio height", warnings),
        );
    }
    if let Some((cols, rows)) = pair(table, "preview_max", "ui.image.preview_max", warnings) {
        image.preview_max = (
            bounded(cols, 4, 400, "ui.image.preview_max width", warnings),
            bounded(rows, 3, 200, "ui.image.preview_max height", warnings),
        );
    }
    if let Some((width, height)) = pair(table, "cell_px", "ui.image.cell_px", warnings) {
        image.cell_px = Some((
            bounded(width, 1, 64, "ui.image.cell_px width", warnings),
            bounded(height, 1, 128, "ui.image.cell_px height", warnings),
        ));
    }
    if let Some(protocol) = string(table, "protocol", "ui.image.protocol", warnings) {
        match ImageProtocolSetting::parse(&protocol) {
            Some(protocol) => image.protocol = protocol,
            None => warnings.push(format!(
                "ui.image.protocol `{protocol}` is unknown; expected auto|sixel|halfblocks|none"
            )),
        }
    }
    image.photo = class_limits(table, "photo", image.photo, warnings);
    image.mermaid = class_limits(table, "mermaid", image.mermaid, warnings);
    image.math = class_limits(table, "math", image.math, warnings);
    let max_payload = image
        .photo
        .payload_limit
        .max(image.mermaid.payload_limit)
        .max(image.math.payload_limit);
    if let Some(bytes) = integer(table, "frame_budget", "ui.image.frame_budget", warnings) {
        match usize::try_from(bytes) {
            Ok(bytes) if bytes >= max_payload => image.frame_budget = bytes,
            _ => warnings.push(
                "ui.image.frame_budget must be at least the largest class payload_limit; ignoring"
                    .to_owned(),
            ),
        }
    }
    image.frame_budget = image.frame_budget.max(max_payload);
    image
}

/// 解析一档 `ui.image.<class>` 子表；表缺失时整档沿用默认
#[cfg(feature = "media")]
fn class_limits(
    parent: &dyn toml_edit::TableLike,
    key: &str,
    default: ClassLimits,
    warnings: &mut Vec<String>,
) -> ClassLimits {
    let path = format!("ui.image.{key}");
    let Some(table) = sub_table(parent, key, &path, warnings) else {
        return default;
    };
    let mut limits = default;
    if let Some(bytes) = integer(
        table,
        "payload_limit",
        &format!("{path}.payload_limit"),
        warnings,
    ) {
        match usize::try_from(bytes) {
            Ok(bytes) if bytes >= 16 * 1024 => limits.payload_limit = bytes,
            _ => warnings.push(format!(
                "{path}.payload_limit must be at least 16384; ignoring"
            )),
        }
    }
    if let Some(scale) = integer(
        table,
        "min_scale_percent",
        &format!("{path}.min_scale_percent"),
        warnings,
    ) {
        match u16::try_from(scale) {
            Ok(scale) if (1..=100).contains(&scale) => limits.min_scale_percent = scale,
            _ => warnings.push(format!(
                "{path}.min_scale_percent must be within 1..=100; ignoring"
            )),
        }
    }
    limits
}

#[cfg(feature = "media")]
fn bounded(value: u16, min: u16, max: u16, path: &str, warnings: &mut Vec<String>) -> u16 {
    if (min..=max).contains(&value) {
        return value;
    }
    let fixed = value.clamp(min, max);
    warnings.push(format!(
        "{path} must be within {min}..={max}; using {fixed}"
    ));
    fixed
}

fn integer(
    table: &dyn toml_edit::TableLike,
    key: &str,
    path: &str,
    warnings: &mut Vec<String>,
) -> Option<i64> {
    let item = table.get(key)?;
    match item.as_integer() {
        Some(value) => Some(value),
        None => {
            warnings.push(format!("{path} must be an integer; ignoring"));
            None
        }
    }
}

/// 读取 `[a, b]` 形态的二元整数数组
#[cfg(feature = "media")]
fn pair(
    table: &dyn toml_edit::TableLike,
    key: &str,
    path: &str,
    warnings: &mut Vec<String>,
) -> Option<(u16, u16)> {
    let item = table.get(key)?;
    let Some(array) = item.as_array() else {
        warnings.push(format!("{path} must be [width, height]; ignoring"));
        return None;
    };
    if array.len() != 2 {
        warnings.push(format!(
            "{path} must contain exactly two integers; ignoring"
        ));
        return None;
    }
    let mut values = [0u16; 2];
    for (index, item) in array.iter().enumerate() {
        let Some(value) = item.as_integer() else {
            warnings.push(format!(
                "{path} must contain exactly two integers; ignoring"
            ));
            return None;
        };
        match u16::try_from(value) {
            Ok(value) => values[index] = value,
            Err(_) => {
                warnings.push(format!("{path} value {value} is out of range; ignoring"));
                return None;
            }
        }
    }
    Some((values[0], values[1]))
}

pub(crate) fn table<'a>(
    doc: &'a DocumentMut,
    name: &str,
    warnings: &mut Vec<String>,
) -> Option<&'a dyn toml_edit::TableLike> {
    let item = doc.get(name)?;
    match item.as_table_like() {
        Some(table) => Some(table),
        None => {
            warnings.push(format!("{name} must be a table; ignored"));
            None
        }
    }
}

pub(crate) fn string(
    table: &dyn toml_edit::TableLike,
    key: &str,
    path: &str,
    warnings: &mut Vec<String>,
) -> Option<String> {
    let item = table.get(key)?;
    match item.as_str() {
        Some(value) => Some(expand_env(value, path, warnings)),
        None => {
            warnings.push(format!("{path} must be a string; ignoring"));
            None
        }
    }
}

pub(crate) fn boolean(
    table: &dyn toml_edit::TableLike,
    key: &str,
    path: &str,
    warnings: &mut Vec<String>,
) -> Option<bool> {
    let item = table.get(key)?;
    match item.as_bool() {
        Some(value) => Some(value),
        None => {
            warnings.push(format!("{path} must be a boolean; ignoring"));
            None
        }
    }
}

pub(crate) fn string_array(
    table: &dyn toml_edit::TableLike,
    key: &str,
    path: &str,
    warnings: &mut Vec<String>,
) -> Option<Vec<String>> {
    let item = table.get(key)?;
    let Some(array) = item.as_array() else {
        warnings.push(format!("{path} must be a string array; ignoring"));
        return None;
    };
    let mut values = Vec::with_capacity(array.len());
    for (index, item) in array.iter().enumerate() {
        match item.as_str() {
            Some(value) => {
                let field = format!("{path}[{index}]");
                values.push(expand_env(value, &field, warnings));
            }
            None => warnings.push(format!("{path} contains a non-string value; ignored")),
        }
    }
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_text(text: &str) -> LoadedConfig {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        load(Some(&path))
    }

    #[test]
    fn env_references_expand_and_unknown_ones_stay_literal() {
        let mut warnings = Vec::new();
        let lookup = |name: &str| match name {
            "KNOWN" => Some("value".to_owned()),
            _ => None,
        };
        let text = expand_env_with(
            "${KNOWN}/a/${MISSING}/b/${}/c/${UNCLOSED",
            "adapter.args[0]",
            &mut warnings,
            &lookup,
        );
        assert_eq!(text, "value/a/${MISSING}/b/${}/c/${UNCLOSED");
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings[0].contains("MISSING"));
        assert!(warnings[1].contains("invalid environment reference"));
        assert!(warnings[2].contains("unclosed"));
    }

    #[test]
    fn config_string_fields_expand_exe_dir_and_report_unknown_vars() {
        let exe_dir = exe_dir()
            .expect("test executable directory")
            .to_string_lossy()
            .into_owned();
        let loaded = load_text(
            r#"
[adapter]
command = "${RIKKA_TUI_EXE_DIR}/acp2rsjp"
args = ["--host", "${RIKKA_TUI_EXE_DIR}/x", "${RIKKA_TUI_TEST_UNDEFINED_9F3A}"]

[ui]
theme = "${RIKKA_TUI_EXE_DIR}/theme"

[keys]
send_prompt = ["${RIKKA_TUI_EXE_DIR}"]
"#,
        );
        assert_eq!(
            loaded.config.adapter.command.as_deref(),
            Some(format!("{exe_dir}/acp2rsjp").as_str())
        );
        assert_eq!(
            loaded.config.adapter.args,
            vec![
                "--host".to_owned(),
                format!("{exe_dir}/x"),
                "${RIKKA_TUI_TEST_UNDEFINED_9F3A}".to_owned(),
            ]
        );
        assert_eq!(loaded.config.ui.theme, format!("{exe_dir}/theme"));
        assert_eq!(loaded.config.keys.get("send_prompt").unwrap(), &[exe_dir]);
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.contains("RIKKA_TUI_TEST_UNDEFINED_9F3A")),
            "{:?}",
            loaded.warnings
        );
    }

    #[cfg(feature = "media")]
    #[test]
    fn image_section_configures_geometry_and_class_budgets() {
        let loaded = load_text(
            r#"
[ui.image]
protocol = "halfblocks"
thumbnail = [64, 20]
preview_ratio = [80, 70]
preview_max = [120, 40]
cell_px = [10, 20]
frame_budget = 1048576

[ui.image.photo]
payload_limit = 524288
min_scale_percent = 25

[ui.image.mermaid]
payload_limit = 262144
min_scale_percent = 100

[ui.image.math]
payload_limit = 131072
min_scale_percent = 75
"#,
        );
        let image = &loaded.config.ui.image;
        assert_eq!(image.protocol, ImageProtocolSetting::Halfblocks);
        assert_eq!(image.thumbnail, (64, 20));
        assert_eq!(image.preview_ratio, (80, 70));
        assert_eq!(image.preview_max, (120, 40));
        assert_eq!(image.cell_px, Some((10, 20)));
        assert_eq!(image.frame_budget, 1048576);
        assert_eq!(image.photo.payload_limit, 524288);
        assert_eq!(image.photo.min_scale_percent, 25);
        assert_eq!(image.mermaid.payload_limit, 262144);
        assert_eq!(image.mermaid.min_scale_percent, 100);
        assert_eq!(image.math.payload_limit, 131072);
        assert_eq!(image.math.min_scale_percent, 75);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    }

    #[cfg(feature = "media")]
    #[test]
    fn bad_image_values_warn_and_keep_defaults() {
        let loaded = load_text(
            r#"
[ui.image]
protocol = "warp"
thumbnail = [0, 999]
frame_budget = 1

[ui.image.photo]
payload_limit = 1
min_scale_percent = 0
"#,
        );
        let image = &loaded.config.ui.image;
        let defaults = ImageConfig::default();
        assert_eq!(image.protocol, ImageProtocolSetting::Auto);
        assert_eq!(image.thumbnail, (1, 100), "越界分量收敛到边界");
        assert_eq!(
            image.photo.payload_limit, defaults.photo.payload_limit,
            "低于下限的预算必须回退默认"
        );
        assert_eq!(image.photo.min_scale_percent, 50);
        assert_eq!(
            image.frame_budget, defaults.frame_budget,
            "被拒绝的帧预算回退默认，且默认不小于任一档的单图上限"
        );
        assert_eq!(loaded.warnings.len(), 6, "{:?}", loaded.warnings);
    }

    #[cfg(feature = "media")]
    #[test]
    fn missing_class_tables_keep_their_defaults() {
        let loaded = load_text(
            r#"
[ui.image.mermaid]
payload_limit = 262144
"#,
        );
        let image = &loaded.config.ui.image;
        let defaults = ImageConfig::default();
        assert_eq!(image.photo, defaults.photo);
        assert_eq!(image.math, defaults.math);
        assert_eq!(image.mermaid.payload_limit, 262144);
        assert_eq!(
            image.mermaid.min_scale_percent,
            defaults.mermaid.min_scale_percent
        );
    }

    /// `ui.syntax` 只认 auto/off，认不得就回落并告警
    #[test]
    fn an_unknown_syntax_setting_falls_back_to_auto() {
        let loaded = load_text(
            r#"
[ui]
syntax = "rainbow"
"#,
        );
        assert_eq!(loaded.config.ui.syntax, SyntaxSetting::Auto);
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.contains("ui.syntax")),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn defaults_are_used_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = load(Some(&dir.path().join("missing.toml")));
        assert_eq!(loaded.config.ui.theme, "purple");
        #[cfg(feature = "media")]
        assert_eq!(loaded.config.ui.avatar, "portraits/rikka");
        assert_eq!(loaded.config.ui.notifications, NotificationSetting::On);
        #[cfg(feature = "vim")]
        assert!(loaded.config.ui.vim);
    }

    #[test]
    fn values_and_keys_are_loaded() {
        let loaded = load_text(
            r#"
[adapter]
command = "adapter"
args = ["--serve"]

[ui]
theme = "purple"
language = "en-US"
mouse = false
vim = false
syntax = "off"
media_mode = "graphics"
avatar = "portraits/rikka"
notifications = "on"

[inject]
rcip_brief = true
time_context = true

[keys]
send_prompt = "ctrl+enter"
scroll_up = ["up", "ctrl+k"]
"#,
        );
        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.config.adapter.command.as_deref(), Some("adapter"));
        assert_eq!(loaded.config.adapter.args, ["--serve"]);
        assert_eq!(loaded.config.ui.theme, "purple");
        assert_eq!(loaded.config.ui.language, LanguageSetting::EnUs);
        assert!(!loaded.config.ui.mouse);
        #[cfg(feature = "vim")]
        assert!(!loaded.config.ui.vim);
        #[cfg(feature = "media")]
        assert_eq!(loaded.config.ui.media_mode, MediaSetting::Graphics);
        #[cfg(feature = "media")]
        assert_eq!(loaded.config.ui.avatar, "portraits/rikka");
        assert_eq!(loaded.config.ui.notifications, NotificationSetting::On);
        assert_eq!(loaded.config.ui.syntax, SyntaxSetting::Off);
        assert!(loaded.config.inject.rcip_brief);
        assert!(loaded.config.inject.time_context);
        assert_eq!(
            loaded.config.keys.get("scroll_up").unwrap(),
            &["up".to_owned(), "ctrl+k".to_owned()]
        );
    }

    #[cfg(feature = "media")]
    #[test]
    fn avatar_must_resolve_to_a_tiers_asset() {
        assert!(validate_avatar("portraits/rikka").is_ok());
        for value in [
            "portraits/missing",
            "icons/check",
            "missing/rikka",
            "rikka",
            "",
        ] {
            assert!(validate_avatar(value).is_err(), "{value} must fail");
        }
        for value in ["portraits/missing", "icons/check"] {
            let error = validate_avatar(value).unwrap_err();
            let available = error.split_once("available: ").map_or("", |(_, rest)| rest);
            assert_eq!(available, "logo/rikka, portraits/rikka", "{error}");
        }
    }

    #[test]
    fn file_picker_size_column_is_opt_in() {
        let loaded = load_text("[ui.file_picker]\nshow_size = true\n");
        assert!(loaded.config.ui.file_picker.show_size);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);

        let loaded = load_text("[ui.file_picker]\nshow_size = \"yes\"\n");
        assert!(!loaded.config.ui.file_picker.show_size);
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);

        let dir = tempfile::tempdir().unwrap();
        let loaded = load(Some(&dir.path().join("missing.toml")));
        assert!(!loaded.config.ui.file_picker.show_size);
    }

    #[test]
    fn data_dir_prefers_xdg_and_falls_back_to_home() {
        let xdg = data_dir_with(
            None,
            Some(PathBuf::from("/xdg")),
            Some(PathBuf::from("/home")),
        );
        assert_eq!(xdg, PathBuf::from("/xdg").join("agent-tui"));
        let home = data_dir_with(None, None, Some(PathBuf::from("/home")));
        assert_eq!(
            home,
            PathBuf::from("/home").join(".config").join("agent-tui")
        );
        assert!(worktree_root().ends_with("worktrees"));
    }

    #[cfg(windows)]
    #[test]
    fn data_dir_prefers_appdata_on_windows() {
        let appdata = data_dir_with(
            Some(PathBuf::from("C:/Users/rikka/AppData/Roaming")),
            Some(PathBuf::from("/xdg")),
            Some(PathBuf::from("/home")),
        );
        assert_eq!(
            appdata,
            PathBuf::from("C:/Users/rikka/AppData/Roaming").join("agent-tui")
        );
    }

    #[test]
    fn invalid_fields_fall_back_individually() {
        let loaded = load_text(
            r#"
[ui]
theme = 7
language = "fr"
mouse = "yes"
vim = "yes"
media_mode = "video"
notifications = "sometimes"

[inject]
rcip_brief = "yes"
time_context = 1

[keys]
bad = 3
"#,
        );
        assert_eq!(loaded.config.ui.theme, "purple");
        assert_eq!(loaded.config.ui.language, LanguageSetting::Auto);
        assert!(loaded.config.ui.mouse);
        #[cfg(feature = "vim")]
        assert!(loaded.config.ui.vim);
        #[cfg(feature = "media")]
        assert_eq!(loaded.config.ui.media_mode, MediaSetting::Auto);
        assert_eq!(loaded.config.ui.notifications, NotificationSetting::On);
        assert!(!loaded.config.inject.rcip_brief);
        assert!(!loaded.config.inject.time_context);
        assert!(loaded.config.keys.is_empty());
        // 七条与特性无关；vim 与 media_mode 各自只在打开对应特性时才会被读到
        let expected =
            7 + usize::from(cfg!(feature = "media")) + usize::from(cfg!(feature = "vim"));
        assert_eq!(loaded.warnings.len(), expected);
    }

    #[test]
    fn save_preserves_comments_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "# keep me\n[adapter]\ncommand = \"adapter\"\n\n[ui]\ntheme = \"light\" # old\ncustom = 1\n",
        )
        .unwrap();
        let mut loaded = load(Some(&path));
        loaded.config.ui.theme = "purple".to_owned();
        loaded.config.ui.language = LanguageSetting::EnUs;
        #[cfg(feature = "vim")]
        {
            loaded.config.ui.vim = false;
        }
        loaded.config.inject.rcip_brief = true;
        loaded.config.inject.time_context = true;
        loaded.config.save_settings(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# keep me"));
        assert!(text.contains("command = \"adapter\""));
        assert!(text.contains("custom = 1"));
        assert!(text.contains("theme = \"purple\""));
        assert!(text.contains("language = \"en-US\""));
        #[cfg(feature = "vim")]
        assert!(text.contains("vim = false"), "{text}");
        assert!(text.contains("[inject]"), "{text}");
        assert!(text.contains("rcip_brief = true"), "{text}");
        assert!(text.contains("time_context = true"), "{text}");
        assert!(text.contains("# old"), "inline comments ride along: {text}");
    }

    #[test]
    fn sections_that_are_not_tables_warn_and_fall_back() {
        let loaded = load_text("keys = 3\n[ui]\ntheme = \"purple\"\n");
        assert_eq!(loaded.config.ui.theme, "purple");
        assert!(loaded.config.keys.is_empty());
        assert_eq!(loaded.warnings, vec!["keys must be a table; ignored"]);

        let loaded = load_text("ui = 3\n");
        assert_eq!(loaded.config, Config::default());
        assert_eq!(loaded.warnings, vec!["ui must be a table; ignored"]);
    }

    #[test]
    fn orch_section_reads_policy_fields() {
        let loaded = load_text(
            "[orch]\nrespond_approvals = true\nrespond_questions = true\nvisibility = \"all\"\noperability = \"frontend\"\nallowed_models = [\"m-1\"]\nallowed_agents = [\"a\"]\nallowed_permissions = [\"auto\"]\nmax_children = 2\n",
        );
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        let policy = loaded.config.orch.policy();
        assert!(policy.respond_approvals);
        assert!(policy.respond_questions);
        assert_eq!(policy.visibility, tui_orch::Scope::All);
        assert_eq!(policy.operability, tui_orch::Scope::Frontend);
        assert_eq!(policy.allowed_models, ["m-1"]);
        assert_eq!(policy.allowed_agents, ["a"]);
        assert_eq!(policy.allowed_permissions, ["auto"]);
        assert_eq!(policy.max_children, 2);
    }

    #[test]
    fn bad_orch_fields_fall_back_one_by_one() {
        let loaded = load_text(
            "[orch]\nrespond_approvals = \"yes\"\nrespond_questions = true\nvisibility = \"friends\"\noperability = 3\nallowed_models = \"m\"\nmax_children = -1\n",
        );
        assert!(!loaded.config.orch.respond_approvals);
        assert!(loaded.config.orch.respond_questions);
        assert_eq!(loaded.config.orch.visibility, ScopeSetting::Children);
        assert_eq!(loaded.config.orch.operability, ScopeSetting::Children);
        assert!(loaded.config.orch.allowed_models.is_empty());
        assert_eq!(loaded.config.orch.max_children, 999);
        assert_eq!(loaded.warnings.len(), 5, "{:?}", loaded.warnings);
    }

    #[test]
    fn corrupt_file_uses_defaults() {
        let loaded = load_text("[ui\n");
        assert_eq!(loaded.config, Config::default());
        assert_eq!(loaded.warnings.len(), 1);
    }

    #[test]
    fn themes_load_and_select_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "[ui]\ntheme = \"sakura\"\n").unwrap();
        let themes_dir = dir.path().join("themes");
        fs::create_dir(&themes_dir).unwrap();
        fs::write(
            themes_dir.join("sakura.json"),
            r##"{"base": "purple", "displayName": "Sakura", "colors": {"accent": "#ff9ec7"}}"##,
        )
        .unwrap();
        fs::write(themes_dir.join("bad.json"), "[]").unwrap();
        let loaded = load(Some(&path));
        let themes = load_themes(&loaded);
        assert_eq!(
            themes
                .choices
                .iter()
                .map(|choice| choice.name.as_str())
                .collect::<Vec<_>>(),
            ["purple", "light", "dark", "sakura"]
        );
        assert_eq!(themes.selected.name, "sakura");
        assert_eq!(
            themes.selected.theme.accent,
            tui_render::Color::Rgb(0xff, 0x9e, 0xc7)
        );
        assert_eq!(themes.warnings.len(), 1);
    }

    #[test]
    fn missing_selected_theme_falls_back_to_purple() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "[ui]\ntheme = \"gone\"\n").unwrap();
        let themes = load_themes(&load(Some(&path)));
        assert_eq!(themes.selected.name, "purple");
        assert_eq!(themes.warnings.len(), 1);
    }
}
