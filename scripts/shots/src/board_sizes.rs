//! Measuring the boards of the scenes a capture takes, before the capture,
//! so the harness can draw each scene at its board's size.

use crate::Checker;
use crate::design::{self, DesignSystem};
use crate::names::{Name, Previews};
use crate::render::serve::Tree;
use crate::render::{self, Scales, runtime};
use crate::settings::Settings;
use crate::shots::{ElementList, Size};
use std::collections::BTreeMap;
use std::path::Path;

/// The size in points of the board of each scene in `names`: a screen's is
/// its frame on the canvas, and a component's is its preview cell, drawn by
/// the renderer that draws the boards for the comparison. A size does not
/// depend on the scale, so the boards are drawn at 1. A screen with no frame
/// on the canvas has no entry, which the comparison reports as a missing
/// board. No browser starts when `names` holds no component scene.
pub(crate) fn measure(
    root: &Path,
    checker: &Checker,
    settings: &Settings,
    names: &[Name],
) -> Result<BTreeMap<Name, Size>, String> {
    let frames = design::canvas_frames(root).map_err(|e| e.to_string())?;
    let mut sizes: BTreeMap<Name, Size> = names
        .iter()
        .filter(|name| matches!(name, Name::Screen(_)))
        .filter_map(|name| {
            let frame = frames.get(&name.to_string())?;
            let size = Size {
                width: f64::from(frame.w),
                height: f64::from(frame.h),
            };
            Some((name.clone(), size))
        })
        .collect();
    sizes.extend(components(root, checker, settings, names)?);
    Ok(sizes)
}

/// <sizes> as a harness reads them: `<scene>@<width>x<height>` entries
/// joined by `;`, with no comma, which Apple's test runner would split a
/// test's environment at.
pub(crate) fn entries(sizes: &BTreeMap<Name, Size>) -> String {
    let each: Vec<String> = sizes
        .iter()
        .map(|(name, size)| format!("{name}@{}x{}", size.width, size.height))
        .collect();
    each.join(";")
}

/// The sizes of the component scenes in `names`, measured from their boards.
fn components(
    root: &Path,
    checker: &Checker,
    settings: &Settings,
    names: &[Name],
) -> Result<BTreeMap<Name, Size>, String> {
    let components: Vec<Name> = names
        .iter()
        .filter(|n| matches!(n, Name::Component(_)))
        .cloned()
        .collect();
    if components.is_empty() {
        return Ok(BTreeMap::new());
    }
    let runtime = runtime::check(root).map_err(|e| e.to_string())?;
    let design = DesignSystem::of(root, checker.folders).map_err(|e| e.to_string())?;
    let previews = Previews::of(root)?;
    let tree = Tree {
        root,
        design: &design,
        runtime: runtime.copy.text,
    };
    let scales: Scales = components.iter().map(|n| (n.clone(), 1.0)).collect();
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    render::boards(
        tree,
        settings,
        &previews,
        checker.folders,
        &components,
        &scales,
        scratch.path(),
    )?;
    components
        .into_iter()
        .map(|name| {
            let list = ElementList::load(&scratch.path().join(format!("{name}.json")))
                .map_err(|e| e.to_string())?;
            Ok((name, list.size))
        })
        .collect()
}
