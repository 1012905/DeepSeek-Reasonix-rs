//! 运行指示：按相位取字形
//!
//! 组件只给帧表与周期，不补帧：画它的屏按 `wants_frame` 自行请求下一帧

/// 一帧停留时长；10 帧一圈 1 s
pub const PERIOD_MS: u64 = 100;

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// 从开始运行起的毫秒数落到第几帧；一圈转完回绕到第一帧
pub fn index(elapsed_ms: u64) -> u8 {
    u8::try_from((elapsed_ms / PERIOD_MS) % FRAMES.len() as u64).unwrap_or(0)
}

/// 帧序对应的字形
pub fn glyph(index: u8) -> &'static str {
    FRAMES[usize::from(index) % FRAMES.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_advances_once_per_period_and_wraps() {
        assert_eq!(index(0), 0);
        assert_eq!(index(PERIOD_MS - 1), 0);
        assert_eq!(index(PERIOD_MS), 1);
        assert_eq!(index(PERIOD_MS * 10), 0);
        assert_eq!(glyph(9), "⠏");
        assert_eq!(glyph(10), "⠋");
    }
}
