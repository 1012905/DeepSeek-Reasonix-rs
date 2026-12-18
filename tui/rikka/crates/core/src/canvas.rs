//! 单元格画布：字形写入、宽字符处理与裁剪

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::geometry::Rect;
use crate::style::{Cell, Style};

#[derive(Debug, Clone)]
pub struct Canvas {
    width: u16,
    height: u16,
    cells: Vec<Cell>,
}

impl Canvas {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            cells: vec![Cell::default(); usize::from(width) * usize::from(height)],
        }
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    pub fn rect(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    pub fn clear(&mut self, style: Style) {
        for cell in &mut self.cells {
            *cell = Cell {
                symbol: String::new(),
                style,
                continuation: false,
            };
        }
    }

    /// Layers `style` over existing cells without touching glyphs. Used for
    /// post-paint overlays such as text selection.
    pub fn patch_style(&mut self, rect: Rect, style: Style) {
        let rect = rect.intersect(self.rect());
        if rect.is_empty() {
            return;
        }
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                if let Some(cell) = self.get_mut(x, y) {
                    cell.style = style.over(cell.style);
                }
            }
        }
    }

    /// Fills the rectangle with backgrounds; glyphs are replaced by blanks.
    pub fn fill(&mut self, rect: Rect, style: Style) {
        let rect = rect.intersect(self.rect());
        if rect.is_empty() {
            return;
        }
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                self.clear_glyph(x, y);
                if let Some(cell) = self.get_mut(x, y) {
                    cell.symbol.clear();
                    cell.style = style;
                    cell.continuation = false;
                }
            }
        }
    }

    pub fn get(&self, x: u16, y: u16) -> Option<&Cell> {
        self.index(x, y).and_then(|index| self.cells.get(index))
    }

    pub fn get_mut(&mut self, x: u16, y: u16) -> Option<&mut Cell> {
        self.index(x, y).and_then(|index| self.cells.get_mut(index))
    }

    fn index(&self, x: u16, y: u16) -> Option<usize> {
        if x >= self.width || y >= self.height {
            None
        } else {
            Some(usize::from(y) * usize::from(self.width) + usize::from(x))
        }
    }

    /// Writes a string as terminal cells, clipped to the canvas.
    pub fn put_str(&mut self, x: u16, y: u16, text: &str, style: Style) {
        let clip = self.rect();
        self.put_str_in(x, y, text, style, clip);
    }

    /// Writes a string clipped to `clip`; wide glyphs that cross the clip edge
    /// are skipped as a whole. The glyph style is layered over the destination
    /// cell, so text keeps backgrounds painted by an enclosing widget. A
    /// gradient foreground resolves per display column before that layering.
    pub fn put_str_in(&mut self, x: u16, y: u16, text: &str, style: Style, clip: Rect) {
        if y < clip.y || y >= clip.bottom() {
            return;
        }
        let columns = u16::try_from(UnicodeWidthStr::width(text)).unwrap_or(u16::MAX);
        let mut cursor = x;
        for cluster in text.graphemes(true) {
            let width = UnicodeWidthStr::width(cluster);
            if width == 0 {
                if cursor > clip.x
                    && let Some(cell) = self.get_mut(cursor.saturating_sub(1), y)
                {
                    cell.symbol.push_str(cluster);
                }
                continue;
            }
            let width = width as u16;
            if cursor < clip.x {
                cursor = cursor.saturating_add(width);
                continue;
            }
            if cursor.saturating_add(width) > clip.right()
                || cursor.saturating_add(width) > self.width
            {
                break;
            }
            self.clear_glyph(cursor, y);
            if width > 1 {
                self.clear_glyph(cursor.saturating_add(width - 1), y);
            }
            let style = match style.gradient {
                Some(gradient) => style.fg(gradient.color_at(cursor.saturating_sub(x), columns)),
                None => style,
            };
            let style = self
                .get(cursor, y)
                .map_or(style, |cell| style.over(cell.style));
            if let Some(cell) = self.get_mut(cursor, y) {
                cell.symbol.clear();
                cell.symbol.push_str(cluster);
                cell.style = style;
                cell.continuation = false;
            }
            for offset in 1..width {
                if let Some(cell) = self.get_mut(cursor.saturating_add(offset), y) {
                    cell.symbol.clear();
                    cell.style = style;
                    cell.continuation = true;
                }
            }
            cursor = cursor.saturating_add(width);
        }
    }

    /// Clears the whole glyph that occupies this cell, including the other
    /// half of a wide glyph. Blank cells keep their style.
    fn clear_glyph(&mut self, x: u16, y: u16) {
        let Some(index) = self.index(x, y) else {
            return;
        };
        let mut start = x;
        if self.cells[index].continuation {
            while start > 0 {
                let previous = start.saturating_sub(1);
                let Some(previous_index) = self.index(previous, y) else {
                    break;
                };
                start = previous;
                if !self.cells[previous_index].continuation {
                    break;
                }
            }
        }
        if let Some(cell) = self.get_mut(start, y) {
            cell.symbol.clear();
            cell.continuation = false;
        }
        let mut cursor = start.saturating_add(1);
        while cursor < self.width {
            let Some(cell) = self.get(cursor, y) else {
                break;
            };
            if !cell.continuation {
                break;
            }
            if let Some(cell) = self.get_mut(cursor, y) {
                cell.symbol.clear();
                cell.continuation = false;
            }
            cursor = cursor.saturating_add(1);
        }
    }

    /// Rows rendered as plain text with trailing blanks trimmed. Wide glyphs
    /// occupy their display width; continuation cells are skipped.
    pub fn to_text(&self) -> String {
        let mut lines = Vec::with_capacity(usize::from(self.height));
        for y in 0..self.height {
            let mut line = String::new();
            for x in 0..self.width {
                let Some(cell) = self.get(x, y) else {
                    continue;
                };
                if cell.continuation {
                    continue;
                }
                if cell.symbol.is_empty() {
                    line.push(' ');
                } else {
                    line.push_str(&cell.symbol);
                }
            }
            while line.ends_with(' ') {
                line.pop();
            }
            lines.push(line);
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Color, Gradient};

    #[test]
    fn ascii_and_cjk_advance_by_display_width() {
        let mut canvas = Canvas::new(10, 1);
        canvas.put_str(0, 0, "ab你好", Style::default());
        assert_eq!(canvas.get(0, 0).unwrap().symbol, "a");
        assert_eq!(canvas.get(1, 0).unwrap().symbol, "b");
        assert_eq!(canvas.get(2, 0).unwrap().symbol, "你");
        assert!(canvas.get(3, 0).unwrap().continuation);
        assert_eq!(canvas.get(4, 0).unwrap().symbol, "好");
        assert!(canvas.get(5, 0).unwrap().continuation);
    }

    #[test]
    fn overwriting_half_of_a_wide_glyph_clears_both_cells() {
        let mut canvas = Canvas::new(6, 1);
        canvas.put_str(1, 0, "你", Style::default());
        canvas.put_str(2, 0, "a", Style::default());
        assert_eq!(canvas.get(1, 0).unwrap().symbol, "");
        assert_eq!(canvas.get(2, 0).unwrap().symbol, "a");
        assert!(!canvas.get(1, 0).unwrap().continuation);
    }

    #[test]
    fn clip_skips_wide_glyphs_that_do_not_fit() {
        let mut canvas = Canvas::new(5, 1);
        let clip = Rect::new(0, 0, 3, 1);
        canvas.put_str_in(2, 0, "你a", Style::default(), clip);
        assert_eq!(canvas.get(2, 0).unwrap().symbol, "");
        assert_eq!(canvas.to_text(), "");
    }

    #[test]
    fn combining_marks_attach_to_the_previous_cluster() {
        let mut canvas = Canvas::new(5, 1);
        canvas.put_str(0, 0, "e\u{301}", Style::default());
        assert_eq!(canvas.get(0, 0).unwrap().symbol, "e\u{301}");
    }

    #[test]
    fn glyph_style_layers_over_the_cell_background() {
        let mut canvas = Canvas::new(2, 1);
        canvas.fill(Rect::new(0, 0, 2, 1), Style::new().bg(Color::Blue));
        canvas.put_str(0, 0, "a", Style::new().fg(Color::White).bold());
        let cell = canvas.get(0, 0).unwrap();
        assert_eq!(cell.style.bg, Some(Color::Blue));
        assert_eq!(cell.style.fg, Some(Color::White));
        assert!(cell.style.bold);
    }

    #[test]
    fn explicit_glyph_color_overrides_the_cell_style() {
        let mut canvas = Canvas::new(2, 1);
        canvas.fill(Rect::new(0, 0, 2, 1), Style::new().bg(Color::Blue));
        canvas.put_str(0, 0, "a", Style::new().bg(Color::Red));
        assert_eq!(canvas.get(0, 0).unwrap().style.bg, Some(Color::Red));
    }

    #[test]
    fn a_gradient_resolves_to_one_color_per_display_column() {
        let mut canvas = Canvas::new(5, 1);
        let gradient = Gradient::new(Color::Rgb(0, 0, 0), Color::Rgb(255, 255, 255));
        canvas.put_str(0, 0, "abcde", Style::new().gradient(gradient));
        assert_eq!(
            canvas.get(0, 0).unwrap().style.fg,
            Some(Color::Rgb(0, 0, 0))
        );
        assert_eq!(
            canvas.get(2, 0).unwrap().style.fg,
            Some(Color::Rgb(128, 128, 128))
        );
        assert_eq!(
            canvas.get(4, 0).unwrap().style.fg,
            Some(Color::Rgb(255, 255, 255))
        );
        assert_eq!(
            canvas.get(0, 0).unwrap().style.gradient,
            None,
            "格子只留解析后的实色"
        );
    }

    #[test]
    fn a_gradient_keeps_the_background_painted_under_the_glyph() {
        let mut canvas = Canvas::new(2, 1);
        canvas.fill(Rect::new(0, 0, 2, 1), Style::new().bg(Color::Blue));
        let gradient = Gradient::new(Color::Rgb(10, 20, 30), Color::Rgb(40, 50, 60));
        canvas.put_str(0, 0, "ab", Style::new().gradient(gradient));
        let cell = canvas.get(0, 0).unwrap();
        assert_eq!(cell.style.fg, Some(Color::Rgb(10, 20, 30)));
        assert_eq!(cell.style.bg, Some(Color::Blue));
    }
}
