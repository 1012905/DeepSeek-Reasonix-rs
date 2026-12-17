//! 终端颜色、叠加样式与单元格

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    Reset,
    Black,
    DarkGray,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    /// 终端调色板索引；0-15 走主题的 ANSI 16 色
    Ansi(u8),
    Rgb(u8, u8, u8),
}

/// 水平前景渐变：沿文字排布方向从 `from` 过渡到 `to`
///
/// 渐变在写单元格时逐列解析成具体前景色，终端只看到每格自己的颜色
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Gradient {
    pub from: Color,
    pub to: Color,
}

impl Gradient {
    pub const fn new(from: Color, to: Color) -> Self {
        Self { from, to }
    }

    /// 整段共 `columns` 列时第 `column` 列的颜色
    ///
    /// 只有两端都是 RGB 才能插值；其余颜色原样返回 `from`
    pub fn color_at(self, column: u16, columns: u16) -> Color {
        let (Color::Rgb(r0, g0, b0), Color::Rgb(r1, g1, b1)) = (self.from, self.to) else {
            return self.from;
        };
        let last = columns.saturating_sub(1);
        if last == 0 {
            return self.from;
        }
        let column = column.min(last);
        let mix = |from: u8, to: u8| {
            let weight_from = u32::from(last - column);
            let weight_to = u32::from(column);
            let total = u32::from(last);
            ((u32::from(from) * weight_from + u32::from(to) * weight_to + total / 2) / total) as u8
        };
        Color::Rgb(mix(r0, r1), mix(g0, g1), mix(b0, b1))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: Option<Color>,
    /// 水平渐变前景：逐列覆盖 `fg`；写单元格时解析，格子只留具体颜色
    pub gradient: Option<Gradient>,
    pub bg: Option<Color>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    /// 下划线单独染色；`None` 时跟随前景
    pub underline_color: Option<Color>,
    pub reverse: bool,
}

impl Style {
    pub const fn new() -> Self {
        Self {
            fg: None,
            gradient: None,
            bg: None,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            underline_color: None,
            reverse: false,
        }
    }

    /// 设置实色前景；它会取代之前设置的渐变
    pub const fn fg(mut self, color: Color) -> Self {
        self.fg = Some(color);
        self.gradient = None;
        self
    }

    /// 设置水平渐变前景：绘制时按列插值，覆盖实色前景
    pub const fn gradient(mut self, gradient: Gradient) -> Self {
        self.gradient = Some(gradient);
        self
    }

    pub const fn bg(mut self, color: Color) -> Self {
        self.bg = Some(color);
        self
    }

    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub const fn dim(mut self) -> Self {
        self.dim = true;
        self
    }

    pub const fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub const fn underline(mut self) -> Self {
        self.underline = true;
        self
    }

    /// 下划线单独染色：文字可以仍走次要色，线本身用强调色
    pub const fn underline_color(mut self, color: Color) -> Self {
        self.underline_color = Some(color);
        self
    }

    pub const fn reverse(mut self) -> Self {
        self.reverse = true;
        self
    }

    /// Layers this style over `base`: unset colors inherit and modifiers
    /// accumulate. Glyph writes use this so text keeps the background of the
    /// cell it lands on.
    pub const fn over(self, base: Self) -> Self {
        Self {
            fg: match self.fg {
                Some(color) => Some(color),
                None => base.fg,
            },
            gradient: match self.gradient {
                Some(gradient) => Some(gradient),
                None => base.gradient,
            },
            bg: match self.bg {
                Some(color) => Some(color),
                None => base.bg,
            },
            bold: self.bold || base.bold,
            dim: self.dim || base.dim,
            italic: self.italic || base.italic,
            underline: self.underline || base.underline,
            underline_color: match self.underline_color {
                Some(color) => Some(color),
                None => base.underline_color,
            },
            reverse: self.reverse || base.reverse,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cell {
    pub symbol: String,
    pub style: Style,
    /// True when this cell is the right half of a wide glyph.
    pub continuation: bool,
}
