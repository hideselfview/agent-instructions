//! The design files the boards render from: the design system the boards
//! load, a board's frame, and the hash of everything a board's picture
//! depends on, which keys the picture in the picture folder (pictures.rs).

use crate::render::preview::{REACT, REACT_DOM};
use crate::settings::Settings;
use boards::{MOCKS, Source, board_path};
use regex::Regex;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The design system's built files, as the hashes name them: their paths in
/// the repo.
const TOKENS: &str = boards::TOKENS_CSS;
const BUNDLE_CSS: &str = "design/system/components/bundle.css";
const BUNDLE_JS: &str = "design/system/components/bundle.js";

#[derive(Debug, thiserror::Error)]
pub(crate) enum DesignError {
    #[error("{0}")]
    Build(#[from] boards::Error),
    #[error("cannot read {path}: {reason}")]
    Unreadable { path: PathBuf, reason: String },
    #[error("{0} is not valid canvas.json: {1}")]
    BadCanvas(PathBuf, String),
    #[error("canvas.json has no board {0}")]
    NoFrame(String),
    #[error("canvas.json has a board {0}, which names no board file (<name>.dc.html)")]
    NoBoardFile(String),
    #[error("{0} does not name a regular board file")]
    NotARegularBoardFile(PathBuf),
    #[error("board {board} imports {part}, but {file} does not exist")]
    MissingPart {
        board: String,
        part: String,
        file: PathBuf,
    },
}

/// A board's frame on the canvas, in points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) struct Frame {
    pub(crate) w: u32,
    pub(crate) h: u32,
}

#[derive(Deserialize)]
struct Canvas {
    boards: BTreeMap<String, Frame>,
}

/// The design system the boards load, built from the repo's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DesignSystem {
    /// The folder the boards load it from, `ds/<namespace>/`.
    pub(crate) namespace: String,
    pub(crate) tokens_css: String,
    pub(crate) bundle_css: String,
    pub(crate) bundle_js: String,
    /// The folder the boards' SF Mono files are served from, which
    /// `tokens_css` has rules for (`boards::fonts`).
    pub(crate) fonts: Option<PathBuf>,
}

impl DesignSystem {
    /// The design system of the repo at <root>, its bundles built in a
    /// scratch folder in the cache of <folders>, with rules for the SF Mono
    /// files in its fonts folder; nothing is written into the repo.
    pub(crate) fn of(root: &Path, folders: &boards::Folders) -> Result<Self, DesignError> {
        let canvas = root.join(boards::CANVAS);
        let index: serde_json::Value = serde_json::from_slice(&read(&canvas)?)
            .map_err(|e| DesignError::BadCanvas(canvas, e.to_string()))?;
        let namespace = boards::design_namespace(&index)?;
        let [tokens_css, bundle_css, bundle_js] = Source::Dir(root).board_design_system(folders)?;
        Ok(Self {
            namespace,
            tokens_css,
            bundle_css,
            bundle_js,
            fonts: folders.fonts.clone(),
        })
    }

    /// The built files under the names the hashes give them.
    fn built(&self) -> [(&'static str, &str); 3] {
        [
            (TOKENS, &self.tokens_css),
            (BUNDLE_CSS, &self.bundle_css),
            (BUNDLE_JS, &self.bundle_js),
        ]
    }
}

/// Runs <use_it> over the design files of the repo at <root> as they are at
/// revision <rev>, written into a scratch folder of <cache> (the design
/// system's inputs and the repo's `.app-build` included).
pub(crate) fn at_revision<T>(
    root: &Path,
    rev: &str,
    cache: &Path,
    use_it: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let source = boards::Source::Commit { repo: root, rev };
    source.check().map_err(|e| e.text())?;
    let mut paths = vec!["design".to_string()];
    paths.extend(
        source
            .design_system_inputs()
            .map_err(|e| e.text())?
            .into_iter()
            .filter(|p| p != "design" && !p.starts_with("design/")),
    );
    if boards::exists_in(root, rev, crate::settings::FILE).map_err(|e| e.text())? {
        paths.push(crate::settings::FILE.to_string());
    }
    boards::in_scratch(cache, |work| {
        boards::export(root, rev, &paths, work, "the design files")?;
        use_it(work).map_err(boards::Error::new)
    })
    .map_err(|e| format!("{rev}: {}", e.text()))
}

fn read(path: &Path) -> Result<Vec<u8>, DesignError> {
    std::fs::read(path).map_err(|e| DesignError::Unreadable {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })
}

/// The boards the design session marks ready to be shot, one name a line.
pub(crate) fn ready_boards(root: &Path) -> Result<Vec<String>, DesignError> {
    let text = String::from_utf8_lossy(&read(&root.join(MOCKS).join("shots.txt"))?).into_owned();
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect())
}

/// Every board's frame from `canvas.json`, by board name. Every entry must
/// refer to a file in the design tree.
pub(crate) fn frames(root: &Path) -> Result<BTreeMap<String, Frame>, DesignError> {
    let frames = canvas_frames(root)?;
    for name in frames.keys() {
        match board_is_file(root, name) {
            Ok(true) => {}
            Ok(false) => return Err(DesignError::NotARegularBoardFile(board_file(root, name))),
            Err(error) => {
                return Err(DesignError::Unreadable {
                    path: board_file(root, name),
                    reason: error.to_string(),
                });
            }
        }
    }
    Ok(frames)
}

pub(crate) fn canvas_frames(root: &Path) -> Result<BTreeMap<String, Frame>, DesignError> {
    let path = root.join(boards::CANVAS);
    let canvas: Canvas = serde_json::from_slice(&read(&path)?)
        .map_err(|e| DesignError::BadCanvas(path, e.to_string()))?;
    canvas
        .boards
        .into_iter()
        .map(
            |(file, frame)| match file.strip_suffix(boards::BOARD_SUFFIX) {
                Some(name) => Ok((name.to_string(), frame)),
                None => Err(DesignError::NoBoardFile(file)),
            },
        )
        .collect()
}

/// The board's frame from `canvas.json`.
pub(crate) fn frame(root: &Path, name: &str) -> Result<Frame, DesignError> {
    canvas_frames(root)?
        .remove(name)
        .ok_or_else(|| DesignError::NoFrame(name.to_string()))
}

/// Whether the screen board's path is a regular file.
pub(crate) fn board_is_file(root: &Path, name: &str) -> std::io::Result<bool> {
    std::fs::metadata(board_file(root, name)).map(|file| file.is_file())
}

/// The file of the board `name`.
fn board_file(root: &Path, name: &str) -> PathBuf {
    root.join(board_path(name))
}

/// The board's file and every part it mounts with `dc-import`, parts of parts
/// included, by name.
fn reached(root: &Path, name: &str) -> Result<BTreeMap<String, PathBuf>, DesignError> {
    let import = Regex::new(r#"<dc-import\s[^>]*?\bname="([^"]+)""#).unwrap();
    let mut files = BTreeMap::new();
    let mut pending = vec![(name.to_string(), name.to_string())];
    let mut seen = BTreeSet::new();
    while let Some((part, importer)) = pending.pop() {
        if !seen.insert(part.clone()) {
            continue;
        }
        let file = board_file(root, &part);
        let present = match board_is_file(root, &part) {
            Ok(is_file) => is_file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(DesignError::Unreadable {
                    path: file,
                    reason: error.to_string(),
                });
            }
        };
        if !present {
            return Err(DesignError::MissingPart {
                board: importer,
                part,
                file,
            });
        }
        let html = String::from_utf8_lossy(&read(&file)?).into_owned();
        for captures in import.captures_iter(&html) {
            pending.push((captures[1].to_string(), part.clone()));
        }
        files.insert(part, file);
    }
    Ok(files)
}

fn feed(hasher: &mut Sha256, label: &str, bytes: &[u8]) {
    hasher.update(label.as_bytes());
    hasher.update([0]);
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// What every board's picture depends on besides its own files: the design
/// system's built files, the browser, the program that draws and reads it, the
/// settings it draws with, and the pixels per point it draws at.
pub(crate) struct Common<'a> {
    pub(crate) design: &'a DesignSystem,
    pub(crate) browser_version: &'a str,
    pub(crate) program_version: &'a str,
    pub(crate) settings: &'a Settings,
    pub(crate) scale: f64,
}

impl Common<'_> {
    fn feed(&self, hasher: &mut Sha256) {
        for (label, text) in self.design.built() {
            feed(hasher, label, text.as_bytes());
        }
        feed(hasher, "browser", self.browser_version.as_bytes());
        feed(hasher, "program", self.program_version.as_bytes());
        let settings = self.settings;
        feed(hasher, "unshot", settings.unshot.join("\n").as_bytes());
        for (label, selector) in [("slot", &settings.slot), ("glyph", &settings.glyph)] {
            if let Some(selector) = selector {
                feed(hasher, label, selector.as_bytes());
            }
        }
        for (label, markers) in [
            ("window", &settings.window),
            ("body class", &settings.body_class),
        ] {
            for (app, marker) in markers {
                feed(hasher, &format!("{label} {}", app.name), marker.as_bytes());
            }
        }
        feed(hasher, "scale", self.scale.to_string().as_bytes());
    }
}

/// What the picture of the screen board `name` depends on: its file and the
/// parts it mounts, its frame on the canvas, the runtime copy, and what every
/// board's picture depends on (`Common`).
pub(crate) fn board_hash(
    root: &Path,
    name: &str,
    runtime_sha256: &str,
    common: &Common,
) -> Result<String, DesignError> {
    let mut hasher = Sha256::new();
    for (part, file) in reached(root, name)? {
        feed(&mut hasher, &format!("board {part}"), &read(&file)?);
    }
    let frame = frame(root, name)?;
    feed(
        &mut hasher,
        "frame",
        format!("{}x{}", frame.w, frame.h).as_bytes(),
    );
    feed(&mut hasher, "runtime", runtime_sha256.as_bytes());
    common.feed(&mut hasher);
    Ok(crate::hex::hex(&hasher.finalize()))
}

/// What the picture of the component shot `name`, which draws the row
/// `state` of <component>'s preview, depends on: the preview page, the shot's
/// name (its platform and state), the copies of React, the marks of a
/// preview's rows, and what every board's picture depends on (`Common`).
pub(crate) fn preview_hash(
    root: &Path,
    name: &str,
    component: &str,
    common: &Common,
) -> Result<String, DesignError> {
    preview_hashed(root, component, Some(name), common)
}

/// What the picture and the instances of the whole preview page of
/// <component> depend on: what `preview_hash` names, without a shot's name.
pub(crate) fn preview_page_hash(
    root: &Path,
    component: &str,
    common: &Common,
) -> Result<String, DesignError> {
    preview_hashed(root, component, None, common)
}

fn preview_hashed(
    root: &Path,
    component: &str,
    shot: Option<&str>,
    common: &Common,
) -> Result<String, DesignError> {
    let mut hasher = Sha256::new();
    let preview = root.join(boards::preview::preview_path(component));
    feed(
        &mut hasher,
        &format!("preview {component}"),
        &read(&preview)?,
    );
    if let Some(shot) = shot {
        feed(&mut hasher, "shot", shot.as_bytes());
    }
    feed(&mut hasher, "react", REACT.as_bytes());
    feed(&mut hasher, "react-dom", REACT_DOM.as_bytes());
    if let Some(marks) = &common.settings.preview {
        feed(
            &mut hasher,
            "preview marks",
            format!("{}\n{}\n{}", marks.row, marks.name, marks.cell).as_bytes(),
        );
    }
    common.feed(&mut hasher);
    Ok(crate::hex::hex(&hasher.finalize()))
}

#[cfg(test)]
#[path = "design_tests.rs"]
pub(crate) mod tests;
