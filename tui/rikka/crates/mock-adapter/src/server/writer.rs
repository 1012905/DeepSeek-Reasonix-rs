//! 单线程 stdout 写入：请求应答与事件共用一条有序通道

use std::io::{self, Write};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};

use tui_protocol::Message;

#[derive(Clone)]
pub(super) struct Writer {
    tx: Sender<WriterFrame>,
}

enum WriterFrame {
    Message(Message),
    Raw(String),
    Stop,
}

pub(super) fn spawn_writer() -> io::Result<(Writer, JoinHandle<()>)> {
    let (tx, rx) = mpsc::channel::<WriterFrame>();
    let handle = thread::spawn(move || {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        for frame in rx {
            match frame {
                WriterFrame::Stop => break,
                WriterFrame::Raw(line) => {
                    if out
                        .write_all(line.as_bytes())
                        .and_then(|()| out.write_all(b"\n"))
                        .and_then(|()| out.flush())
                        .is_err()
                    {
                        break;
                    }
                }
                WriterFrame::Message(message) => match tui_protocol::encode_line(&message) {
                    Ok(line) => {
                        if out
                            .write_all(line.as_bytes())
                            .and_then(|()| out.flush())
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(error) => eprintln!("mock-adapter: encode error: {error}"),
                },
            }
        }
    });
    Ok((Writer { tx }, handle))
}

impl Writer {
    pub(super) fn send(&self, message: Message) {
        let _ = self.tx.send(WriterFrame::Message(message));
    }

    pub(super) fn send_raw(&self, line: impl Into<String>) {
        let _ = self.tx.send(WriterFrame::Raw(line.into()));
    }

    pub(super) fn stop(&self) {
        let _ = self.tx.send(WriterFrame::Stop);
    }
}
