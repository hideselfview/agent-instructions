//! How a `builds cargo` run ended (cargo_run_outcome.sql): passed, failed or
//! stopped, the tests it reported failed, and an excerpt of its output that
//! says why (output_excerpt.rs). A `Watch` reads each line of cargo's output as builds passes it
//! through (`Tee`), and cargo_run.rs writes the outcome with the run.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::output_excerpt::Excerpt;
use crate::run_end::RunEnd;

/// How a run ended, the tests it reported failed and why.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
    pub ended: RunEnd,
    /// In the order cargo first reported them.
    pub failed: Vec<String>,
    pub excerpt: Option<String>,
}

impl Outcome {
    /// A run that passed and printed nothing, for tests that record runs.
    #[cfg(test)]
    pub fn passed() -> Outcome {
        Outcome {
            ended: RunEnd::Passed,
            failed: Vec::new(),
            excerpt: None,
        }
    }
}

/// What a `Watch` read of cargo's output.
#[derive(Default)]
struct Read {
    failed: Vec<String>,
    excerpt: Excerpt,
    /// The tests nextest reported finished, with their times.
    tests: Vec<crate::test_times::TestTime>,
    /// Why a line that ends a test gave no time.
    unread: Vec<String>,
    /// What to do once cargo says it has compiled (`Watch::when_compiled`).
    when_compiled: Option<Box<dyn FnOnce() + Send>>,
    /// Reads the units from cargo's stderr (`Watch::reading_units`).
    units: Option<crate::cargo_run_unit::Reader>,
    /// The units a host's `builds cargo` printed it had read.
    hosted_units: Option<std::result::Result<crate::cargo_run_unit::Units, String>>,
    /// The files each of cargo's `compiler-artifact` messages named, with
    /// the manifest of the package it made them for.
    made: Vec<(PathBuf, Vec<PathBuf>)>,
    /// The first `compiler-artifact` message that named no manifest or
    /// files.
    unread_artifact: Option<String>,
    /// The figures a host's `builds cargo` printed of what cargo used there
    /// (cargo_run_cores.rs).
    used: Option<std::result::Result<crate::cargo_run_cores::Used, String>>,
    /// The products a host's `builds cargo` printed it had made.
    hosted_products: Option<std::result::Result<crate::cargo_run_product::Products, String>>,
}

/// Reads cargo's output line by line, from every stream builds passes
/// through. Clones share what they read.
#[derive(Clone, Default)]
pub struct Watch(Arc<Mutex<Read>>);

/// The test a line of cargo test's or nextest's output reports failed: `test
/// a::b ... FAILED` from cargo test, `FAIL [ 0.1s] (1/5) crate a::b` or
/// `TIMEOUT [ ...` from nextest, whose test name is the line's last word.
pub fn failed_test(line: &str) -> Option<&str> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("test ")
        && let Some(name) = rest.strip_suffix(" ... FAILED")
    {
        return Some(name.trim());
    }
    crate::test_times::nextest_end(line)
        .filter(|end| !end.passed)
        .map(|end| end.name)
}

/// <text> without the terminal's color codes (`ESC [ ... m` and the other
/// control sequences of that form) that `json-diagnostic-rendered-ansi` puts
/// in a rendered diagnostic.
pub fn without_colors(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            plain.push(c);
            continue;
        }
        if chars.next() == Some('[') {
            // A sequence ends at its first byte in @ to ~.
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
    }
    plain
}

/// Whether <line> says cargo has compiled everything: its JSON message
/// `build-finished`, or the `Finished` line it prints to stderr.
fn compiled(line: &str) -> bool {
    line.contains(r#""reason":"build-finished""#) || line.trim_start().starts_with("Finished ")
}

impl Watch {
    /// Runs <then> when a line says cargo has compiled; the watch drops it
    /// unrun when the run ends first.
    pub fn when_compiled(&self, then: impl FnOnce() + Send + 'static) {
        self.0.lock().expect("no panic holding it").when_compiled = Some(Box::new(then));
    }

    /// Reads one line of output, its newline included or not.
    pub fn line(&self, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim_end_matches(['\n', '\r']);
        let mut read = self.0.lock().expect("no panic holding it");
        if let Some(used) = crate::cargo_run_cores::Used::in_line(text) {
            read.used = Some(used);
            return;
        }
        if let Some(hosted) = crate::cargo_run_unit::Units::in_line(text) {
            read.hosted_units = Some(hosted);
            return;
        }
        if let Some(hosted) = crate::cargo_run_product::Products::in_line(text) {
            read.hosted_products = Some(hosted);
            return;
        }
        if compiled(text)
            && let Some(then) = read.when_compiled.take()
        {
            then();
        }
        if let Some(test) = failed_test(text)
            && !read.failed.iter().any(|known| known == test)
        {
            read.failed.push(test.to_string());
        }
        match crate::test_times::nextest_line(text) {
            Ok(Some(test)) => read.tests.push(test),
            Ok(None) => {}
            Err(error) => read.unread.push(error.text()),
        }
        read.excerpt.line(text);
    }

    /// Reads one of cargo's JSON messages, which builds passes on to a caller
    /// that asked for them: a compiler message's rendered text, line by line
    /// and without its colors, as cargo prints it on stderr when no format is
    /// named, and the message that says cargo has compiled. Every other
    /// message says nothing of how the run ends.
    /// <message> is the message cargo printed as <line>. A compiler message
    /// without its rendered text, which cargo always gives, is reported on
    /// stderr, since the run's excerpt then lacks its error.
    pub fn message(&self, message: &serde_json::Value, line: &[u8]) {
        match message["reason"].as_str() {
            Some("compiler-message") => match message["message"]["rendered"].as_str() {
                Some(rendered) => {
                    for line in without_colors(rendered).lines() {
                        self.line(line.as_bytes());
                    }
                }
                None => crate::output::note(format!(
                    "builds read no rendered text in this compiler message of cargo's, so the run's record lacks it: {}",
                    String::from_utf8_lossy(line).trim_end()
                )),
            },
            Some("build-finished") => self.line(line),
            Some("compiler-artifact") => self.artifact(message, line),
            _ => {}
        }
    }

    /// Keeps the files that <message>, a `compiler-artifact` message cargo
    /// printed as <line>, names, with the manifest of their package; one
    /// without its manifest or its files, which cargo always gives, is kept
    /// as unread (`made_in`).
    pub fn artifact(&self, message: &serde_json::Value, line: &[u8]) {
        let manifest = message["manifest_path"].as_str();
        let files: Option<Vec<PathBuf>> = message["filenames"].as_array().and_then(|files| {
            files
                .iter()
                .chain(message.get("executable").filter(|value| !value.is_null()))
                .map(|file| file.as_str().map(PathBuf::from))
                .collect()
        });
        let mut read = self.0.lock().expect("no panic holding it");
        match (manifest, files) {
            (Some(manifest), Some(files)) => read.made.push((PathBuf::from(manifest), files)),
            _ => {
                read.unread_artifact
                    .get_or_insert_with(|| String::from_utf8_lossy(line).trim_end().to_string());
            }
        }
    }

    /// The files cargo made for the packages whose manifests are in the
    /// checkout <top>, from its `compiler-artifact` messages. Fails when a
    /// message did not name its manifest and files.
    pub fn made_in(&self, top: &std::path::Path) -> Result<Vec<PathBuf>> {
        let read = self.0.lock().expect("no panic holding it");
        if let Some(line) = &read.unread_artifact {
            crate::fail!(
                "cargo printed a compiler-artifact message without its manifest_path and filenames, so builds cannot tell which products to bring back: {line}"
            );
        }
        let mut files: Vec<PathBuf> = Vec::new();
        for (manifest, made) in &read.made {
            if manifest.starts_with(top) {
                for file in made {
                    if !files.contains(file) {
                        files.push(file.clone());
                    }
                }
            }
        }
        Ok(files)
    }

    /// The figures of what cargo used that a host's `builds cargo` printed:
    /// None when it printed none, and an error when they did not read.
    pub fn used(&self) -> Option<std::result::Result<crate::cargo_run_cores::Used, String>> {
        self.0.lock().expect("no panic holding it").used.clone()
    }

    /// What a host's `builds cargo` printed of the products it made; None
    /// when it printed none, and an error when they did not read.
    pub fn hosted_products(
        &self,
    ) -> Option<std::result::Result<crate::cargo_run_product::Products, String>> {
        self.0
            .lock()
            .expect("no panic holding it")
            .hosted_products
            .clone()
    }

    /// The tests the run reported finished, with their times, in the order
    /// they finished, and why each line that ends a test gave no time.
    pub fn tests(&self) -> (Vec<crate::test_times::TestTime>, Vec<String>) {
        let read = self.0.lock().expect("no panic holding it");
        (read.tests.clone(), read.unread.clone())
    }

    /// Starts reading the units of the run from the lines of cargo's stderr
    /// that `Tee::of_stderr` gives `unit_line`.
    pub fn reading_units(&self) {
        self.0.lock().expect("no panic holding it").units =
            Some(crate::cargo_run_unit::Reader::default());
    }

    /// Reads one line of cargo's stderr for the units, when the watch
    /// `reading_units`.
    fn unit_line(&self, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim_end_matches(['\n', '\r']);
        if let Some(units) = self.0.lock().expect("no panic holding it").units.as_mut() {
            units.line(text);
        }
    }

    /// What the watch read of the run's own verbose output, when it
    /// `reading_units`; an error when a line did not read.
    pub fn local_units(&self) -> Option<std::result::Result<crate::cargo_run_unit::Units, String>> {
        let read = self.0.lock().expect("no panic holding it");
        read.units
            .as_ref()
            .map(crate::cargo_run_unit::Reader::units)
    }

    /// What a host's `builds cargo` printed of its units; None when it
    /// printed none, and an error when they did not read.
    pub fn hosted_units(
        &self,
    ) -> Option<std::result::Result<crate::cargo_run_unit::Units, String>> {
        self.0
            .lock()
            .expect("no panic holding it")
            .hosted_units
            .clone()
    }

    /// How the run ended, given cargo's exit <code>.
    pub fn outcome(&self, code: i32) -> Outcome {
        let read = self.0.lock().expect("no panic holding it");
        let ended = RunEnd::of_code(code);
        Outcome {
            ended,
            failed: read.failed.clone(),
            excerpt: (ended != RunEnd::Passed)
                .then(|| read.excerpt.text())
                .flatten(),
        }
    }
}

/// A writer that passes every byte on to <inner> and each whole line to a
/// `Watch`.
pub struct Tee<W: Write> {
    inner: W,
    watch: Watch,
    partial: Vec<u8>,
    /// How the stream's lines tell the units of the run
    /// (`Tee::of_stderr`).
    verbosity: crate::cargo_run_unit::Verbosity,
}

impl<W: Write> Tee<W> {
    pub fn new(inner: W, watch: Watch) -> Tee<W> {
        Tee {
            inner,
            watch,
            partial: Vec::new(),
            verbosity: crate::cargo_run_unit::Verbosity::Unread,
        }
    }

    /// This writer, for cargo's stderr in a run of <verbosity>: it gives the
    /// watch each line to read the units from, and, when builds added `-v`,
    /// keeps the lines that `-v` adds off <inner>.
    pub fn of_stderr(mut self, verbosity: crate::cargo_run_unit::Verbosity) -> Tee<W> {
        self.verbosity = verbosity;
        self
    }
}

/// Takes cargo's messages for a run whose caller named no format: they pass
/// on to no one, and <watch> keeps the files each `compiler-artifact`
/// message names (`Watch::artifact`).
pub struct WatchedArtifacts(pub Watch);

impl crate::units::record::Messages for WatchedArtifacts {
    fn message(&mut self, line: &[u8], message: &serde_json::Value) {
        if message["reason"].as_str() == Some("compiler-artifact") {
            self.0.artifact(message, line);
        }
    }
}

/// Passes cargo's JSON messages on to <inner>, for a caller that asked cargo
/// for them, and gives a `Watch` what each says. The watch reads every
/// message even after a write failed.
pub struct PassedMessages<W: Write> {
    inner: W,
    watch: Watch,
    open: bool,
}

impl<W: Write> PassedMessages<W> {
    pub fn new(inner: W, watch: Watch) -> PassedMessages<W> {
        PassedMessages {
            inner,
            watch,
            open: true,
        }
    }
}

impl<W: Write> crate::units::record::Messages for PassedMessages<W> {
    fn message(&mut self, line: &[u8], message: &serde_json::Value) {
        self.watch.message(message, line);
        if self.open && (self.inner.write_all(line).is_err() || self.inner.flush().is_err()) {
            self.open = false;
        }
    }
}

impl<W: Write> Tee<W> {
    /// Gives each whole line of <buf> to the watch, then, when <print> is
    /// set, writes <buf> to the inner writer: the watch reads every line
    /// even after a write failed.
    pub fn write_all_watched(&mut self, buf: &[u8], print: bool) -> std::io::Result<()> {
        self.watch_bytes(buf);
        if print {
            self.inner.write_all(buf)?;
            self.inner.flush()?;
        }
        Ok(())
    }

    fn watch_bytes(&mut self, buf: &[u8]) {
        for byte in buf {
            self.partial.push(*byte);
            if *byte == b'\n' {
                if self.verbosity != crate::cargo_run_unit::Verbosity::Unread {
                    self.watch.unit_line(&self.partial);
                }
                self.watch.line(&self.partial);
                self.partial.clear();
            }
        }
    }
}

impl<W: Write> Write for Tee<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // What cargo used on a host, the units the host read and the
        // products it made are for builds, not for the caller.
        if buf.starts_with(crate::cargo_run_cores::MARKER.as_bytes())
            || buf.starts_with(crate::cargo_run_unit::MARKER.as_bytes())
            || buf.starts_with(crate::cargo_run_product::MARKER.as_bytes())
        {
            self.watch_bytes(buf);
            return Ok(buf.len());
        }
        // So are the lines that builds' own `-v` added.
        if self.verbosity == crate::cargo_run_unit::Verbosity::Added
            && crate::cargo_run_unit::added_by_verbose(buf)
        {
            self.watch.unit_line(buf);
            return Ok(buf.len());
        }
        let written = self.inner.write(buf)?;
        self.watch_bytes(&buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl<W: Write> Drop for Tee<W> {
    fn drop(&mut self) {
        if !self.partial.is_empty() {
            self.watch.line(&self.partial);
        }
    }
}

/// Records how run <run> ended.
pub fn record(db: &Connection, run: i64, outcome: &Outcome) -> Result<()> {
    db.execute(
        "INSERT INTO builds_cargo_run_outcome (run_id, outcome, excerpt) VALUES (?1, ?2, ?3)",
        params![run, outcome.ended.word(), outcome.excerpt],
    )
    .sql()?;
    for test in &outcome.failed {
        db.execute(
            "INSERT INTO builds_cargo_run_failed_test (run_id, test) VALUES (?1, ?2)",
            params![run, test],
        )
        .sql()?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "cargo_run_outcome_tests.rs"]
mod tests;
