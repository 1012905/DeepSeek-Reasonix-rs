//! Safe wrappers around the Windows console modes needed by the terminal.
//!
//! The workspace denies `unsafe`, so all calls go through `crossterm_winapi`.

use std::io;

use crossterm_winapi::{ConsoleMode, Handle, HandleType};

pub const ENABLE_PROCESSED_INPUT: u32 = 0x0001;
pub const ENABLE_LINE_INPUT: u32 = 0x0002;
pub const ENABLE_ECHO_INPUT: u32 = 0x0004;
pub const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;
pub const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

const RAW_INPUT_MASK: u32 = ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT;

#[derive(Debug)]
pub struct ConsoleModes {
    input: ConsoleMode,
    output: ConsoleMode,
    saved_input: u32,
    saved_output: u32,
    restored: bool,
}

impl ConsoleModes {
    /// 保存的 (输入, 输出) 模式，供 panic 路径恢复
    pub fn saved(&self) -> (u32, u32) {
        (self.saved_input, self.saved_output)
    }

    /// 补齐 raw + VT 输入/输出模式
    ///
    /// conhost 在切换备用屏时会异步重置控制台模式（`?1049l` 之后实测会退回行输入），
    /// 重置落地得比调用方写序列晚，所以只能在每次取输入前幂等补一次。已经正确时
    /// 不写 `SetConsoleMode`：那个调用与输入泵挂起的阻塞读并发时，conhost 会把挂起
    /// 的读变成行编辑读，吞掉之后的按键
    pub fn ensure_raw_vt(&self) -> io::Result<()> {
        let current_input = self.input.mode()?;
        let target_input = (current_input & !RAW_INPUT_MASK) | ENABLE_VIRTUAL_TERMINAL_INPUT;
        if target_input != current_input {
            self.input.set_mode(target_input)?;
        }

        let current_output = self.output.mode()?;
        let target_output = current_output | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
        if target_output != current_output {
            self.output.set_mode(target_output)?;
        }
        Ok(())
    }

    /// Save the console modes, switch stdin to raw + VT input, and enable VT
    /// processing on stdout. Returns the guard that restores both modes.
    pub fn enable_raw_vt() -> io::Result<Self> {
        let input = ConsoleMode::from(Handle::new(HandleType::CurrentInputHandle)?);
        let output = ConsoleMode::from(Handle::new(HandleType::CurrentOutputHandle)?);
        let saved_input = input.mode()?;
        let saved_output = output.mode()?;

        input.set_mode((saved_input & !RAW_INPUT_MASK) | ENABLE_VIRTUAL_TERMINAL_INPUT)?;
        if let Err(error) = output.set_mode(saved_output | ENABLE_VIRTUAL_TERMINAL_PROCESSING) {
            let _ = input.set_mode(saved_input);
            return Err(error);
        }

        Ok(Self {
            input,
            output,
            saved_input,
            saved_output,
            restored: false,
        })
    }

    pub fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        self.input.set_mode(self.saved_input)?;
        self.output.set_mode(self.saved_output)
    }
}

impl Drop for ConsoleModes {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// 按保存的模式恢复控制台。panic 路径用：那里只有模式值，没有守卫
pub fn apply_modes(input: u32, output: u32) -> io::Result<()> {
    let input_handle = ConsoleMode::from(Handle::new(HandleType::CurrentInputHandle)?);
    input_handle.set_mode(input)?;
    let output_handle = ConsoleMode::from(Handle::new(HandleType::CurrentOutputHandle)?);
    output_handle.set_mode(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_distinct() {
        assert_eq!(ENABLE_PROCESSED_INPUT & ENABLE_VIRTUAL_TERMINAL_INPUT, 0);
        assert_eq!(ENABLE_LINE_INPUT & ENABLE_ECHO_INPUT, 0);
        assert_ne!(
            ENABLE_VIRTUAL_TERMINAL_INPUT,
            ENABLE_VIRTUAL_TERMINAL_PROCESSING
        );
    }
}
