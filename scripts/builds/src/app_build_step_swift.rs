//! The Swift files that xcodebuild compiled in each step of an app build, for
//! each target (app_build_step_swift.sql).
//!
//! xcodebuild prints a line for each file it compiles, once for each
//! architecture: `SwiftCompile normal arm64 /path/File.swift (in target
//! 'BaeKit' from project 'bae')`. It prints another for the same file that
//! names the file's short name first (`Compiling\ File.swift`), and one with
//! no file for the compile as a whole. app_build.rs gives each line of a
//! step's output to a `Read`, puts what it read in the step's record, and
//! app_timing.rs calls `record` in the transaction that writes the run.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use rusqlite::{Transaction, params};

use crate::app_timing::StepRecord;
use crate::db::Sql;
use crate::fail::Result;
use crate::lock::EachLine;

/// The files one target compiled in a step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetFiles {
    pub target: String,
    /// In path order, each once.
    pub files: Vec<String>,
}

/// The words of <text> that no backslash joins: `a\ b c` is `a b` and `c`.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => word.extend(chars.next()),
            c if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// The target and the Swift files a line of xcodebuild's output says it
/// compiled; None for any other line, and for one that names no file.
fn compiled_in(line: &str) -> Option<(String, Vec<String>)> {
    let body = line
        .strip_prefix("SwiftCompile ")
        .or_else(|| line.strip_prefix("CompileSwift "))?;
    let (body, target) = body.rsplit_once(" (in target '")?;
    let target = target.split_once('\'')?.0;
    let files: Vec<String> = words(body)
        .into_iter()
        .skip(2)
        .filter(|word| word.starts_with('/') && word.ends_with(".swift"))
        .collect();
    (!files.is_empty() && !target.is_empty()).then(|| (target.to_string(), files))
}

/// Reads each line of a step's output for the Swift files it compiled.
/// Clones share what they read.
#[derive(Clone, Default)]
pub struct Read(Arc<Mutex<BTreeMap<String, BTreeSet<String>>>>);

impl Read {
    /// Reads one line, without its newline.
    pub fn line(&self, text: &str) {
        if let Some((target, files)) = compiled_in(text) {
            self.0
                .lock()
                .expect("no panic holding it")
                .entry(target)
                .or_default()
                .extend(files);
        }
    }

    /// The reader a run gives each line of the step's output to.
    pub fn each_line(&self) -> EachLine {
        let read = self.clone();
        Arc::new(move |text: &str| read.line(text))
    }

    /// The files each target compiled, in the order of the targets' names.
    pub fn compiled(&self) -> Vec<TargetFiles> {
        self.0
            .lock()
            .expect("no panic holding it")
            .iter()
            .map(|(target, files)| TargetFiles {
                target: target.clone(),
                files: files.iter().cloned().collect(),
            })
            .collect()
    }
}

/// Writes the files each of <steps> compiled, as the steps of run <run_id>,
/// by their position.
pub fn record(tx: &Transaction, run_id: i64, steps: &[StepRecord]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO app_build_step_swift_file (run_id, position, target, file) VALUES (?1, ?2, ?3, ?4)",
        )
        .sql()?;
    for (position, step) in steps.iter().enumerate() {
        for compiled in &step.swift {
            for file in &compiled.files {
                insert
                    .execute(params![run_id, position as i64, compiled.target, file])
                    .sql()?;
            }
        }
    }
    Ok(())
}

/// The files each target compiled in each step of run <run_id> that has
/// some, by the step's position.
#[cfg(test)]
pub fn read(
    db: &rusqlite::Connection,
    run_id: i64,
) -> Result<std::collections::HashMap<u32, Vec<TargetFiles>>> {
    let rows: Vec<(u32, String, String)> = db
        .prepare(
            "SELECT position, target, file FROM app_build_step_swift_file
             WHERE run_id = ?1 ORDER BY position, target, file",
        )
        .sql()?
        .query_map([run_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    let mut found: std::collections::HashMap<u32, Vec<TargetFiles>> = Default::default();
    for (position, target, file) in rows {
        let targets = found.entry(position).or_default();
        match targets.last_mut() {
            Some(last) if last.target == target => last.files.push(file),
            _ => targets.push(TargetFiles {
                target,
                files: vec![file],
            }),
        }
    }
    Ok(found)
}

#[cfg(test)]
#[path = "app_build_step_swift_tests.rs"]
mod tests;
