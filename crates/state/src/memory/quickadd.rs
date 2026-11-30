use std::fs;
use std::io;
use std::path::Path;

use reasonix_core::fileencoding::read_file_utf8;
use reasonix_core::fileutil::{atomic_write_file, mkdir_all_mode};

use super::Error;
use super::model::{one_line, trim_go_space_bytes};

const QUICK_ADD_HEADING: &[u8] = b"## Notes";

pub fn append_doc(path: &Path, note: &str) -> Result<(), Error> {
    let note = one_line(note);
    if note.is_empty() {
        return Ok(());
    }
    ensure_destination_not_symlink(path)?;
    create_parent_directory(path)?;
    ensure_destination_not_symlink(path)?;

    let existing = match read_file_utf8(path) {
        Ok(existing) => existing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(Error::io("read memory doc", path, error)),
    };
    let bullet = format!("- {note}").into_bytes();
    let output = if trim_go_space_bytes(&existing).is_empty() {
        let mut output = b"# Project memory\n\n## Notes\n\n".to_vec();
        output.extend_from_slice(&bullet);
        output.push(b'\n');
        output
    } else if existing
        .windows(QUICK_ADD_HEADING.len())
        .any(|window| window == QUICK_ADD_HEADING)
    {
        insert_under_heading(&existing, &bullet)
    } else {
        let mut output = trim_right_newlines(&existing);
        output.extend_from_slice(b"\n\n## Notes\n\n");
        output.extend_from_slice(&bullet);
        output.push(b'\n');
        output
    };
    write_doc_bytes(path, &output)
}

fn write_doc_bytes(path: &Path, body: &[u8]) -> Result<(), Error> {
    ensure_destination_not_symlink(path)?;
    create_parent_directory(path)?;
    ensure_destination_not_symlink(path)?;
    atomic_write_file(path, body, 0o644).map_err(|error| Error::io("write memory doc", path, error))
}

fn create_parent_directory(path: &Path) -> Result<(), Error> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    mkdir_all_mode(parent, 0o755)
        .map_err(|error| Error::io("create memory doc directory", parent, error))
}

fn ensure_destination_not_symlink(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Error::io(
            "refuse memory doc symlink",
            path,
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to write {path:?} through a symlink"),
            ),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::io("inspect memory doc destination", path, error)),
    }
}

fn insert_under_heading(body: &[u8], bullet: &[u8]) -> Vec<u8> {
    let lines = body.split(|byte| *byte == b'\n').collect::<Vec<_>>();
    let Some(start) = lines
        .iter()
        .position(|line| trim_go_space_bytes(line) == QUICK_ADD_HEADING)
    else {
        let mut output = trim_right_newlines(body);
        output.extend_from_slice(b"\n\n");
        output.extend_from_slice(bullet);
        output.push(b'\n');
        return output;
    };
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find_map(|(index, line)| {
            trim_go_space_bytes(line)
                .first()
                .is_some_and(|byte| *byte == b'#')
                .then_some(index)
        })
        .unwrap_or(lines.len());
    let mut insert = end;
    while insert > start + 1 && trim_go_space_bytes(lines[insert - 1]).is_empty() {
        insert -= 1;
    }
    let mut output_lines = Vec::with_capacity(lines.len() + 1);
    output_lines.extend_from_slice(&lines[..insert]);
    output_lines.push(bullet);
    output_lines.extend_from_slice(&lines[insert..]);
    let mut output = Vec::with_capacity(body.len() + bullet.len() + 1);
    for (index, line) in output_lines.iter().enumerate() {
        if index > 0 {
            output.push(b'\n');
        }
        output.extend_from_slice(line);
    }
    output
}

fn trim_right_newlines(body: &[u8]) -> Vec<u8> {
    let end = body
        .iter()
        .rposition(|byte| *byte != b'\n')
        .map_or(0, |index| index + 1);
    body[..end].to_vec()
}
