//! 结果信封的读取端：把回灌正文拆回每条调用的结果
//!
//! 写入在 [`crate::result_message`]，这里只认它写出来的形状：信封内一个工具块
//! 一行 JSON。读取失败时整段作废，调用方保留已有的卡片状态，不猜

use crate::tool::marker_of;
use crate::{RESULT_END, RESULT_START};

/// 结果信封里的一块：哪次调用、成功还是失败、结果正文
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultBlock {
    /// 前端给调用分配的条目 id
    pub id: String,
    /// 工具名，来自块的开闭标记
    pub tool: String,
    pub status: ResultStatus,
    /// 结果正文；失败时是失败原因
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultStatus {
    Ok,
    Error { code: String },
}

/// 解析回灌正文。形状不对、块没闭合、任一字段缺失都返回 `None`
pub fn parse_result_message(text: &str) -> Option<Vec<ResultBlock>> {
    let mut started = false;
    let mut open: Option<(String, String)> = None;
    let mut blocks = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            continue;
        }
        if !started {
            if line != RESULT_START {
                return None;
            }
            started = true;
            continue;
        }
        if line == RESULT_END {
            // 块没闭合就见到信封结束：整段不可信
            if open.is_some() {
                return None;
            }
            return Some(blocks);
        }
        if let Some((name, is_end)) = marker_of(line) {
            match (&mut open, is_end) {
                (None, false) => open = Some((name.to_owned(), String::new())),
                (Some((tool, _)), true) if tool == name => {
                    let (tool, body) = open.take()?;
                    blocks.push(block(&tool, &body)?);
                }
                _ => return None,
            }
            continue;
        }
        // 信封里除了工具块只能是调用体的续行
        let (_, body) = open.as_mut()?;
        body.push_str(line);
        body.push('\n');
    }
    // 没见到结束标记
    None
}

fn block(tool: &str, body: &str) -> Option<ResultBlock> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let object = value.as_object()?;
    let id = object.get("id")?.as_str()?.to_owned();
    if id.is_empty() {
        return None;
    }
    let status = match object.get("status")?.as_str()? {
        "ok" => ResultStatus::Ok,
        "error" => ResultStatus::Error {
            code: object.get("code")?.as_str()?.to_owned(),
        },
        _ => return None,
    };
    Some(ResultBlock {
        id,
        tool: tool.to_owned(),
        status,
        text: object.get("text")?.as_str()?.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CallResult, Status, result_message};

    #[test]
    fn a_written_envelope_parses_back_with_its_ids() {
        let text = result_message([
            (
                "t-1:0",
                &CallResult {
                    tool: "echo".to_owned(),
                    status: Status::Ok,
                    text: "hi".to_owned(),
                },
            ),
            (
                "t-1:1",
                &CallResult {
                    tool: "svg_viewer".to_owned(),
                    status: Status::Error("svg.rejected"),
                    text: "image".to_owned(),
                },
            ),
        ]);
        let blocks = parse_result_message(&text).expect("解析回来");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].id, "t-1:0");
        assert_eq!(blocks[0].tool, "echo");
        assert_eq!(blocks[0].status, ResultStatus::Ok);
        assert_eq!(blocks[0].text, "hi");
        assert_eq!(blocks[1].id, "t-1:1");
        assert_eq!(
            blocks[1].status,
            ResultStatus::Error {
                code: "svg.rejected".to_owned()
            }
        );
        assert_eq!(blocks[1].text, "image");
    }

    #[test]
    fn escapes_survive_a_round_trip() {
        let result = CallResult {
            tool: "echo".to_owned(),
            status: Status::Ok,
            text: "a\"b\\c\nd\te".to_owned(),
        };
        let text = result_message([("t-1:0", &result)]);
        let blocks = parse_result_message(&text).expect("解析回来");
        assert_eq!(blocks[0].text, "a\"b\\c\nd\te");
    }

    #[test]
    fn an_empty_envelope_yields_no_blocks() {
        let text = format!("{RESULT_START}\n{RESULT_END}");
        assert_eq!(parse_result_message(&text), Some(Vec::new()));
    }

    #[test]
    fn a_block_missing_a_field_kills_the_whole_envelope() {
        for body in [
            r#"{"status":"ok","text":"hi"}"#,
            r#"{"id":"t-1:0","text":"hi"}"#,
            r#"{"id":"","status":"ok","text":"hi"}"#,
            r#"{"id":"t-1:0","status":"error","text":"hi"}"#,
            r#"{"id":"t-1:0","status":"ok"}"#,
            r#"{"id":"t-1:0","status":"maybe","text":"hi"}"#,
            "not json",
        ] {
            let text =
                format!("{RESULT_START}\n<｜echo_start｜>\n{body}\n<｜echo_end｜>\n{RESULT_END}");
            assert!(parse_result_message(&text).is_none(), "{body}");
        }
    }

    #[test]
    fn text_outside_a_block_is_refused() {
        let text = format!(
            "{RESULT_START}\n<｜echo_start｜>\n{{\"id\":\"t-1:0\",\"status\":\"ok\",\"text\":\"hi\"}}\n<｜echo_end｜>\n杂物\n{RESULT_END}"
        );
        assert!(parse_result_message(&text).is_none());
    }

    #[test]
    fn unclosed_blocks_and_missing_envelopes_are_refused() {
        let no_end = format!(
            "{RESULT_START}\n<｜echo_start｜>\n{{\"id\":\"t-1:0\",\"status\":\"ok\",\"text\":\"hi\"}}\n<｜echo_end｜>"
        );
        assert!(parse_result_message(&no_end).is_none());
        let unclosed = format!(
            "{RESULT_START}\n<｜echo_start｜>\n{{\"id\":\"t-1:0\",\"status\":\"ok\",\"text\":\"hi\"}}\n{RESULT_END}"
        );
        assert!(parse_result_message(&unclosed).is_none());
        assert!(parse_result_message("普通的一句话").is_none());
    }
}
