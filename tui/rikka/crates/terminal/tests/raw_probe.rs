//! TEMPORARY PROBE: hex-dump what the child process reads from stdin under
//! ConPTY, with the product's console modes and `?9001h` enabled.

use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, MasterPty as _, PtySize, native_pty_system};

fn child() {
    let guard = tui_terminal::win32::ConsoleModes::enable_raw_vt().expect("raw");
    let (tx, rx): (std::sync::mpsc::Sender<Vec<u8>>, Receiver<Vec<u8>>) = channel();
    thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 128];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    let mut out = std::io::stdout();
    let _ = out.write_all(b"\x1b[?9001h");
    let _ = out.write_all(b"P_READY\n");
    let _ = out.flush();
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(chunk) => {
                let hex: String = chunk.iter().map(|b| format!("{b:02x}")).collect();
                let stamp = Instant::now();
                let _ = writeln!(out, "P_READ {hex}");
                let _ = out.flush();
                let _ = stamp;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = writeln!(out, "P_END");
    let _ = out.flush();
    drop(guard);
}

#[test]
#[ignore]
fn probe() {
    if std::env::var_os("PROBE_CHILD").is_some() {
        child();
        return;
    }
    let pty = native_pty_system();
    let pair = pty
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut cmd = CommandBuilder::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "--nocapture", "--ignored", "probe"]);
    cmd.env("PROBE_CHILD", "1");
    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let (tx, rx): (std::sync::mpsc::Sender<Vec<u8>>, Receiver<Vec<u8>>) = channel();
    thread::spawn(move || {
        let mut b = [0u8; 512];
        loop {
            match reader.read(&mut b) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(b[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut output = String::new();
    let collect = |output: &mut str| {};
    let _ = collect;
    let drain = |output: &mut String, rx: &Receiver<Vec<u8>>, dur: Duration| {
        let end = Instant::now() + dur;
        while Instant::now() < end {
            if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) {
                output.push_str(&String::from_utf8_lossy(&chunk));
            }
        }
    };
    drain(&mut output, &rx, Duration::from_secs(5));
    for seq in [
        "\x1b[B",
        "\x1b[1;3D",
        "\x1bw",
        "\x1b[37;75;0;1;2;1_",
        "\x1b[200~hi\x1b[201~",
    ] {
        let _ = writer.write_all(seq.as_bytes());
        let _ = writer.flush();
        drain(&mut output, &rx, Duration::from_millis(900));
    }
    drain(&mut output, &rx, Duration::from_secs(3));
    let _ = child.wait();
    println!("WIRE {}", output.replace('\r', "\\r"));
}
