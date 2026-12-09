//! rustc's dep-info files, in make's format: a rule for each output whose
//! prerequisites are the files the compile read, a rule with no
//! prerequisites for each of those files, and a `# env-dep:NAME=VALUE` line
//! for each variable the crate read with `env!`. rustc writes a space in a
//! path as `\ ` and escapes nothing else.

/// What a dep-info file names, each list sorted once.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DepInfo {
    /// The targets of its rules: the compile's outputs and the files it
    /// read.
    pub targets: Vec<String>,
    /// The prerequisites of its rules: the files the compile read.
    pub read: Vec<String>,
    /// The names of the variables the crate read.
    pub env: Vec<String>,
}

/// The dep-info <text>.
pub fn parse(text: &str) -> DepInfo {
    let mut info = DepInfo::default();
    for line in text.lines() {
        if let Some(variable) = line.strip_prefix("# env-dep:") {
            let name = variable.split_once('=').map_or(variable, |(name, _)| name);
            info.env.push(name.to_string());
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        for word in words(line) {
            match word.strip_suffix(':') {
                Some(target) if !target.is_empty() => info.targets.push(target.to_string()),
                Some(_) => {}
                None => info.read.push(word),
            }
        }
    }
    for list in [&mut info.targets, &mut info.read, &mut info.env] {
        list.sort();
        list.dedup();
    }
    info
}

/// The paths of the dep-info line <line>, split at each space that no
/// backslash escapes.
fn words(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut word = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&' ') => word.push(chars.next().expect("peeked")),
            ' ' => {
                if !word.is_empty() {
                    found.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(c),
        }
    }
    if !word.is_empty() {
        found.push(word);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dep_info_file_names_its_outputs_the_files_read_and_the_variables() {
        let info = parse(
            "/c/t/x.d: src/lib.rs /r/a\\ b.rs\n\n/c/t/libx.rlib: src/lib.rs /r/a\\ b.rs\n\n\
             src/lib.rs:\n/r/a\\ b.rs:\n\n# env-dep:OUT_DIR=/c/t/out\n# env-dep:UNSET\n# checksum:x\n",
        );
        assert_eq!(
            info,
            DepInfo {
                targets: vec![
                    "/c/t/libx.rlib".into(),
                    "/c/t/x.d".into(),
                    "/r/a b.rs".into(),
                    "src/lib.rs".into()
                ],
                read: vec!["/r/a b.rs".into(), "src/lib.rs".into()],
                env: vec!["OUT_DIR".into(), "UNSET".into()],
            }
        );
    }

    #[test]
    fn a_backslash_before_no_space_is_part_of_the_path() {
        assert_eq!(
            parse("/r/a\\#b.rs:\n").targets,
            vec!["/r/a\\#b.rs".to_string()]
        );
    }
}
