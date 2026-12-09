use std::fmt::Write as _;

use super::port::MemoryRecord;

pub(super) fn with_unreadable(text: String, unreadable: &[String]) -> String {
    if unreadable.is_empty() {
        return text;
    }
    let mut output = text;
    output.push_str("\n\nUnreadable saved memories (");
    output.push_str(&unreadable.len().to_string());
    output.push_str(" present on disk, contents unknown):");
    for error in unreadable {
        output.push_str("\n- ");
        output.push_str(error);
    }
    output
}

pub(super) fn format_memory(memory: &MemoryRecord) -> String {
    let mut output = format!(
        "Memory {}\nid: {}\nrevision: {}\ntitle: {}\nscope: {}\ntype: {}\n",
        memory.name,
        memory.id,
        memory.revision,
        display_title(&memory.title, &memory.name),
        memory.scope,
        memory.fact_type,
    );
    let description = one_line(&memory.description);
    if !description.is_empty() {
        writeln!(output, "description: {description}").expect("write to string");
    }
    let galaxy = memory.galaxy.trim();
    if !galaxy.is_empty() {
        writeln!(output, "galaxy: {galaxy}").expect("write to string");
    }
    writeln!(output, "importance: {}", memory.importance).expect("write to string");
    writeln!(output, "state: {}", memory.retention_state).expect("write to string");
    writeln!(output, "reference: {}", memory.reference).expect("write to string");
    output.push('\n');
    output.push_str(String::from_utf8_lossy(&memory.body).trim());
    output.trim().to_owned()
}

pub(super) fn format_list(memories: &[MemoryRecord], limit: usize) -> String {
    if memories.is_empty() {
        return "No saved memories found.".to_owned();
    }
    let omitted = memories.len().saturating_sub(limit);
    let mut output = String::from("Saved memories:\n");
    for memory in memories.iter().take(limit) {
        writeln!(
            output,
            "- [{}]({}.md) reference={} id={} revision={} scope={} type={} - {}",
            display_title(&memory.title, &memory.name),
            memory.name,
            memory.reference,
            memory.id,
            memory.revision,
            memory.scope,
            memory.fact_type,
            one_line(&memory.description),
        )
        .expect("write to string");
    }
    if omitted > 0 {
        writeln!(
            output,
            "- omitted={omitted} additional fact(s) because of the list limit"
        )
        .expect("write to string");
    }
    output.trim().to_owned()
}

fn display_title(title: &str, name: &str) -> String {
    let title = one_line(title);
    if title.is_empty() {
        name.replace('-', " ")
    } else {
        title
    }
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
