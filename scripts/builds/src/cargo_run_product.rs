//! The products of a `cargo build` or `cargo rustc` run that ran on another
//! host: the files cargo made for the checkout's own packages, which the
//! caller then runs, links or packages on this Mac. The run that placed the
//! job on the host asks the host's `builds cargo` for them (`ASK_VARIABLE`),
//! which prints one line that names each (`Products::line`), from cargo's
//! `compiler-artifact` messages. Before the host's worktree goes back to the
//! host, builds copies those files to the same places in this Mac's
//! checkout (`bring_back`), so the run leaves what a run here would.
//!
//! A product is in the worktree's build root, as `target` is, or in the
//! worktree itself; each comes back to the same path under this Mac's build
//! root or checkout.

use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};

/// The variable that has a `builds cargo` run tell the run that started it,
/// on another host, the products cargo made (`Products::line`).
pub const ASK_VARIABLE: &str = "BUILDS_CARGO_PRODUCTS";

/// The start of the line a host's `builds cargo` prints for its products.
pub const MARKER: &str = "builds cargo products: ";

/// The files a run made for the checkout's own packages, each by its path
/// under the worktree's build root or under the worktree.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Products {
    /// The worktree's build root on the host.
    pub root: String,
    /// The worktree's top folder on the host.
    pub top: String,
    /// The products under `root`.
    pub in_root: Vec<String>,
    /// The products under `top` and not under `root`.
    pub in_top: Vec<String>,
}

impl Products {
    /// The products among <files>, the paths cargo named, in the checkout
    /// whose top is <top> and whose build root is <root>. Fails for a file
    /// in neither, which a run on another host could not bring back.
    pub fn of(files: &[PathBuf], top: &Path, root: &Path) -> Result<Products> {
        let real = |path: &Path| {
            std::fs::canonicalize(path).context(|| format!("reading where {} is", path.display()))
        };
        let (real_top, real_root) = (real(top)?, real(root)?);
        let mut products = Products {
            root: real_root.display().to_string(),
            top: real_top.display().to_string(),
            ..Products::default()
        };
        for file in files {
            let path = real(file)?;
            let (named, relative) = match (
                path.strip_prefix(&real_root),
                path.strip_prefix(&real_top),
            ) {
                (Ok(relative), _) => (&mut products.in_root, relative),
                (Err(_), Ok(relative)) => (&mut products.in_top, relative),
                (Err(_), Err(_)) => crate::fail!(
                    "cargo made {}, which is in neither the checkout nor its build root, so no other Mac can hand it back",
                    file.display()
                ),
            };
            let relative = relative.display().to_string();
            if !named.contains(&relative) {
                named.push(relative);
            }
        }
        Ok(products)
    }

    /// The line a host prints.
    pub fn line(&self) -> String {
        crate::text::marked_line(MARKER, self)
    }

    /// The products <line> carries, None for a line without `MARKER`, and
    /// an error for one whose products do not read.
    pub fn in_line(line: &str) -> Option<std::result::Result<Products, String>> {
        let json = line.strip_prefix(MARKER)?;
        Some(crate::text::read_marked(json, line, "the run's products"))
    }
}

/// Copies <products> from the host to the same paths under <root> and <top>,
/// the build root and the top of this Mac's checkout, with <send> making the
/// command that runs a shell script on the host.
pub fn bring_back(
    products: &Products,
    (top, root): (&Path, &Path),
    send: &dyn Fn(&str) -> Result<std::process::Command>,
) -> Result<()> {
    for (from, files, into) in [
        (&products.root, &products.in_root, root),
        (&products.top, &products.in_top, top),
    ] {
        if files.is_empty() {
            continue;
        }
        std::fs::create_dir_all(into).context(|| format!("making {}", into.display()))?;
        let script = format!(
            "cd {} && tar -cf - -- {}",
            crate::host::sh_quote(from),
            files
                .iter()
                .map(|file| crate::host::sh_quote(file))
                .collect::<Vec<_>>()
                .join(" ")
        );
        crate::remote::unpack(
            send(&script)?,
            into,
            &format!("the {} products cargo made in {from}", files.len()),
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "cargo_run_product_tests.rs"]
mod tests;
