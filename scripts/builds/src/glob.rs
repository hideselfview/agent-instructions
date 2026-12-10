//! Matching `/`-separated globs against repo-relative paths, for the design
//! globs (lists/design_paths.rs) and the rules' paths (review/rules.rs). A
//! segment that is `**` alone matches any number of path segments, none
//! included; `*` matches any characters inside one segment, and `?` any one.

/// Does <path>, a path's segments, match <pattern>, a glob's segments, where
/// a `**` segment matches any number of segments?
pub fn segments_match<P: AsRef<str>>(pattern: &[P], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((first, rest)) if first.as_ref() == "**" => {
            (0..=path.len()).any(|skip| segments_match(rest, &path[skip..]))
        }
        Some((first, rest)) => path.split_first().is_some_and(|(name, others)| {
            segment_matches(first.as_ref(), name) && segments_match(rest, others)
        }),
    }
}

/// Does the path segment <name> match the glob segment <pattern>, where `*`
/// matches any characters and `?` any one?
fn segment_matches(pattern: &str, name: &str) -> bool {
    fn go(pattern: &[char], name: &[char]) -> bool {
        match pattern.split_first() {
            None => name.is_empty(),
            Some(('*', rest)) => (0..=name.len()).any(|skip| go(rest, &name[skip..])),
            Some(('?', rest)) => !name.is_empty() && go(rest, &name[1..]),
            Some((c, rest)) => name.first() == Some(c) && go(rest, &name[1..]),
        }
    }
    go(
        &pattern.chars().collect::<Vec<_>>(),
        &name.chars().collect::<Vec<_>>(),
    )
}

#[cfg(test)]
#[path = "glob_tests.rs"]
mod tests;
