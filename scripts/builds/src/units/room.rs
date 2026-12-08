//! Room in an app checkout's build folders for its next build. Once a build
//! has checked out the commit it builds (app_build.rs `Site::check_out`),
//! before any step runs, builds reads the caps from that commit's
//! `.build-dirs` in the checkout, measures each folder of the
//! checkout's manifest and books the most one of the last builds grew it: when the
//! folder and that growth pass the folder's cap, builds deletes cargo's build
//! copies in it, the one no build used for longest first, until they fit, and
//! deletes the folder whole when the copies it may delete are not enough. The
//! build then refills what it needs, mostly from sccache, and the folder ends
//! the build within its cap whenever the build grows it no more than one of
//! the last builds did.
//!
//! The booking is the root's record (`RECORD`): for each folder, its size
//! when the last room-making ended, whether that room-making emptied it, and
//! what each of the last `GROWTHS_KEPT` builds grew it. The next room-making
//! reads the folder's growth as its size now less that size, since only
//! builds write an app checkout's folders. A build that refilled a folder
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

/// The file in a checkout's build root that holds when each of its last
/// builds began (`count_build`).
pub const BUILDS: &str = ".builds-builds.json";

/// How many of the last builds' growths a booking keeps: the most of them is
/// what it books, so a growth older than these stops counting.
pub const GROWTHS_KEPT: usize = 10;

/// Records in <root>'s `BUILDS` the start <now> of a build, when <counts> says
/// this room-making starts one, and returns the time before which no copy was
/// used by any of the last `GROWTHS_KEPT` builds: the start of the oldest of
/// them, once the record holds all of them. A copy last used before it was
/// read by none of them.
pub fn count_build(root: &Path, now: i64, counts: Counts) -> Result<Option<i64>> {
    let file = root.join(BUILDS);
    let mut starts: Vec<i64> = crate::readings_file::read_value(&file)?;
    if counts == Counts::Build {
        keep_start(&mut starts, now);
        crate::readings_file::write_value(&file, &starts)?;
    }
    Ok(window_start(&starts))
}

/// Adds the start <start> of a build or run to <starts>, which keeps the last
/// `GROWTHS_KEPT`.
pub(super) fn keep_start(starts: &mut Vec<i64>, start: i64) {
    starts.push(start);
    let over = starts.len().saturating_sub(GROWTHS_KEPT);
    starts.drain(..over);
}

/// The start of the oldest of <starts>, once it holds all `GROWTHS_KEPT`.
pub(super) fn window_start(starts: &[i64]) -> Option<i64> {
    (starts.len() >= GROWTHS_KEPT).then(|| starts[0])
}

/// Whether a room-making starts a build that the record counts, or is
/// another one of a build already counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counts {
    Build,
    SameBuild,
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
/// what it did, nothing when it deleted nothing. It first deletes the copies
/// last used before <unread_before> (`count_build`), if any. Returns the record brought up to date. The caller's build holds the
/// checkout's lock and its guard, so no other build and no deletion uses the
/// folder meanwhile.
pub fn make_room(
    folder: &Folder,
    booking: Option<Booking>,
    unread_before: Option<i64>,
) -> Result<(String, Booking)> {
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
    // The copies none of the last builds in this checkout used are ones no
    // later build reads: a dependency bump or a branch switch superseded
    // them, or the folder's steps no longer run. They go whether or not the
    // folder is over its cap.
    let (unread, unread_kib) = match unread_before {
        Some(before) => delete_copies(&folder.path, |copy, _| copy.used < before)?,
        None => (0, 0),
    };
    let size = size.saturating_sub(unread_kib);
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
    if unread > 0 {
        said.push(format!(
            "{} from {}, which none of its last {GROWTHS_KEPT} builds used",
            deleted_copies(unread, unread_kib),
            folder.path.display()
        ));
    }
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
pub fn make_room_in(
    root: &Path,
    folders: &[Folder],
    now: i64,
    counts: Counts,
) -> Result<Vec<String>> {
    let unread_before = count_build(root, now, counts)?;
    let file = root.join(RECORD);
    let mut bookings: Bookings = crate::readings_file::read_value(&file)?;
    let mut said = Vec::new();
    for folder in folders {
        if !folder.path.is_dir() {
            continue;
        }
        let (line, booking) = make_room(folder, bookings.remove(&folder.key), unread_before)?;
        bookings.insert(folder.key.clone(), booking);
        if !line.is_empty() {
            said.push(line);
        }
    }
    crate::readings_file::write_value(&file, &bookings)?;
    Ok(said)
}

/// The capped folders of the app checkout whose build root is <root>, with
/// the cap each takes there (`BuildDir::cap_in`). Fails when the root names
/// no checkout that is there: a build holds the checkout's lock, so its
/// checkout is there.
pub fn folders_of(places: &crate::places::Places, root: &Path) -> Result<Vec<Folder>> {
    let read = crate::checkout::Root::read(places, root)?;
    let Some(checkout) = read.as_ref().and_then(|read| read.live.as_ref()) else {
        crate::fail!(
            "{} names no checkout that is there, though a build holds its checkout's lock",
            root.display()
        );
    };
    let lane = checkout.app_lane(places)?;
    Ok(crate::manifest::build_dirs(&checkout.top)?
        .into_iter()
        .map(|entry| Folder {
            path: root.join(&entry.path),
            cap_kib: entry.cap_in(lane),
            key: entry.path,
        })
        .collect())
}

/// Makes room in the build folders of <repo>'s app checkout <name> on this
/// Mac or host for the build that holds the checkout's lock and its guard
/// shared. Returns what room-making said. The build's hold is all the
/// room-making needs: the checkout's lock keeps every other build out of its
/// folders, and a deletion (a prune, the floor, a relief) takes the guard
/// only when nothing holds it. Room-making never takes the guard
/// exclusively, since on a host the build holds it from another process
/// (host_guard.rs) that waits on this one.
pub fn make_room_holding(
    places: &crate::places::Places,
    repo: &str,
    name: &str,
    counts: Counts,
) -> Result<Vec<String>> {
    let root = places.checkout_root(repo, name);
    make_room_in(
        &root,
        &folders_of(places, &root)?,
        crate::stuck::now_seconds(),
        counts,
    )
}

/// `builds units room <repo> <checkout> [--same-build]`: `make_room_holding` on this host
/// for a build on this Mac that holds the checkout's lock, holds its guard
/// here with `builds __hold-guard`, and has checked out the commit it builds
/// there, printing what it said; nothing for a checkout with no build root.
/// Takes the guard shared too, which waits only for a deletion. --same-build
/// says the build already made room once in this checkout, so the record
/// does not count another build.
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
    let counts = if args.switch("same-build") {
        Counts::SameBuild
    } else {
        Counts::Build
    };
    for line in make_room_holding(places, repo, name, counts)? {
        crate::output::note(line);
    }
    Ok(())
}

#[cfg(test)]
#[path = "room_tests.rs"]
mod tests;
