//! stdout 单线程写入：应答与事件共用一条有序通道

use std::io::{self, Write};
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle};

#[derive(Clone)]
pub(crate) struct Writer {
    tx: Sender<Option<String>>,
}

pub(crate) fn spawn() -> io::Result<(Writer, JoinHandle<()>)> {
    let (tx, rx) = channel::<Option<String>>();
    let handle = thread::spawn(move || {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        for line in rx {
            let Some(line) = line else {
                break;
            };
            if out
                .write_all(line.as_bytes())
                .and_then(|()| out.write_all(b"\n"))
                .and_then(|()| out.flush())
                .is_err()
            {
                break;
            }
        }
    });
    Ok((Writer { tx }, handle))
}

impl Writer {
    pub(crate) fn send(&self, line: String) {
        let _ = self.tx.send(Some(line));
    }

    pub(crate) fn stop(&self) {
        let _ = self.tx.send(None);
    }
}
