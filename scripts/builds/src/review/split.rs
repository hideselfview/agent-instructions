//! Parts of a group's diff that each fit one reviewer's prompt.

use crate::review::files::FileDiff;

/// The bytes builds counts as one token when it sizes a prompt. Claude
/// counted about 2.8 bytes per token in bae's review diffs, Swift and string
/// catalogs alike; 2 leaves room for denser text.
const BYTES_PER_TOKEN: usize = 2;

/// The most bytes of system prompt and message builds sends a reviewer whose
/// model reads <context_tokens>: half the context, so that the reviewer has
/// the other half for the files it opens and for its answer.
pub fn prompt_limit(context_tokens: usize) -> usize {
    context_tokens / 2 * BYTES_PER_TOKEN
}

/// Groups <files> into parts in order, each part's diff text at most <room>
/// bytes. A file longer than <room> is a part of its own: builds splits a
/// diff only between files, so no part holds part of a file.
pub fn by_file(files: Vec<FileDiff>, room: usize) -> Vec<Vec<FileDiff>> {
    let mut parts: Vec<(usize, Vec<FileDiff>)> = Vec::new();
    for file in files {
        let size = file.text.len();
        match parts.last_mut() {
            Some((used, part)) if *used + size <= room => {
                *used += size;
                part.push(file);
            }
            _ => parts.push((size, vec![file])),
        }
    }
    parts.into_iter().map(|(_, part)| part).collect()
}

#[cfg(test)]
#[path = "split_tests.rs"]
mod tests;
