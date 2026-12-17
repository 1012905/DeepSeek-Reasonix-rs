//! Interactive NDJSON REPL for hand-driving any adapter.
//!
//! Usage: `cargo run -p xtask --example protocol-repl -- <command> [args...]`

use std::env;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::thread;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        print_help();
        return Ok(());
    }

    let mut child = Command::new(&args[0])
        .args(&args[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("adapter has no stdout"))?;
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => println!("\n<< {}", pretty(&line)),
                Err(error) => {
                    eprintln!("protocol-repl: read error: {error}");
                    return;
                }
            }
        }
        println!("\n[adapter exited]");
    });

    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("adapter has no stdin"))?;
    println!("protocol-repl connected to {}", args[0]);
    println!("type JSON lines, :init, :raw <json>, :help, or :quit");

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        match trimmed {
            "" => {}
            ":quit" | ":q" => break,
            ":help" | ":h" => print_commands(),
            ":init" => {
                let init = init_line();
                send(&mut input, &init)?;
                println!(">> {init}");
                println!("   (waiting for the response above)");
            }
            other if other.starts_with(":raw ") => {
                let raw = other.trim_start_matches(":raw ").trim();
                send(&mut input, raw)?;
                println!(">> {raw}");
            }
            other => {
                if let Err(error) = tui_protocol::decode(other) {
                    eprintln!("protocol-repl: not a valid frame ({error})");
                }
                send(&mut input, other)?;
                println!(">> {other}");
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    Ok(())
}

fn send(input: &mut impl Write, line: &str) -> io::Result<()> {
    input.write_all(line.as_bytes())?;
    input.write_all(b"\n")?;
    input.flush()
}

fn pretty(line: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_else(|_| line.to_owned()),
        Err(_) => line.to_owned(),
    }
}

fn init_line() -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":"repl-init","method":"initialize","params":{{"protocol":{{"major":1,"minor":0}},"client":{{"name":"protocol-repl","version":"{}"}},"limits":{{"max_inflight_events_per_session":64,"max_blob_bytes":16777216}}}}}}"#,
        env!("CARGO_PKG_VERSION")
    )
}

fn print_help() {
    println!("usage: protocol-repl <command> [args...]");
    println!("  the command is spawned with piped stdin/stdout");
    println!("  :init  send a canonical initialize request");
}

fn print_commands() {
    println!("  :init           send initialize with protocol 2.0");
    println!("  :raw <json>     send a raw JSON line");
    println!("  <json>          send the line as-is");
    println!("  :quit           stop and exit");
}
