//! Golden-frame snapshots captured from a `Canvas`.

use crate::{Canvas, Style};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub width: u16,
    pub height: u16,
    pub rows: Vec<SnapshotRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    pub text: String,
    /// One style entry per display column.
    pub styles: Vec<Style>,
}

impl Snapshot {
    pub fn from_canvas(canvas: &Canvas) -> Self {
        let mut rows = Vec::with_capacity(usize::from(canvas.height()));
        for y in 0..canvas.height() {
            let mut line = String::new();
            let mut styles = Vec::with_capacity(usize::from(canvas.width()));
            for x in 0..canvas.width() {
                let Some(cell) = canvas.get(x, y) else {
                    continue;
                };
                styles.push(cell.style);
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
            rows.push(SnapshotRow { text: line, styles });
        }
        Self {
            width: canvas.width(),
            height: canvas.height(),
            rows,
        }
    }

    pub fn text(&self) -> String {
        self.rows
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn row(&self, y: u16) -> Option<&str> {
        self.rows.get(usize::from(y)).map(|row| row.text.as_str())
    }

    pub fn style_at(&self, x: u16, y: u16) -> Option<Style> {
        self.rows
            .get(usize::from(y))
            .and_then(|row| row.styles.get(usize::from(x)))
            .copied()
    }
}

impl Canvas {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot::from_canvas(self)
    }
}
