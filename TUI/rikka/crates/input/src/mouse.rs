//! Mouse gesture classification and the press/release state machine.

use std::time::{Duration, Instant};

use tui_core::{HitAction, HitMap};

use crate::event::Point;

const DOUBLE_CLICK_MS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClickThreshold {
    pub max_distance_cells: u16,
    pub max_duration_ms: u64,
}

impl Default for ClickThreshold {
    fn default() -> Self {
        Self {
            max_distance_cells: 1,
            max_duration_ms: 500,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    Click,
    DoubleClick,
    TripleClick,
    Drag,
}

/// Classifies a completed press/drag gesture. At most one cell and 500 ms by
/// default keeps a click distinct from a drag.
pub fn classify_gesture(
    down: Point,
    up: Point,
    elapsed_ms: u64,
    click_count: u8,
    threshold: ClickThreshold,
) -> Gesture {
    let distance = down.x.abs_diff(up.x).max(down.y.abs_diff(up.y));
    if distance > threshold.max_distance_cells || elapsed_ms > threshold.max_duration_ms {
        return Gesture::Drag;
    }
    match click_count {
        0 | 1 => Gesture::Click,
        2 => Gesture::DoubleClick,
        _ => Gesture::TripleClick,
    }
}

/// Resolves a mouse position to the topmost enabled hit region.
pub fn resolve_action(hit: &HitMap, x: u16, y: u16) -> Option<HitAction> {
    hit.hit_test(x, y)
        .filter(|region| region.enabled)
        .and_then(|region| region.action.clone())
}

struct Press {
    point: Point,
    at: Instant,
    count: u8,
    dragging: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReleaseInfo {
    pub count: u8,
    pub dragged: bool,
}

#[derive(Default)]
pub(crate) struct MouseState {
    press: Option<Press>,
    last_cell: Option<Point>,
    last_press: Option<Instant>,
    last_count: u8,
    hover: Option<String>,
}

impl MouseState {
    pub fn press(&mut self, point: Point, now: Instant) -> u8 {
        let repeated = self.last_cell == Some(point)
            && self
                .last_press
                .is_some_and(|at| now.duration_since(at) <= Duration::from_millis(DOUBLE_CLICK_MS));
        let count = if repeated {
            self.last_count.saturating_add(1).min(3)
        } else {
            1
        };
        self.last_cell = Some(point);
        self.last_press = Some(now);
        self.last_count = count;
        self.press = Some(Press {
            point,
            at: now,
            count,
            dragging: false,
        });
        count
    }

    /// Marks the gesture as a drag once it moves beyond the one-cell threshold.
    pub fn drag_to(&mut self, point: Point) -> bool {
        let Some(press) = self.press.as_mut() else {
            return false;
        };
        if point
            .x
            .abs_diff(press.point.x)
            .max(point.y.abs_diff(press.point.y))
            > 1
        {
            press.dragging = true;
        }
        press.dragging
    }

    pub fn release(
        &mut self,
        point: Point,
        now: Instant,
        threshold: ClickThreshold,
    ) -> ReleaseInfo {
        let Some(press) = self.press.take() else {
            return ReleaseInfo {
                count: 0,
                dragged: false,
            };
        };
        let distance = point
            .x
            .abs_diff(press.point.x)
            .max(point.y.abs_diff(press.point.y));
        let elapsed = now.duration_since(press.at).as_millis() as u64;
        ReleaseInfo {
            count: press.count,
            dragged: press.dragging
                || distance > threshold.max_distance_cells
                || elapsed > threshold.max_duration_ms,
        }
    }

    /// Drops the gesture and the multi-click memory, for focus loss and Esc.
    pub fn reset(&mut self) {
        self.press = None;
        self.last_cell = None;
        self.last_press = None;
        self.last_count = 0;
    }

    pub fn is_pressed(&self) -> bool {
        self.press.is_some()
    }

    /// Returns the new hover target only when it changed.
    pub fn set_hover(&mut self, target: Option<String>) -> Option<Option<String>> {
        if self.hover == target {
            return None;
        }
        self.hover = target.clone();
        Some(target)
    }

    pub fn clear_hover(&mut self) -> Option<Option<String>> {
        self.set_hover(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_and_drag_are_separated_by_distance_and_time() {
        let down = Point { x: 3, y: 4 };
        let up = Point { x: 4, y: 4 };
        assert_eq!(
            classify_gesture(down, up, 100, 1, ClickThreshold::default()),
            Gesture::Click
        );
        assert_eq!(
            classify_gesture(
                down,
                Point { x: 8, y: 4 },
                100,
                1,
                ClickThreshold::default()
            ),
            Gesture::Drag
        );
        assert_eq!(
            classify_gesture(down, up, 900, 1, ClickThreshold::default()),
            Gesture::Drag
        );
    }

    #[test]
    fn click_counts_map_to_multi_click() {
        let point = Point { x: 1, y: 1 };
        assert_eq!(
            classify_gesture(point, point, 50, 2, ClickThreshold::default()),
            Gesture::DoubleClick
        );
        assert_eq!(
            classify_gesture(point, point, 50, 3, ClickThreshold::default()),
            Gesture::TripleClick
        );
    }

    #[test]
    fn repeated_presses_in_the_same_cell_increment_the_count() {
        let start = Instant::now();
        let point = Point { x: 2, y: 2 };
        let mut state = MouseState::default();
        assert_eq!(state.press(point, start), 1);
        state.release(point, start, ClickThreshold::default());
        assert_eq!(state.press(point, start + Duration::from_millis(100)), 2);
        state.release(point, start, ClickThreshold::default());
        assert_eq!(state.press(point, start + Duration::from_millis(200)), 3);
        state.release(point, start, ClickThreshold::default());
        assert_eq!(state.press(point, start + Duration::from_millis(520)), 1);
    }

    #[test]
    fn movement_beyond_one_cell_marks_a_drag() {
        let start = Instant::now();
        let mut state = MouseState::default();
        state.press(Point { x: 3, y: 3 }, start);
        assert!(!state.drag_to(Point { x: 4, y: 3 }));
        assert!(state.drag_to(Point { x: 5, y: 3 }));
        let release = state.release(Point { x: 5, y: 3 }, start, ClickThreshold::default());
        assert!(release.dragged);
    }
}
