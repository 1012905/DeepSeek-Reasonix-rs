//! 主题的领域扩展：状态色调、模型名与思考等级是前端的概念，组件层只认语义色
//!
//! `rikka_tui::Theme` 的语义色不随产品变；这里只做 `StatusTone` /
//! 模型名 / 思考等级 → 语义色的映射

use rikka_tui::Theme;
use tui_model::StatusTone;
use tui_render::Style;

/// 模型名的显示色：信息蓝，与 agent 的强调色分开
pub(crate) const fn model_style(theme: Theme) -> Style {
    theme.info()
}

/// 思考等级的显示色：档位越高越醒目，`ultra` 用紫渐变
pub(crate) fn effort_style(theme: Theme, effort: &str) -> Style {
    match effort.to_ascii_lowercase().as_str() {
        "none" => theme.dim(),
        "minimal" | "low" => theme.success(),
        "medium" => theme.info(),
        "high" => theme.warning(),
        "xhigh" => theme.error(),
        "max" => theme.gold(),
        "ultra" => theme.violet_gradient(),
        // 适配器自带的其它档位没有约定，沿用金色强调
        _ => theme.gold(),
    }
}

/// 状态字段的色调；`StatusTone` 只在这里映射成颜色
pub(crate) const fn tone(theme: Theme, tone: StatusTone) -> Style {
    match tone {
        StatusTone::Dim => theme.dim(),
        StatusTone::Normal => theme.body(),
        StatusTone::Accent | StatusTone::Success => theme.accent(),
        StatusTone::Warning => theme.warning(),
        StatusTone::Error => theme.error(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_render::Gradient;

    #[test]
    fn thinking_levels_step_through_the_palette() {
        let theme = Theme::default();
        let solid = [
            ("none", theme.muted),
            ("minimal", theme.success),
            ("low", theme.success),
            ("medium", theme.info),
            ("high", theme.warning),
            ("xhigh", theme.error),
            ("max", theme.gold),
        ];
        for (effort, color) in solid {
            assert_eq!(effort_style(theme, effort).fg, Some(color), "{effort}");
        }
        assert_eq!(
            effort_style(theme, "ultra").gradient,
            Some(Gradient::new(theme.violet, theme.magenta))
        );
    }
}
