//! The mechanical noise builds leaves out of a diff before a reviewer reads
//! it: lines that import, and a removed and added line that differ only by an
//! access modifier or a `Sendable` conformance. `LeftOut` counts everything a
//! diff left out, by kind.
//!
//! A hunk that loses lines becomes one hunk for each stretch that stays, each
//! with its own header, so every line a reviewer reads keeps its line number.

use crate::review::files::hunk_ranges;

/// A kind of line that builds takes out of a diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Lockfile,
    Generated,
    Deletion,
    Import,
    Modifier,
}

impl Kind {
    const ALL: [Kind; 5] = [
        Kind::Lockfile,
        Kind::Generated,
        Kind::Deletion,
        Kind::Import,
        Kind::Modifier,
    ];

    fn words(self) -> &'static str {
        match self {
            Kind::Lockfile => "lockfiles",
            Kind::Generated => "generated files",
            Kind::Deletion => "files and hunks that only delete",
            Kind::Import => "import lines",
            Kind::Modifier => "changes of only an access modifier or a conformance",
        }
    }
}

/// What no reviewer read of a change: the lines and bytes builds took out of
/// its diff, by kind, and the moved files, whose unchanged lines git's diff
/// does not show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    taken: [(usize, usize); Kind::ALL.len()],
    moved: usize,
}

impl LeftOut {
    /// Counts <text>, whole lines of a diff, as <kind>.
    pub fn add(&mut self, kind: Kind, text: &str) {
        let (lines, bytes) = &mut self.taken[kind as usize];
        *lines += text.lines().count();
        *bytes += text.len();
    }

    pub fn add_moved_file(&mut self) {
        self.moved += 1;
    }

    /// What builds left out, in words; None when the diff is whole.
    pub fn report(&self) -> Option<String> {
        let moved = (self.moved > 0).then(|| {
            let files = crate::text::counted(self.moved, "moved file", "moved files");
            format!("the unchanged lines of {files}")
        });
        let kinds: Vec<String> = moved
            .into_iter()
            .chain(Kind::ALL.into_iter().filter_map(|kind| {
                let (lines, bytes) = self.taken[kind as usize];
                (lines > 0).then(|| format!("{} ({lines} lines, {bytes} bytes)", kind.words()))
            }))
            .collect();
        (!kinds.is_empty()).then(|| format!("builds left out of the diff: {}\n", kinds.join("; ")))
    }
}

/// The languages whose imports and modifiers builds reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Swift,
    Kotlin,
    Rust,
}

impl Language {
    pub fn of(path: &str) -> Option<Language> {
        match path.rsplit_once('.')?.1 {
            "swift" => Some(Language::Swift),
            "kt" | "kts" => Some(Language::Kotlin),
            "rs" => Some(Language::Rust),
            _ => None,
        }
    }

    /// Whether <line>, a line of source, only imports.
    fn imports(self, line: &str) -> bool {
        let mut line = line.trim();
        match self {
            Language::Swift => {
                while let Some(rest) = [
                    "@testable ",
                    "@_exported ",
                    "@_implementationOnly ",
                    "@preconcurrency ",
                    "public ",
                    "internal ",
                    "private ",
                    "fileprivate ",
                ]
                .iter()
                .find_map(|before| line.strip_prefix(before))
                {
                    line = rest;
                }
                line.starts_with("import ")
            }
            Language::Kotlin => line.starts_with("import "),
            // `pub use` adds to what a crate offers, so it is no import alone.
            Language::Rust => line.starts_with("use ") && line.ends_with(';'),
        }
    }

    /// Whether <new> is <old> with only access modifiers or a `Sendable`
    /// conformance added or removed.
    fn differ_only_by_modifiers(self, old: &str, new: &str) -> bool {
        let indent = |line: &str| line.len() - line.trim_start().len();
        if indent(old) != indent(new) {
            return false;
        }
        let (old, new) = (tokens(old), tokens(new));
        old != new && self.without_modifiers(&old) == self.without_modifiers(&new)
    }

    /// <tokens> without the access modifiers before a name, and without
    /// `Sendable` in the conformances of a type's declaration.
    fn without_modifiers<'a>(self, tokens: &[&'a str]) -> Vec<&'a str> {
        let name = |at: usize| tokens.get(at).is_some_and(|token| is_word(token));
        let declares_a_type = tokens.iter().any(|token| {
            ["struct", "class", "enum", "actor", "protocol", "extension"].contains(token)
        });
        let mut kept: Vec<&str> = Vec::new();
        let mut at = 0;
        while at < tokens.len() {
            let token = tokens[at];
            let modifier = match self {
                Language::Swift | Language::Kotlin => ["public", "internal"].contains(&token),
                Language::Rust => token == "pub",
            };
            if modifier && name(at + 1) {
                at += 1;
                continue;
            }
            if modifier
                && self == Language::Rust
                && tokens[at + 1..].starts_with(&["(", "crate", ")"])
            {
                at += 4;
                continue;
            }
            if self == Language::Swift && declares_a_type && token == "Sendable" {
                match kept.last() {
                    Some(&",") => {
                        kept.pop();
                        at += 1;
                        continue;
                    }
                    Some(&":") => {
                        if tokens.get(at + 1) == Some(&",") {
                            at += 2;
                        } else {
                            kept.pop();
                            at += 1;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            kept.push(token);
            at += 1;
        }
        kept
    }
}

fn is_word(token: &str) -> bool {
    token.starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

/// <line> cut into words, string literals, a comment's whole rest and single
/// other characters, without the space between them.
fn tokens(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        let rest = &line[start..];
        if rest.starts_with("//") || rest.starts_with("/*") {
            found.push(rest.trim_end());
            break;
        }
        let mut end = start + c.len_utf8();
        if c == '"' {
            let mut escaped = false;
            for (at, c) in chars.by_ref() {
                end = at + c.len_utf8();
                if c == '"' && !escaped {
                    break;
                }
                escaped = c == '\\' && !escaped;
            }
        } else if c.is_alphanumeric() || c == '_' {
            while let Some(&(at, c)) = chars.peek() {
                if !c.is_alphanumeric() && c != '_' {
                    break;
                }
                end = at + c.len_utf8();
                chars.next();
            }
        }
        found.push(&line[start..end]);
    }
    found
}

/// One line of a hunk, with the `\ No newline` line after it, if any.
struct Line {
    sign: char,
    text: String,
}

impl Line {
    /// The line of source, without the diff's sign.
    fn code(&self) -> &str {
        self.text.lines().next().map_or("", |line| &line[1..])
    }
}

/// Which lines of a hunk are noise, by kind: in each run of removed and added
/// lines, those that import, and each removed line with the first later added
/// line that differs from it only by modifiers.
fn noise(language: Language, lines: &[Line]) -> Vec<Option<Kind>> {
    let mut kinds: Vec<Option<Kind>> = lines
        .iter()
        .map(|line| (line.sign != ' ' && language.imports(line.code())).then_some(Kind::Import))
        .collect();
    let mut at = 0;
    while at < lines.len() {
        let end = at
            + lines[at..]
                .iter()
                .take_while(|line| line.sign != ' ')
                .count();
        let side = |sign: char| -> Vec<usize> {
            (at..end)
                .filter(|&i| lines[i].sign == sign && kinds[i].is_none())
                .collect()
        };
        let (removed, added) = (side('-'), side('+'));
        let mut next = 0;
        for old in removed {
            let pair = added[next..].iter().position(|&new| {
                language.differ_only_by_modifiers(lines[old].code(), lines[new].code())
            });
            if let Some(found) = pair {
                kinds[old] = Some(Kind::Modifier);
                kinds[added[next + found]] = Some(Kind::Modifier);
                next += found + 1;
            }
        }
        at = end + 1;
    }
    kinds
}

/// The stretch of a hunk that stays, as it gathers.
#[derive(Default)]
struct Stretch {
    text: String,
    old_start: i64,
    new_start: i64,
    old: i64,
    new: i64,
    changes: bool,
}

impl Stretch {
    /// Adds the stretch to <out> as a hunk of its own, when it changes
    /// anything, with the <heading> of the hunk it comes from.
    fn end(&mut self, out: &mut String, heading: &str) {
        let stretch = std::mem::take(self);
        if !stretch.changes {
            return;
        }
        // git names the line before an empty side.
        let range = |start: i64, count: i64| match count {
            0 => format!("{},0", start - 1),
            _ => format!("{start},{count}"),
        };
        out.push_str(&format!(
            "@@ -{} +{} @@{heading}{}",
            range(stretch.old_start, stretch.old),
            range(stretch.new_start, stretch.new),
            stretch.text
        ));
    }
}

/// <hunk>, one hunk of a diff of a file in <language>, without its noise,
/// counted in <left_out>. A hunk that then adds nothing goes whole, as a hunk
/// that only deletes. Returns the hunk, or the hunks it became; empty when it
/// goes.
pub fn cut(language: Option<Language>, hunk: &str, left_out: &mut LeftOut) -> String {
    let mut parts = hunk.split_inclusive('\n');
    let header = parts.next().unwrap_or_default();
    let mut lines: Vec<Line> = Vec::new();
    for part in parts {
        match (part.chars().next(), lines.last_mut()) {
            (Some('\\'), Some(line)) => line.text.push_str(part),
            // git writes a blank context line with no sign under
            // `diff.suppressBlankEmpty`.
            (Some('\n' | '\r'), _) => lines.push(Line {
                sign: ' ',
                text: part.to_string(),
            }),
            (Some(sign), _) => lines.push(Line {
                sign,
                text: part.to_string(),
            }),
            (None, _) => {}
        }
    }
    let adds = |kinds: &[Option<Kind>]| {
        lines
            .iter()
            .zip(kinds)
            .any(|(line, kind)| line.sign == '+' && kind.is_none())
    };
    let kinds = match language {
        // A hunk that only deletes is counted as one, whatever it deletes.
        Some(language) if lines.iter().any(|line| line.sign == '+') => noise(language, &lines),
        _ => vec![None; lines.len()],
    };
    for (line, kind) in lines.iter().zip(&kinds) {
        if let Some(kind) = kind {
            left_out.add(*kind, &line.text);
        }
    }
    if !adds(&kinds) {
        for (line, kind) in lines.iter().zip(&kinds) {
            if kind.is_none() && line.sign == '-' {
                left_out.add(Kind::Deletion, &line.text);
            }
        }
        return String::new();
    }
    if kinds.iter().all(Option::is_none) {
        return hunk.to_string();
    }
    let (old, new) = hunk_ranges(header).expect("git writes a range for each side of a hunk");
    // An empty side's header names the line before it.
    let (mut old, mut new) = (
        old.start + i64::from(old.count == 0),
        new.start + i64::from(new.count == 0),
    );
    let heading = header
        .splitn(3, "@@")
        .nth(2)
        .expect("a hunk header closes with @@");
    let mut text = String::new();
    let mut stretch = Stretch::default();
    for (line, kind) in lines.iter().zip(&kinds) {
        let (in_old, in_new) = (line.sign != '+', line.sign != '-');
        if kind.is_some() {
            stretch.end(&mut text, heading);
        } else {
            if stretch.text.is_empty() {
                stretch.old_start = old;
                stretch.new_start = new;
            }
            stretch.text.push_str(&line.text);
            stretch.old += i64::from(in_old);
            stretch.new += i64::from(in_new);
            stretch.changes |= line.sign != ' ';
        }
        old += i64::from(in_old);
        new += i64::from(in_new);
    }
    stretch.end(&mut text, heading);
    text
}

#[cfg(test)]
#[path = "noise_tests.rs"]
mod tests;
