//! 语义色板、内置浅色/六花紫/深色主题与用户 JSON 主题覆盖
//!
//! 内容区会铺 `background`，因此这套配色不依赖终端自身的明暗

use std::collections::BTreeMap;

use tui_render::{Color, Gradient, Style};

/// 实心块悬停时沿明度离开页面底色一档：同色系内只挪亮度
const SOLID_HOVER_STEP: i32 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub background: Color,
    pub text: Color,
    pub muted: Color,
    pub border: Color,
    /// 浮层面板的边框：比 `border` 更紫一档，让弹窗从页面里分出来
    pub overlay_border: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub user: Color,
    pub error: Color,
    /// 信息提示：中性说明，不表示失败
    pub info: Color,
    pub warning: Color,
    /// 成功：执行完成且没有错误
    pub success: Color,
    /// 金色强调；不表示告警
    pub gold: Color,
    /// 紫渐变的起点：思考等级 `ultra` 一类需要渐变的强调
    pub violet: Color,
    /// 紫渐变的终点：与 `violet` 配对
    pub magenta: Color,
    pub surface_muted: Color,
    /// 悬停高亮底色：只提示指针所在行，不参与选中
    pub hover: Color,
    pub code_background: Color,
    pub tool_background: Color,
    /// 工具名的强调色：亮橙，与执行中的黄点分开
    pub tool: Color,
    /// 行内代码的前景：浅绿，只换字色不铺底
    pub code: Color,
    /// Markdown 无序列表的符号：天蓝
    pub bullet: Color,
    /// 标题与强调：浅棕，压过正文但不抢链接色
    pub markup: Color,
    /// 聚焦边框：浅色主题取亮绿，六花紫与深色主题取亮紫；未聚焦的边框走 `border`
    pub focus: Color,
    /// 模型请求的竖线：很亮的黄，与用户消息的紫条分开
    pub rail: Color,
    /// 语法高亮：关键字、字符串、注释、数字、类型与函数名；代码文本共用这一组
    pub syntax_keyword: Color,
    pub syntax_string: Color,
    pub syntax_comment: Color,
    pub syntax_number: Color,
    pub syntax_type: Color,
    pub syntax_function: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self::purple()
    }
}

impl Theme {
    pub const fn light() -> Self {
        Self {
            background: Color::Rgb(250, 251, 253),
            text: Color::Rgb(28, 33, 40),
            muted: Color::Rgb(108, 117, 129),
            border: Color::Rgb(208, 213, 220),
            overlay_border: Color::Rgb(214, 202, 232),
            accent: Color::Rgb(31, 122, 92),
            accent_soft: Color::Rgb(232, 243, 239),
            user: Color::Rgb(31, 95, 168),
            error: Color::Rgb(178, 42, 42),
            info: Color::Rgb(37, 99, 190),
            warning: Color::Rgb(154, 91, 0),
            success: Color::Rgb(31, 122, 92),
            gold: Color::Rgb(167, 122, 21),
            violet: Color::Rgb(126, 34, 206),
            magenta: Color::Rgb(192, 38, 211),
            surface_muted: Color::Rgb(244, 246, 249),
            hover: Color::Rgb(234, 238, 243),
            code_background: Color::Rgb(242, 244, 247),
            tool_background: Color::Rgb(247, 248, 250),
            tool: Color::Rgb(194, 86, 13),
            code: Color::Rgb(59, 122, 50),
            bullet: Color::Rgb(23, 112, 154),
            markup: Color::Rgb(150, 97, 58),
            focus: Color::Rgb(31, 122, 92),
            rail: Color::Rgb(138, 105, 0),
            syntax_keyword: Color::Rgb(126, 34, 206),
            syntax_string: Color::Rgb(46, 125, 50),
            syntax_comment: Color::Rgb(95, 107, 122),
            syntax_number: Color::Rgb(179, 89, 0),
            syntax_type: Color::Rgb(14, 116, 144),
            syntax_function: Color::Rgb(161, 98, 7),
        }
    }

    /// 六花紫：深紫背景，强调色用亮灰，不带绿色
    pub const fn purple() -> Self {
        Self {
            background: Color::Rgb(27, 24, 36),
            text: Color::Rgb(233, 229, 243),
            muted: Color::Rgb(198, 193, 212),
            border: Color::Rgb(84, 78, 107),
            overlay_border: Color::Rgb(88, 76, 116),
            accent: Color::Rgb(224, 221, 234),
            accent_soft: Color::Rgb(44, 40, 57),
            user: Color::Rgb(183, 156, 232),
            error: Color::Rgb(236, 106, 124),
            info: Color::Rgb(156, 179, 232),
            warning: Color::Rgb(226, 166, 94),
            success: Color::Rgb(143, 203, 155),
            gold: Color::Rgb(233, 190, 98),
            violet: Color::Rgb(192, 132, 252),
            magenta: Color::Rgb(232, 121, 249),
            surface_muted: Color::Rgb(38, 34, 50),
            hover: Color::Rgb(41, 37, 53),
            code_background: Color::Rgb(24, 21, 31),
            tool_background: Color::Rgb(38, 34, 50),
            tool: Color::Rgb(255, 140, 66),
            code: Color::Rgb(158, 206, 106),
            bullet: Color::Rgb(125, 207, 255),
            markup: Color::Rgb(216, 169, 126),
            focus: Color::Rgb(220, 200, 251),
            rail: Color::Rgb(255, 228, 92),
            syntax_keyword: Color::Rgb(199, 146, 234),
            syntax_string: Color::Rgb(181, 214, 154),
            syntax_comment: Color::Rgb(138, 134, 154),
            syntax_number: Color::Rgb(232, 180, 115),
            syntax_type: Color::Rgb(125, 196, 224),
            syntax_function: Color::Rgb(156, 220, 254),
        }
    }

    /// 深色：近黑底、近白正文，强调色用亮紫；底色取 `#0C0C0C`，与 Windows Terminal 默认底色一致，窗口留白不会露色差
    pub const fn dark() -> Self {
        Self {
            background: Color::Rgb(12, 12, 12),
            text: Color::Rgb(244, 244, 244),
            muted: Color::Rgb(166, 172, 179),
            border: Color::Rgb(63, 68, 75),
            overlay_border: Color::Rgb(62, 48, 86),
            accent: Color::Rgb(216, 180, 254),
            accent_soft: Color::Rgb(42, 31, 56),
            user: Color::Rgb(138, 180, 248),
            error: Color::Rgb(255, 123, 114),
            info: Color::Rgb(121, 192, 255),
            warning: Color::Rgb(227, 179, 65),
            success: Color::Rgb(126, 231, 135),
            gold: Color::Rgb(227, 196, 106),
            violet: Color::Rgb(210, 168, 255),
            magenta: Color::Rgb(255, 158, 230),
            surface_muted: Color::Rgb(15, 17, 21),
            hover: Color::Rgb(26, 29, 34),
            code_background: Color::Rgb(13, 15, 19),
            tool_background: Color::Rgb(16, 18, 22),
            tool: Color::Rgb(255, 158, 100),
            code: Color::Rgb(158, 214, 140),
            bullet: Color::Rgb(125, 207, 255),
            markup: Color::Rgb(241, 198, 157),
            focus: Color::Rgb(233, 213, 255),
            rail: Color::Rgb(255, 228, 92),
            syntax_keyword: Color::Rgb(199, 146, 234),
            syntax_string: Color::Rgb(183, 217, 160),
            syntax_comment: Color::Rgb(110, 118, 129),
            syntax_number: Color::Rgb(229, 192, 123),
            syntax_type: Color::Rgb(86, 182, 194),
            syntax_function: Color::Rgb(156, 220, 254),
        }
    }

    /// 逐键应用自定义主题；未知键与非法颜色只告警，不影响其余覆盖
    ///
    /// `background` 先应用：`#rrggbbaa` 的 alpha 要合成到最终背景上，
    /// 不能跟着键名的字母序走
    pub fn apply_overrides(&self, colors: &BTreeMap<String, String>) -> (Self, Vec<String>) {
        let mut theme = *self;
        let mut warnings = Vec::new();
        if let Some(background) = colors.get("background") {
            apply_override(&mut theme, "background", background, &mut warnings);
        }
        for (key, value) in colors {
            if key != "background" {
                apply_override(&mut theme, key, value, &mut warnings);
            }
        }
        (theme, warnings)
    }

    pub const fn surface(self) -> Style {
        Style::new().bg(self.background)
    }

    pub const fn body(self) -> Style {
        Style::new().fg(self.text)
    }

    pub const fn dim(self) -> Style {
        Style::new().fg(self.muted)
    }

    /// 非焦点列的装饰文字：比 `dim` 再退一档，正文不跟着降
    pub const fn faint(self) -> Style {
        Style::new().fg(self.muted).dim()
    }

    pub const fn border(self) -> Style {
        Style::new().fg(self.border)
    }

    /// 浮层面板的边框与分隔线
    pub const fn overlay_border(self) -> Style {
        Style::new().fg(self.overlay_border)
    }

    pub const fn accent_soft(self) -> Style {
        Style::new().bg(self.accent_soft)
    }

    pub const fn surface_muted(self) -> Style {
        Style::new().bg(self.surface_muted)
    }

    pub const fn hover(self) -> Style {
        Style::new().bg(self.hover)
    }

    /// 实心块悬停时的底色：同色系内提亮/压暗一档，亮于页面底色的提亮、
    /// 暗于底色的压暗。非 RGB 颜色没有色值可推，原样返回
    pub fn solid_hover(self, fill: Color) -> Color {
        let (Color::Rgb(r, g, b), Color::Rgb(br, bg, bb)) = (fill, self.background) else {
            return fill;
        };
        let luma =
            |r: u8, g: u8, b: u8| u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114;
        let target = if luma(r, g, b) >= luma(br, bg, bb) {
            255
        } else {
            0
        };
        let step = |channel: u8| -> u8 {
            let channel = i32::from(channel);
            (channel + (target - channel) * SOLID_HOVER_STEP / 100) as u8
        };
        Color::Rgb(step(r), step(g), step(b))
    }

    pub const fn accent(self) -> Style {
        Style::new().fg(self.accent)
    }

    pub const fn accent_bold(self) -> Style {
        Style::new().fg(self.accent).bold()
    }

    pub const fn user(self) -> Style {
        Style::new().fg(self.user).bold()
    }

    pub const fn error(self) -> Style {
        Style::new().fg(self.error)
    }

    pub const fn info(self) -> Style {
        Style::new().fg(self.info)
    }

    pub const fn warning(self) -> Style {
        Style::new().fg(self.warning)
    }

    pub const fn success(self) -> Style {
        Style::new().fg(self.success)
    }

    pub const fn gold(self) -> Style {
        Style::new().fg(self.gold)
    }

    /// 工具名的强调前景；卡片底色另走 `tool_background`
    pub const fn tool(self) -> Style {
        Style::new().fg(self.tool)
    }

    pub const fn code(self) -> Style {
        Style::new().fg(self.code)
    }

    pub const fn bullet(self) -> Style {
        Style::new().fg(self.bullet)
    }

    pub const fn markup(self) -> Style {
        Style::new().fg(self.markup)
    }

    /// 聚焦边框前景；边框字符本身由调用方决定
    pub const fn focus(self) -> Style {
        Style::new().fg(self.focus)
    }

    /// 模型请求竖线的前景
    pub const fn rail(self) -> Style {
        Style::new().fg(self.rail)
    }

    /// 语法高亮的六类前景；词法只认 token 类，具体色值全在这里
    pub const fn syntax_keyword(self) -> Style {
        Style::new().fg(self.syntax_keyword)
    }

    pub const fn syntax_string(self) -> Style {
        Style::new().fg(self.syntax_string)
    }

    pub const fn syntax_comment(self) -> Style {
        Style::new().fg(self.syntax_comment)
    }

    pub const fn syntax_number(self) -> Style {
        Style::new().fg(self.syntax_number)
    }

    pub const fn syntax_type(self) -> Style {
        Style::new().fg(self.syntax_type)
    }

    pub const fn syntax_function(self) -> Style {
        Style::new().fg(self.syntax_function)
    }

    /// 紫渐变前景：从 `violet` 过渡到 `magenta`，用于需要渐变强调的短标签
    pub const fn violet_gradient(self) -> Style {
        Style::new().gradient(Gradient::new(self.violet, self.magenta))
    }

    pub const fn selection(self) -> Style {
        Style::new().reverse()
    }
}

/// 应用单个颜色覆盖；非法颜色与未知键只告警
fn apply_override(theme: &mut Theme, key: &str, value: &str, warnings: &mut Vec<String>) {
    let color = match parse_color(value, theme.background) {
        Ok(color) => color,
        Err(error) => {
            warnings.push(format!("theme color `{key}`: {error}; ignored"));
            return;
        }
    };
    match key {
        "background" => theme.background = color,
        "text" => theme.text = color,
        "muted" => theme.muted = color,
        "border" => theme.border = color,
        "overlay_border" => theme.overlay_border = color,
        "accent" => theme.accent = color,
        "accent_soft" => theme.accent_soft = color,
        "user" => theme.user = color,
        "error" => theme.error = color,
        "info" => theme.info = color,
        "warning" => theme.warning = color,
        "success" => theme.success = color,
        "gold" => theme.gold = color,
        "violet" => theme.violet = color,
        "magenta" => theme.magenta = color,
        "surface_muted" => theme.surface_muted = color,
        "hover" => theme.hover = color,
        "code_background" => theme.code_background = color,
        "tool_background" => theme.tool_background = color,
        "tool" => theme.tool = color,
        "code" => theme.code = color,
        "bullet" => theme.bullet = color,
        "markup" => theme.markup = color,
        "focus" => theme.focus = color,
        "rail" => theme.rail = color,
        "syntax_keyword" => theme.syntax_keyword = color,
        "syntax_string" => theme.syntax_string = color,
        "syntax_comment" => theme.syntax_comment = color,
        "syntax_number" => theme.syntax_number = color,
        "syntax_type" => theme.syntax_type = color,
        "syntax_function" => theme.syntax_function = color,
        other => warnings.push(format!("unknown theme color `{other}`; ignored")),
    }
}

/// 设置屏与主题选择器共用的条目；内置主题的 `display_name` 为 `None`，由 i18n 提供
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeChoice {
    pub name: String,
    pub display_name: Option<String>,
    pub theme: Theme,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThemeBase {
    Light,
    Purple,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFile {
    pub name: Option<String>,
    pub display_name: Option<String>,
    base: ThemeBase,
    colors: BTreeMap<String, String>,
    warnings: Vec<String>,
}

impl ThemeFile {
    pub fn resolve(&self) -> (Theme, Vec<String>) {
        let base = match self.base {
            ThemeBase::Light => Theme::light(),
            ThemeBase::Purple => Theme::purple(),
            ThemeBase::Dark => Theme::dark(),
        };
        let (theme, mut warnings) = base.apply_overrides(&self.colors);
        warnings.extend(self.warnings.iter().cloned());
        (theme, warnings)
    }
}

pub fn parse_theme_file(text: &str) -> Result<ThemeFile, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("invalid JSON: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "theme must be a JSON object".to_owned())?;
    let mut warnings = Vec::new();
    let name = optional_string(object, "name", &mut warnings);
    let display_name = optional_string(object, "displayName", &mut warnings);
    let base = match object.get("base").and_then(serde_json::Value::as_str) {
        Some("light") => ThemeBase::Light,
        Some("purple") => ThemeBase::Purple,
        Some("dark") => ThemeBase::Dark,
        Some(other) => {
            return Err(format!(
                "theme.base `{other}` must be light, purple or dark"
            ));
        }
        None => return Err("theme.base is required".to_owned()),
    };
    let colors = match object.get("colors") {
        None => BTreeMap::new(),
        Some(serde_json::Value::Object(colors)) => {
            let mut out = BTreeMap::new();
            for (key, value) in colors {
                match value.as_str() {
                    Some(value) => {
                        out.insert(key.clone(), value.to_owned());
                    }
                    None => warnings.push(format!("theme color `{key}` must be a string; ignored")),
                }
            }
            out
        }
        Some(_) => return Err("theme.colors must be an object".to_owned()),
    };
    Ok(ThemeFile {
        name,
        display_name,
        base,
        colors,
        warnings,
    })
}

fn optional_string(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    warnings: &mut Vec<String>,
) -> Option<String> {
    let value = object.get(key)?;
    match value.as_str() {
        Some(value) => Some(value.to_owned()),
        None => {
            warnings.push(format!("theme.{key} must be a string; ignored"));
            None
        }
    }
}

fn parse_color(text: &str, background: Color) -> Result<Color, String> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        return parse_hex(hex, background);
    }
    if let Some(inner) = text
        .strip_prefix("rgb(")
        .and_then(|value| value.strip_suffix(')'))
    {
        let parts = inner.split(',').map(str::trim).collect::<Vec<_>>();
        if parts.len() != 3 {
            return Err(format!("`{text}` must be rgb(r,g,b)"));
        }
        let mut values = [0u8; 3];
        for (slot, part) in values.iter_mut().zip(parts) {
            *slot = part
                .parse::<u8>()
                .map_err(|_| format!("`{text}` has a channel outside 0..=255"))?;
        }
        return Ok(Color::Rgb(values[0], values[1], values[2]));
    }
    if let Some(name) = text.strip_prefix("ansi:") {
        return Ok(match name {
            "black" => Color::Black,
            "blackBright" => Color::DarkGray,
            "red" | "redBright" => Color::Red,
            "green" | "greenBright" => Color::Green,
            "yellow" | "yellowBright" => Color::Yellow,
            "blue" | "blueBright" => Color::Blue,
            "magenta" | "magentaBright" => Color::Magenta,
            "cyan" | "cyanBright" => Color::Cyan,
            "white" | "whiteBright" => Color::White,
            other => return Err(format!("unknown ANSI color `{other}`")),
        });
    }
    Err(format!("unsupported color `{text}`"))
}

fn parse_hex(hex: &str, background: Color) -> Result<Color, String> {
    let digits = hex.len();
    if !hex.chars().all(|character| character.is_ascii_hexdigit()) {
        return Err(format!("`#{hex}` is not hexadecimal"));
    }
    let channel = |slice: &str| {
        u8::from_str_radix(slice, 16).map_err(|_| format!("`#{hex}` has an invalid channel"))
    };
    match digits {
        3 => {
            let mut values = [0u8; 3];
            for (slot, character) in values.iter_mut().zip(hex.chars()) {
                let value = character.to_digit(16).unwrap_or(0) as u8;
                *slot = value * 17;
            }
            Ok(Color::Rgb(values[0], values[1], values[2]))
        }
        6 => Ok(Color::Rgb(
            channel(&hex[0..2])?,
            channel(&hex[2..4])?,
            channel(&hex[4..6])?,
        )),
        8 => {
            let alpha = channel(&hex[6..8])?;
            let foreground = [
                channel(&hex[0..2])?,
                channel(&hex[2..4])?,
                channel(&hex[4..6])?,
            ];
            if let Some(background) = color_rgb(background) {
                let blend = |fg: u8, bg: u8| {
                    ((u16::from(fg) * u16::from(alpha)
                        + u16::from(bg) * (255 - u16::from(alpha))
                        + 127)
                        / 255) as u8
                };
                Ok(Color::Rgb(
                    blend(foreground[0], background[0]),
                    blend(foreground[1], background[1]),
                    blend(foreground[2], background[2]),
                ))
            } else {
                Ok(Color::Rgb(foreground[0], foreground[1], foreground[2]))
            }
        }
        _ => Err(format!("`#{hex}` must have 3, 6 or 8 digits")),
    }
}

const ANSI_RGB: [[u8; 3]; 16] = [
    [0, 0, 0],
    [205, 0, 0],
    [0, 205, 0],
    [205, 205, 0],
    [0, 0, 238],
    [205, 0, 205],
    [0, 205, 205],
    [229, 229, 229],
    [127, 127, 127],
    [255, 0, 0],
    [0, 255, 0],
    [255, 255, 0],
    [92, 92, 255],
    [255, 0, 255],
    [0, 255, 255],
    [255, 255, 255],
];

const fn color_rgb(color: Color) -> Option<[u8; 3]> {
    match color {
        Color::Reset => None,
        Color::Black => Some([0, 0, 0]),
        Color::DarkGray => Some([128, 128, 128]),
        Color::Red => Some([205, 49, 49]),
        Color::Green => Some([13, 188, 121]),
        Color::Yellow => Some([229, 229, 16]),
        Color::Blue => Some([36, 114, 200]),
        Color::Magenta => Some([188, 63, 188]),
        Color::Cyan => Some([17, 168, 205]),
        Color::White => Some([229, 229, 229]),
        Color::Ansi(index @ 0..=15) => Some(ANSI_RGB[index as usize]),
        Color::Ansi(_) => None,
        Color::Rgb(red, green, blue) => Some([red, green, blue]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_themes_are_distinct() {
        assert_ne!(Theme::light(), Theme::purple());
        assert_ne!(Theme::light(), Theme::dark());
        assert_ne!(Theme::purple(), Theme::dark());
        assert_eq!(Theme::default(), Theme::purple());
    }

    #[test]
    fn dark_keeps_text_readable_on_its_background() {
        let theme = Theme::dark();
        let luminance = |color: Color| match color {
            Color::Rgb(red, green, blue) => {
                (u32::from(red) * 299 + u32::from(green) * 587 + u32::from(blue) * 114) / 1000
            }
            _ => 0,
        };
        assert_eq!(theme.background, Color::Rgb(0x0c, 0x0c, 0x0c));
        // 正文与次要文字都要亮过一半，近黑底上不能灰成一片
        assert!(luminance(theme.text) > 200);
        assert!(luminance(theme.muted) > 128);
        // 卡片底色要能从近黑底里分辨出来，又不能亮到抢正文
        assert!(luminance(theme.surface_muted) > luminance(theme.background));
        assert!(luminance(theme.surface_muted) < luminance(theme.border));
    }

    #[test]
    fn solid_hover_moves_the_fill_away_from_the_page_background() {
        let luminance = |color: Color| match color {
            Color::Rgb(red, green, blue) => {
                (u32::from(red) * 299 + u32::from(green) * 587 + u32::from(blue) * 114) / 1000
            }
            _ => 0,
        };
        // 浅色底上的深色块：悬停压暗一档
        let light = Theme::light();
        let lifted = light.solid_hover(light.warning);
        assert!(luminance(lifted) < luminance(light.warning));
        // 深色底上的亮色块：悬停提亮一档
        let dark = Theme::dark();
        let lifted = dark.solid_hover(dark.accent);
        assert!(luminance(lifted) > luminance(dark.accent));
        // 非 RGB 没有色值可推，原样返回
        assert_eq!(Theme::dark().solid_hover(Color::Ansi(3)), Color::Ansi(3));
    }

    #[test]
    fn theme_file_overlays_its_base() {
        let file = parse_theme_file(
            r##"{
                "name": "sakura",
                "displayName": "Sakura",
                "base": "purple",
                "colors": { "accent": "#FF9EC7", "info": "#123456", "unknown": "#fff" }
            }"##,
        )
        .unwrap();
        assert_eq!(file.name.as_deref(), Some("sakura"));
        assert_eq!(file.display_name.as_deref(), Some("Sakura"));
        let (theme, warnings) = file.resolve();
        assert_eq!(theme.accent, Color::Rgb(0xff, 0x9e, 0xc7));
        assert_eq!(theme.info, Color::Rgb(0x12, 0x34, 0x56));
        assert_eq!(theme.background, Theme::purple().background);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn theme_file_requires_a_valid_base() {
        assert!(parse_theme_file(r#"{"colors": {}}"#).is_err());
        assert!(parse_theme_file(r#"{"base": "midnight"}"#).is_err());
        assert!(parse_theme_file(r#"{"base": "system"}"#).is_err());
        assert!(parse_theme_file("[]").is_err());
        assert!(parse_theme_file("{").is_err());
    }

    #[test]
    fn theme_file_can_overlay_the_dark_base() {
        let file =
            parse_theme_file(r##"{"base": "dark", "colors": {"accent": "#88CCFF"}}"##).unwrap();
        let (theme, warnings) = file.resolve();
        assert!(warnings.is_empty());
        assert_eq!(theme.accent, Color::Rgb(0x88, 0xcc, 0xff));
        assert_eq!(theme.background, Theme::dark().background);
    }

    #[test]
    fn hover_color_can_be_overridden() {
        let file = parse_theme_file(r##"{"base":"light","colors":{"hover":"#112233"}}"##).unwrap();
        let (theme, warnings) = file.resolve();
        assert!(warnings.is_empty());
        assert_eq!(theme.hover, Color::Rgb(0x11, 0x22, 0x33));
        assert_ne!(theme.hover, Theme::light().accent_soft);
    }

    #[test]
    fn tool_color_can_be_overridden() {
        let file = parse_theme_file(r##"{"base":"purple","colors":{"tool":"#ff8800"}}"##).unwrap();
        let (theme, warnings) = file.resolve();
        assert!(warnings.is_empty());
        assert_eq!(theme.tool, Color::Rgb(0xff, 0x88, 0x00));
    }

    #[test]
    fn markdown_colors_can_be_overridden() {
        let file = parse_theme_file(
            r##"{"base":"purple","colors":{"code":"#112233","bullet":"#445566","markup":"#778899"}}"##,
        )
        .unwrap();
        let (theme, warnings) = file.resolve();
        assert!(warnings.is_empty());
        assert_eq!(theme.code, Color::Rgb(0x11, 0x22, 0x33));
        assert_eq!(theme.bullet, Color::Rgb(0x44, 0x55, 0x66));
        assert_eq!(theme.markup, Color::Rgb(0x77, 0x88, 0x99));
    }

    #[test]
    fn focus_color_can_be_overridden() {
        let file = parse_theme_file(r##"{"base":"purple","colors":{"focus":"#9988cc"}}"##).unwrap();
        let (theme, warnings) = file.resolve();
        assert!(warnings.is_empty());
        assert_eq!(theme.focus, Color::Rgb(0x99, 0x88, 0xcc));
    }

    #[test]
    fn rail_color_can_be_overridden() {
        let file = parse_theme_file(r##"{"base":"purple","colors":{"rail":"#ffee00"}}"##).unwrap();
        let (theme, warnings) = file.resolve();
        assert!(warnings.is_empty());
        assert_eq!(theme.rail, Color::Rgb(0xff, 0xee, 0x00));
    }

    /// 六条语法色三套主题各自成组：互不相同、不与正文或底色重合、注释沉在次要文字之下
    #[test]
    fn syntax_colors_are_distinct_and_comments_sink_below_the_muted_gray() {
        let luminance = |color: Color| match color {
            Color::Rgb(red, green, blue) => {
                (u32::from(red) * 299 + u32::from(green) * 587 + u32::from(blue) * 114) / 1000
            }
            _ => 0,
        };
        for theme in [Theme::light(), Theme::purple(), Theme::dark()] {
            let palette = [
                theme.syntax_keyword,
                theme.syntax_string,
                theme.syntax_comment,
                theme.syntax_number,
                theme.syntax_type,
                theme.syntax_function,
            ];
            for (index, color) in palette.iter().enumerate() {
                assert_ne!(*color, theme.text, "语法色不能等于正文");
                assert_ne!(*color, theme.background, "语法色不能等于底色");
                assert!(
                    !palette[..index].contains(color),
                    "同一主题里语法色不能重复：{color:?}"
                );
            }
            assert!(
                luminance(theme.syntax_comment) < luminance(theme.muted),
                "注释要比次要文字更沉"
            );
            assert_ne!(theme.syntax_function, theme.tool, "函数名不与工具名撞色");
        }
    }

    #[test]
    fn syntax_colors_can_be_overridden() {
        let file = parse_theme_file(
            r##"{"base":"dark","colors":{"syntax_keyword":"#112233","syntax_comment":"#445566"}}"##,
        )
        .unwrap();
        let (theme, warnings) = file.resolve();
        assert!(warnings.is_empty());
        assert_eq!(theme.syntax_keyword, Color::Rgb(0x11, 0x22, 0x33));
        assert_eq!(theme.syntax_comment, Color::Rgb(0x44, 0x55, 0x66));
        assert_eq!(theme.syntax_string, Theme::dark().syntax_string);
    }

    #[test]
    fn invalid_colors_are_skipped() {
        let file =
            parse_theme_file(r##"{"base": "light", "colors": {"accent": "nope", "text": 7}}"##)
                .unwrap();
        let (theme, warnings) = file.resolve();
        assert_eq!(theme.accent, Theme::light().accent);
        assert_eq!(theme.text, Theme::light().text);
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn alpha_colors_composite_against_the_overridden_background() {
        let file = parse_theme_file(
            r##"{"base": "light", "colors": {
                "background": "#000000",
                "accent": "#ffffff00",
                "text": "#ffffff80"
            }}"##,
        )
        .unwrap();
        let (theme, warnings) = file.resolve();
        assert!(warnings.is_empty());
        assert_eq!(theme.background, Color::Rgb(0, 0, 0));
        assert_eq!(theme.accent, Color::Rgb(0, 0, 0));
        assert_eq!(theme.text, Color::Rgb(128, 128, 128));
    }

    #[test]
    fn color_forms_parse() {
        assert_eq!(
            parse_color("#abc", Theme::light().background).unwrap(),
            Color::Rgb(0xaa, 0xbb, 0xcc)
        );
        assert_eq!(
            parse_color("rgb(1, 2, 3)", Theme::light().background).unwrap(),
            Color::Rgb(1, 2, 3)
        );
        assert_eq!(
            parse_color("ansi:blackBright", Theme::light().background).unwrap(),
            Color::DarkGray
        );
        assert_eq!(
            parse_color("#ffffff00", Theme::light().background).unwrap(),
            Theme::light().background
        );
        assert!(parse_color("ansi256(1)", Theme::light().background).is_err());
    }
}
