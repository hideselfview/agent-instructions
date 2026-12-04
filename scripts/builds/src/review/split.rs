//! Parts of a diff that each fit a reviewer's input limit.

/// The most bytes a reviewer's system prompt and message may total together.
/// `claude -p` refuses piped input over 10MB; the limit leaves room below it.
pub const INPUT_LIMIT: usize = 9_000_000;

/// Groups <files>, each the text of one file's diff, into parts in order,
/// each part's text at most <room> bytes. A file longer than <room> is a
/// part of its own: it cannot be split by file.
pub fn by_file(files: &[&str], room: usize) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for file in files {
        match parts.last_mut() {
            Some(last) if last.len() + file.len() <= room => last.push_str(file),
            _ => parts.push((*file).to_string()),
        }
    }
    parts
}

#[cfg(test)]
#[path = "split_tests.rs"]
mod tests;
