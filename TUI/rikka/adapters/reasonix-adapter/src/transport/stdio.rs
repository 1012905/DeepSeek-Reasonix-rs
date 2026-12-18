use std::io::{self, BufRead};

use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::mpsc;

use crate::adapter::{Adapter, Request};
use crate::config::Config;
use crate::protocol::{Message, decode, encode_line, error_code};
use crate::reasonix::EventSink;

pub async fn serve(config: Config) -> io::Result<i32> {
    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<io::Result<String>>();
    // `read_line` 不能在 `select!` 里等：取消会带走已读字节。stdin 交给一条阻塞线程，
    // 事件循环只等完整的行
    std::thread::spawn(move || read_lines(line_tx));

    let stdout = tokio::io::stdout();
    let mut writer = BufWriter::new(stdout);
    let (event_sink, mut event_rx) = EventSink::channel(256);
    let flush_sink = event_sink.clone();
    let (mut adapter, mut link_rx) = Adapter::new(config, event_sink);

    loop {
        tokio::select! {
            line = line_rx.recv() => {
                let Some(line) = line else { break };
                let line = line?;
                let response = match decode(&line) {
                    Ok(Message::Request { id, method, params }) => {
                        Some(adapter.handle_request(Request { id, method, params }).await)
                    }
                    Ok(Message::Notification { .. }) => None,
                    Ok(Message::Response { .. }) => Some(Message::error(
                        None,
                        error_code::INVALID_REQUEST,
                        "adapter does not accept responses",
                        None,
                    )),
                    Err(error) => Some(error.to_response(None)),
                };
                if let Some(response) = response {
                    write_message(&mut writer, response).await?;
                }
                flush_sink.flush();
                if adapter.should_shutdown() {
                    break;
                }
            }
            Some(signal) = link_rx.recv() => {
                adapter.handle_link_signal(signal).await;
                flush_sink.flush();
                if adapter.should_shutdown() {
                    break;
                }
            }
            Some(event) = event_rx.recv() => {
                let params = serde_json::to_value(event)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                write_message(&mut writer, Message::notification("event", params)).await?;
                flush_sink.flush();
            }
        }
    }

    Ok(adapter.exit_code())
}

fn read_lines(tx: mpsc::UnboundedSender<io::Result<String>>) {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    loop {
        let mut line = String::new();
        match input.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {
                if tx.send(Ok(line)).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                let _ = tx.send(Err(error));
                return;
            }
        }
    }
}

async fn write_message<W: AsyncWriteExt + Unpin>(
    writer: &mut BufWriter<W>,
    message: Message,
) -> io::Result<()> {
    let encoded =
        encode_line(&message).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if let Err(error) = writer.write_all(encoded.as_bytes()).await {
        if error.kind() == io::ErrorKind::BrokenPipe {
            return Ok(());
        }
        return Err(error);
    }
    writer.flush().await
}
