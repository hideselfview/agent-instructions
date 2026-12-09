//! Room in a tree's build folders for its next app build. Once an app build
//! has the tree on the commit it builds (app_build.rs `Site::check_out`),
//! before any step runs, builds reads the caps from that commit's
//! `.build-dirs` in the tree, measures each folder of the tree's manifest
//! and books the most one of the last room-makings saw it grow: when the
//! folder and that growth pass the folder's cap, builds deletes cargo's build
//! copies in it, the one no build used for longest first, until they fit, and
//! deletes the folder whole when the copies it may delete are not enough. The
//! build then refills what it needs, mostly from sccache, and the folder ends
//! the build within its cap whenever it grows no more than the booking.
//! Copies that no recent run used go by the record of each kind of `builds
//! cargo` run (runs.rs), the app build's own runs included.
//!
//! The booking is the root's record (`RECORD`): for each folder, its size
//! when the last room-making ended, whether that room-making emptied it, and
//! what it grew between each of the last `GROWTHS_KEPT` room-makings. The
//! next room-making reads the folder's growth as its size now less that size,
//! which counts what other builds in the tree wrote too. A build that refilled a folder
//! room-making emptied grew it by a whole cold build, which one build's
//! changes never take, so its growth is not booked; nor is a folder's first
//! measure, which follows no recorded size.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::profile_dirs;
use super::unit::units_in;
use crate::fail::Result;
use crate::text::human;

/// The file in a checkout's build root that holds the bookings of its build
/// folders.
pub const RECORD: &str = ".builds-room.json";

/// How many of the last builds' growths a booking keeps: the most of them is
/// what it books, so a growth older than these stops counting.
pub const GROWTHS_KEPT: usize = 10;

/// Adds the start <start> of a build or run to <starts>, which keeps the last
/// `GROWTHS_KEPT`.
pub(super) fn keep_start(starts: &mut Vec<i64>, start: i64) {
    starts.push(start);
    let over = starts.len().saturating_sub(GROWTHS_KEPT);
    starts.drain(..over);
}

/// One build folder's booking.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Booking {
    /// The folder's size when the last room-making ended.
    pub left_kib: u64,
    /// Whether that room-making deleted the folder whole.
    pub emptied: bool,
    /// What each of the last builds grew the folder, oldest first, at most
    /// `GROWTHS_KEPT`: None for a build that refilled an emptied folder,
    /// whose growth is not booked.
    pub growths_kib: Vec<Option<u64>>,
}

impl Booking {
    /// The most one of the last builds grew the folder: what the next build
    /// books.
    pub fn grows_kib(&self) -> u64 {
        self.growths_kib
            .iter()
            .flatten()
            .copied()
            .max()
            .unwrap_or(0)
    }

    /// Records the folder's size <size> at the start of a room-making: the
    /// growth of the build since the last one, or no growth when that build
    /// refilled an emptied folder. Either counts as one of the last builds.
    fn measured(&mut self, size: u64) {
        self.growths_kib
            .push((!self.emptied).then(|| size.saturating_sub(self.left_kib)));
        let over = self.growths_kib.len().saturating_sub(GROWTHS_KEPT);
        self.growths_kib.drain(..over);
    }
}

/// The bookings of a root's folders, by the folder's path in the manifest.
pub type Bookings = BTreeMap<String, Booking>;

/// A folder of a checkout's manifest: its path there, where it is, and its
/// cap.
pub struct Folder {
    pub key: String,
    pub path: PathBuf,
    pub cap_kib: u64,
}

/// One build copy that room-making may delete: its paths and when a build
/// last used it.
pub(super) struct Copy {
    paths: Vec<PathBuf>,
    pub(super) used: i64,
    /// When each kind of run last used it (`Unit::kind_uses`).
    pub(super) kinds: Vec<(String, i64)>,
}

/// The build copies in <folder>'s profile folders, the one no build used for
/// longest first.
fn copies_in(folder: &Path) -> Result<Vec<Copy>> {
    let mut copies = Vec::new();
    for profile in profile_dirs(folder)? {
        for unit in units_in(&profile)?.list {
            let Some(used) = unit.last_use()? else {
                crate::fail!(
                    "a build copy in {} has none of its files ({:?}), though the folder was just listed and no build uses it",
                    profile.display(),
                    unit.paths()
                );
            };
            copies.push(Copy {
                paths: unit.paths(),
                used,
                kinds: unit.kind_uses()?,
            });
        }
    }
    copies.sort_by_key(|copy| copy.used);
    Ok(copies)
}

/// What a folder's room-making did to fit its cap.
#[derive(PartialEq, Eq)]
enum Made {
    /// The folder and its booking fit its cap.
    Fits,
    /// It deleted this many build copies, taking this many KiB.
    Copies(usize, u64),
    /// It deleted the folder whole.
    Whole,
}

/// Deletes <copy> and returns the KiB it took.
fn delete_copy(copy: &Copy) -> Result<u64> {
    let freed = crate::usage::measure_many(&copy.paths)?
        .iter()
        .map(|measured| measured.kib)
        .sum::<u64>();
    for path in &copy.paths {
        super::remove(path)?;
    }
    Ok(freed)
}

/// Deletes <folder>'s build copies, the one no build used for longest first,
/// while <more> says to go on, given the next copy and the KiB deleted so
/// far. Returns how many it deleted and the KiB they took.
fn delete_copies(folder: &Path, mut more: impl FnMut(&Copy, u64) -> bool) -> Result<(usize, u64)> {
    let (mut count, mut freed) = (0, 0);
    for copy in copies_in(folder)? {
        if !more(&copy, freed) {
            break;
        }
        freed += delete_copy(&copy)?;
        count += 1;
    }
    Ok((count, freed))
}

/// Deletes each of <folder>'s build copies for which <matches> is true.
/// Returns how many it deleted and the KiB they took.
pub(super) fn delete_matching(
    folder: &Path,
    matches: impl Fn(&Copy) -> bool,
) -> Result<(usize, u64)> {
    let (mut count, mut freed) = (0, 0);
    for copy in copies_in(folder)? {
        if matches(&copy) {
            freed += delete_copy(&copy)?;
            count += 1;
        }
    }
    Ok((count, freed))
}

/// What a deletion says of the <count> build copies, taking <kib>, that it
/// deleted.
pub(super) fn deleted_copies(count: usize, kib: u64) -> String {
    format!(
        "deleted {count} build {} ({})",
        if count == 1 { "copy" } else { "copies" },
        human(kib)
    )
}

/// Makes room in <folder> for one build, by <booking>, the folder's record
/// (None for a folder with none yet, whose growth is not known), and says
/// what it did, nothing when it deleted nothing. Returns the record brought
/// up to date. The caller's build holds the
/// checkout's lock and its guard, so no other build and no deletion uses the
/// folder meanwhile.
pub fn make_room(folder: &Folder, booking: Option<Booking>) -> Result<(String, Booking)> {
    let measure = |path: &Path| -> Result<u64> {
        Ok(crate::usage::measure_many(&[path.to_path_buf()])?[0].kib)
    };
    let size = measure(&folder.path)?;
    let mut booking = match booking {
        Some(mut booking) => {
            booking.measured(size);
            booking
        }
        None => Booking {
            left_kib: size,
            emptied: false,
            growths_kib: Vec::new(),
        },
    };
    let grows = booking.grows_kib();
    let fits = |size: u64| size + grows <= folder.cap_kib;
    let mut left = size;
    let mut made = Made::Fits;
    if !fits(left) {
        let (count, freed) =
            delete_copies(&folder.path, |_, freed| !fits(size.saturating_sub(freed)))?;
        left = size.saturating_sub(freed);
        made = Made::Copies(count, freed);
        if !fits(left) {
            super::remove(&folder.path)?;
            std::fs::create_dir_all(&folder.path).map_err(|error| {
                crate::fail::Fail::Message(format!("creating {}: {error}", folder.path.display()))
            })?;
            made = Made::Whole;
        }
        left = measure(&folder.path)?;
    }
    booking.left_kib = left;
    booking.emptied = made == Made::Whole;
    let mut said = Vec::new();
    match made {
        Made::Fits => {}
        Made::Copies(count, freed) => said.push(format!(
            "{} from {}, the ones no build used for longest, so its next build fits in its {} cap: {} before, {} now, and a build grows it by up to {}",
            deleted_copies(count, freed),
            folder.path.display(),
            human(folder.cap_kib),
            human(size),
            human(left),
            human(grows)
        )),
        Made::Whole => said.push(format!(
            "deleted {} whole ({} before), since a build grows it by up to {} and its cap is {}; the next build refills it",
            folder.path.display(),
            human(size),
            human(grows),
            human(folder.cap_kib)
        )),
    }
    Ok((said.join("; "), booking))
}

/// Makes room in each of <folders>, the capped folders of the build root
/// <root>, with the bookings in the root's record, and writes the record.
/// Returns what it said of each folder it deleted in.
pub fn make_room_in(root: &Path, folders: &[Folder]) -> Result<Vec<String>> {
    let file = root.join(RECORD);
    let mut bookings: Bookings = crate::readings_file::read_value(&file)?;
    let mut said = Vec::new();
    for folder in folders {
        if !folder.path.is_dir() {
            continue;
        }
        let (line, booking) = make_room(folder, bookings.remove(&folder.key))?;
        bookings.insert(folder.key.clone(), booking);
        if !line.is_empty() {
            said.push(line);
        }
    }
    crate::readings_file::write_value(&file, &bookings)?;
    Ok(said)
}

/// The capped folders of the tree whose build root is <root>, with the cap
/// each takes there (`BuildDir::cap`). Fails when the root names no tree that
/// is there: an app build holds its tree, so the tree is there.
pub fn folders_of(places: &crate::places::Places, root: &Path) -> Result<Vec<Folder>> {
    let read = crate::checkout::Root::read(places, root)?;
    let Some(checkout) = read.as_ref().and_then(|read| read.live.as_ref()) else {
        crate::fail!(
            "{} names no tree that is there, though an app build holds its tree",
            root.display()
        );
    };
    Ok(crate::manifest::build_dirs(&checkout.top)?
        .into_iter()
        .map(|entry| Folder {
            path: root.join(&entry.path),
            cap_kib: entry.cap(),
            key: entry.path,
        })
        .collect())
}

/// Makes room in the build folders of <repo>'s tree <name> on this Mac or
/// host for the app build that holds the tree and its guard shared. Returns
/// what room-making said. The build's hold is all the room-making needs: a
/// deletion (a prune, the floor, a relief) takes the guard only when nothing
/// holds it. Room-making never takes the guard exclusively, since on a host
/// the build holds it from another process (host_guard.rs) that waits on
/// this one.
pub fn make_room_holding(
    places: &crate::places::Places,
    repo: &str,
    name: &str,
) -> Result<Vec<String>> {
    let root = places.checkout_root(repo, name);
    make_room_in(&root, &folders_of(places, &root)?)
}

/// `builds units room <repo> <checkout>`: `make_room_holding` on this host
/// for an app build on another Mac that holds the tree, holds its guard here
/// with `builds __hold-guard`, and has checked out the commit it builds
/// there, printing what it said; nothing for a tree with no build root.
/// Takes the guard shared too, which waits only for a deletion.
pub fn cmd_room(places: &crate::places::Places, args: &crate::args::Args) -> Result<()> {
    let [repo, name] = args.positional() else {
        crate::fail!(
            "{}",
            crate::command::Command::Units(crate::command::units::Room).usage_text()
        );
    };
    let Some(_guard) = super::hold_guard_of(places, repo, name)? else {
        return Ok(());
    };
    for line in make_room_holding(places, repo, name)? {
        crate::output::note(line);
    }
    Ok(())
}

#[cfg(test)]
#[path = "room_tests.rs"]
mod tests;
