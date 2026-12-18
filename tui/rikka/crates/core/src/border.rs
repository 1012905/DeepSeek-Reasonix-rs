//! 边框字符集：只描述字形，不描述树

use crate::style::{Color, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderSet {
    Single,
    Double,
    Rounded,
    /// 虚线框：占位与"不可用"提示用，与实线框区分开
    Dashed,
    Ascii,
}

impl BorderSet {
    pub const fn corners(self) -> (char, char, char, char) {
        match self {
            Self::Single | Self::Dashed => ('┌', '┐', '└', '┘'),
            Self::Double => ('╔', '╗', '╚', '╝'),
            Self::Rounded => ('╭', '╮', '╰', '╯'),
            Self::Ascii => ('+', '+', '+', '+'),
        }
    }

    pub const fn horizontal(self) -> char {
        match self {
            Self::Single | Self::Rounded => '─',
            Self::Double => '═',
            Self::Dashed => '┄',
            Self::Ascii => '-',
        }
    }

    pub const fn vertical(self) -> char {
        match self {
            Self::Single | Self::Rounded => '│',
            Self::Double => '║',
            Self::Dashed => '┆',
            Self::Ascii => '|',
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Border {
    pub set: BorderSet,
    pub style: Style,
}

impl Border {
    pub const fn new(set: BorderSet) -> Self {
        Self {
            set,
            style: Style {
                fg: Some(Color::DarkGray),
                gradient: None,
                bg: None,
                bold: false,
                dim: false,
                italic: false,
                underline: false,
                underline_color: None,
                reverse: false,
            },
        }
    }

    pub const fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }
}
