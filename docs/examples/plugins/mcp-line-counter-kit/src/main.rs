//! Local stdio MCP example: one `count_lines` tool over newline-delimited
//! JSON-RPC 2.0 on stdin/stdout. Example material for the
//! mcp-line-counter-kit plugin package; not part of the Reasonix kernel.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader};

fn main() {
    if let Err(err) = serve(std::io::stdin(), std::io::stdout()) {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

fn serve<R: std::io::Read, W: std::io::Write>(input: R, mut output: W) -> std::io::Result<()> {
    let reader = BufReader::new(input);
    for line in reader.lines() {
        let line = line?;
        let mut response = json!({ "jsonrpc": "2.0", "id": Value::Null });
        match serde_json::from_str::<Value>(&line) {
            Err(_) => {
                response["error"] = json!({ "code": -32700, "message": "Invalid JSON request" });
            }
            Ok(req) => {
                let method_is_string = req.get("method").map(Value::is_string).unwrap_or(false);
                if !req.is_object()
                    || req.get("jsonrpc") != Some(&Value::String("2.0".to_string()))
                    || !method_is_string
                {
                    response["error"] =
                        json!({ "code": -32600, "message": "Invalid JSON-RPC request" });
                } else if req.get("id").is_none() {
                    // Notification: no response is written.
                    continue;
                } else {
                    response["id"] = req["id"].clone();
                    let (result, error) = handle(req["method"].as_str().unwrap(), &req["params"]);
                    match error {
                        Some(error) => response["error"] = error,
                        None => response["result"] = result,
                    }
                }
            }
        }
        serde_json::to_writer(&mut output, &response)?;
        writeln!(output)?;
    }
    Ok(())
}

fn handle(method: &str, params: &Value) -> (Value, Option<Value>) {
    match method {
        "initialize" => (
            json!({
                "protocolVersion": "2025-03-26",
                "serverInfo": { "name": "line-counter", "version": "0.1.0" },
                "capabilities": { "tools": {} }
            }),
            None,
        ),
        "ping" => (json!({}), None),
        "tools/list" => (
            json!({ "tools": [{
                "name": "count_lines",
                "description": "Count newline-separated lines in supplied text; an empty string has zero lines and a final newline adds no line.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "text": { "type": "string" } },
                    "required": ["text"],
                    "additionalProperties": false
                },
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            }]}),
            None,
        ),
        "tools/call" => {
            let invalid = || {
                (
                    Value::Null,
                    Some(
                        json!({ "code": -32602, "message": "count_lines requires a string text argument" }),
                    ),
                )
            };
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return invalid();
            };
            let Some(args) = params.get("arguments").and_then(Value::as_object) else {
                return invalid();
            };
            if name != "count_lines" || args.len() != 1 {
                return invalid();
            }
            let Some(text) = args.get("text").and_then(Value::as_str) else {
                return invalid();
            };
            let count = count_lines(text);
            (
                json!({ "content": [{ "type": "text", "text": format!("Line count: {count}") }] }),
                None,
            )
        }
        _ => (
            Value::Null,
            Some(json!({ "code": -32601, "message": "Method not found" })),
        ),
    }
}

fn count_lines(text: &str) -> usize {
    let mut count = text.matches('\n').count();
    if !text.is_empty() && !text.ends_with('\n') {
        count += 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn serve_str(input: &str) -> String {
        let mut out = Vec::new();
        serve(input.as_bytes(), &mut out).expect("serve");
        String::from_utf8(out).expect("utf8")
    }

    #[test]
    fn stdio_session_handshake() {
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":\"start\",\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-03-26\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}\n",
        );
        let lines: Vec<Value> = serve_str(input)
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["id"], "start");
        assert_eq!(lines[0]["result"]["protocolVersion"], "2025-03-26");
        assert!(lines[0]["result"]["capabilities"].get("tools").is_some());
        assert_eq!(lines[1]["id"], 2);
        assert_eq!(lines[1]["result"]["tools"][0]["name"], "count_lines");
        assert_eq!(
            lines[1]["result"]["tools"][0]["annotations"]["readOnlyHint"],
            true
        );
        assert_eq!(lines[2]["id"], 3);
        assert!(lines[2]["error"].is_null());
    }

    #[test]
    fn count_lines_through_stdio() {
        let cases: [(&str, usize); 7] = [
            ("", 0),
            ("one", 1),
            ("one\n", 1),
            ("\n", 1),
            ("one\n\n", 2),
            ("一\r\n二\r\n", 2),
            ("one\ntwo\nthree", 3),
        ];
        for (text, want) in cases {
            let request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "count_lines", "arguments": { "text": text } }
            });
            let response: Value =
                serde_json::from_str(serve_str(&request.to_string()).trim()).unwrap();
            assert!(response["error"].is_null(), "{text}: {response}");
            let content = &response["result"]["content"][0];
            assert_eq!(content["type"], "text");
            assert_eq!(content["text"], format!("Line count: {want}"), "{text}");
        }
    }

    #[test]
    fn stdio_errors() {
        let cases: [(&str, i64); 8] = [
            ("{", -32700),
            ("[]", -32600),
            ("{\"id\":1,\"method\":\"ping\"}", -32600),
            ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":true}", -32600),
            ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"unknown\"}", -32601),
            ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"other\",\"arguments\":{\"text\":\"one\"}}}", -32602),
            ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"count_lines\",\"arguments\":{}}}", -32602),
            ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"count_lines\",\"arguments\":{\"text\":7}}}", -32602),
        ];
        for (input, code) in cases {
            let response: Value = serde_json::from_str(serve_str(input).trim()).unwrap();
            assert_eq!(response["error"]["code"], code, "{input}: {response}");
            assert!(response["result"].is_null());
        }
    }

    #[test]
    fn tool_arguments_match_declared_schema() {
        let listed: Value = serde_json::from_str(
            serve_str("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}").trim(),
        )
        .unwrap();
        assert_eq!(
            listed["result"]["tools"][0]["inputSchema"]["additionalProperties"],
            false
        );
        let cases: [(&str, bool); 14] = [
            ("{\"text\":\"one\\ntwo\\n\"}", true),
            ("{\"text\":\"\"}", true),
            ("{\"text\":\"一\\r\\n二\\r\\n\"}", true),
            ("{\"text\":\"one\",\"limit\":1}", false),
            ("{\"text\":\"one\",\"limit\":null}", false),
            ("{\"text\":\"one\",\"options\":{}}", false),
            ("{\"TEXT\":\"one\"}", false),
            ("{\"Text\":\"one\"}", false),
            ("{\"text\":\"one\",\"TEXT\":\"two\"}", false),
            ("{}", false),
            ("{\"text\":null}", false),
            ("{\"text\":1}", false),
            ("[]", false),
            ("null", false),
        ];
        for (args, ok) in cases {
            let args: Value = serde_json::from_str(args).unwrap();
            let request = json!({
                "jsonrpc": "2.0",
                "id": "call",
                "method": "tools/call",
                "params": {
                    "name": "count_lines",
                    "_meta": { "progressToken": "p" },
                    "arguments": args
                }
            });
            let response: Value =
                serde_json::from_str(serve_str(&request.to_string()).trim()).unwrap();
            assert_eq!(response["id"], "call");
            if ok {
                assert!(response["error"].is_null(), "{args}: {response}");
            } else {
                assert_eq!(response["error"]["code"], -32602, "{args}: {response}");
                assert!(response["result"].is_null());
            }
        }
    }
}
