use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossterm::event::{self as ct_event, Event as CtEvent, KeyEventKind};

use crate::from_crossterm;

use super::InputPump;

const POLL: Duration = Duration::from_millis(50);

pub fn spawn(pump: Arc<InputPump>) {
    thread::spawn(move || {
        loop {
            // 暂停时连 poll 都不进：终端输入留给接管终端的外部编辑器
            if pump.is_paused() {
                thread::sleep(POLL);
                continue;
            }
            match ct_event::poll(POLL) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    pump.error(error);
                    return;
                }
            }
            // poll 与 read 之间可能刚被暂停；再查一次，避免吞掉编辑器的首个按键
            if pump.is_paused() {
                continue;
            }
            match ct_event::read() {
                Ok(CtEvent::Key(key)) if key.kind == KeyEventKind::Release => continue,
                Ok(event) => {
                    let Some(event) = from_crossterm(event) else {
                        continue;
                    };
                    pump.event(event);
                }
                Err(error) => {
                    pump.error(error);
                    return;
                }
            }
        }
    });
}
