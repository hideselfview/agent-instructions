//! Regions: what the text checks do not compare (icons, dividers, images and
//! what a control draws inside its box), compared as pictures. A grid over the
//! aligned pictures outside the boxes of the texts those checks compare; a
//! cell whose mean difference passes the tolerance is marked, and neighbouring
//! marked cells merge into rectangles.

use super::colour::{Lab, Rgb, delta_e, pixel};
use super::components::components;
use super::normalize::entries;
use super::window::Window;
use super::{DELTA_E_TOLERANCE, PictureSide, REGION_CELL, Side};
use crate::shots::{Bounds, Element, Picture, Role};

/// Two pictures are alike when no pixel is more than this many levels (a
/// channel's level is 0 to 255) outside the range of the other picture's
/// pixels near it, and those distances average [`RESIDUAL_LEVELS`] or fewer:
/// ink in the same places on both sides, differing by the antialiasing of its
/// edges or a colour rounded by a level, which neither the board nor the app
/// can change. Against the board, a pixel's neighbourhood reaches one point
/// (`Placed::difference`), since two renderers smooth the same glyphs and
/// shapes up to a point apart; between two shots of the app, it reaches one
/// pixel (`apart`).
pub(super) const EDGE_LEVELS: u8 = 48;
/// The mean difference, in levels, of a region that is alike.
pub(super) const RESIDUAL_LEVELS: f64 = 2.0;
/// How far, in points, content may be from where the before run's shot drew it
/// and still count as the same content, moved.
pub(super) const SHIFT_POINTS: f64 = 4.0;

/// A marked area of the board's frame, in points.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Region {
    pub(crate) bounds: Bounds,
    /// The greatest mean difference of a cell in it.
    pub(crate) delta: f64,
    /// The grid cells (columns and rows) that make it up, which are not
    /// every cell of its bounds.
    pub(crate) cells: Vec<(usize, usize)>,
}

/// Whether `bounds` meets the cell at (`x`, `y`).
fn meets(bounds: Bounds, x: f64, y: f64) -> bool {
    bounds.x < x + REGION_CELL
        && bounds.x + bounds.width > x
        && bounds.y < y + REGION_CELL
        && bounds.y + bounds.height > y
}

/// The boxes of the texts of `list` that the text checks compare, moved back
/// by `offset`: the text [`entries`], which leave out a text with no words and
/// a text inside a named control.
fn texts(list: &[Element], offset: (f64, f64)) -> Vec<Bounds> {
    entries(list)
        .into_iter()
        .filter(|entry| entry.kind == Role::Text)
        .map(|entry| &list[entry.index])
        .map(|e| Bounds {
            x: e.bounds.x - offset.0,
            y: e.bounds.y - offset.1,
            ..e.bounds
        })
        .collect()
}

/// The pixels of the two pictures at the point (`px`, `py`) of the board's
/// frame, as (column, row) of each picture: none where the window leaves the
/// point out. The shot's frame is `offset` from the board's.
fn pixels_at(
    board: &Side,
    shot: &Side,
    offset: (f64, f64),
    window: Option<&Window>,
    (px, py): (f64, f64),
) -> Option<[(i64, i64); 2]> {
    if window.is_some_and(|window| {
        !window.compares(PictureSide::Board, board, px, py)
            || !window.compares(PictureSide::Shot, shot, px + offset.0, py + offset.1)
    }) {
        return None;
    }
    let at = |scale: f64, shift: (f64, f64)| {
        (
            ((px + shift.0) * scale).floor() as i64,
            ((py + shift.1) * scale).floor() as i64,
        )
    };
    Some([at(board.scale, (0.0, 0.0)), at(shot.scale, offset)])
}

/// The colours of the two pictures at the point (`px`, `py`) of the board's
/// frame, as the picture comparison reads them: none where either picture
/// has no pixel or the window leaves the point out.
fn colours_at(
    board: &Side,
    shot: &Side,
    offset: (f64, f64),
    window: Option<&Window>,
    point: (f64, f64),
) -> Option<(Rgb, Rgb)> {
    colours_of(board, shot, pixels_at(board, shot, offset, window, point)?)
}

/// The colours of the two pictures at the pixels `pixels_at` gives, when both
/// pictures have them.
fn colours_of(board: &Side, shot: &Side, [b, s]: [(i64, i64); 2]) -> Option<(Rgb, Rgb)> {
    Some((
        pixel(board.picture, b.0, b.1)?,
        pixel(shot.picture, s.0, s.1)?,
    ))
}

/// How far each channel of `colour` lies outside the range of that channel
/// over the pixels within <reach> pixels of (`x`, `y`) in `picture`, leaving
/// out positions past its edge.
fn outside_neighbourhood(
    picture: &Picture,
    (x, y): (i64, i64),
    reach: i64,
    colour: Rgb,
) -> [u8; 3] {
    let mut low = [u8::MAX; 3];
    let mut high = [u8::MIN; 3];
    for ny in y - reach..=y + reach {
        for nx in x - reach..=x + reach {
            if let Some(near) = pixel(picture, nx, ny) {
                for channel in 0..3 {
                    low[channel] = low[channel].min(near[channel]);
                    high[channel] = high[channel].max(near[channel]);
                }
            }
        }
    }
    std::array::from_fn(|channel| {
        colour[channel]
            .saturating_sub(high[channel])
            .max(low[channel].saturating_sub(colour[channel]))
    })
}

/// The mean difference of the two pictures over the cell at (`x`, `y`) of the
/// board's frame, sampled every point; the shot's frame is `offset` from the
/// board's.
fn cell_delta(
    board: &Side,
    shot: &Side,
    offset: (f64, f64),
    x: f64,
    y: f64,
    window: Option<&Window>,
) -> Option<f64> {
    let (mut total, mut count) = (0.0, 0);
    let steps = REGION_CELL as i64;
    for dy in 0..steps {
        for dx in 0..steps {
            let point = (x + dx as f64 + 0.5, y + dy as f64 + 0.5);
            if let Some((a, b)) = colours_at(board, shot, offset, window, point) {
                total += delta_e(Lab::of(a), Lab::of(b));
                count += 1;
            }
        }
    }
    (count > 0).then(|| total / f64::from(count))
}

/// How two pictures differ at a pixel of each, in each channel: the larger of
/// how far one's value lies outside the other's range within one pixel of its
/// pixel, either way round. None where a picture has no such pixel.
fn apart(first: (&Picture, (i64, i64)), second: (&Picture, (i64, i64))) -> Option<[u8; 3]> {
    apart_within((first.0, first.1, 1), (second.0, second.1, 1))
}

/// `apart`, with each picture's neighbourhood reaching its own number of
/// pixels from its pixel.
fn apart_within(
    (first, at, first_reach): (&Picture, (i64, i64), i64),
    (second, there, second_reach): (&Picture, (i64, i64), i64),
) -> Option<[u8; 3]> {
    let (a, b) = (pixel(first, at.0, at.1)?, pixel(second, there.0, there.1)?);
    let first_outside = outside_neighbourhood(second, there, second_reach, a);
    let second_outside = outside_neighbourhood(first, at, first_reach, b);
    Some(std::array::from_fn(|channel| {
        first_outside[channel].max(second_outside[channel])
    }))
}

/// A shot placed against the board: its frame is `offset` from the board's,
/// and `window` is the window both pictures draw.
pub(super) struct Placed<'a> {
    pub(super) shot: &'a Side<'a>,
    pub(super) offset: (f64, f64),
    pub(super) window: Option<&'a Window>,
}

/// A scroll view of both shots: the box each shows its content in.
#[derive(Debug, Clone, Copy)]
pub(super) struct ScrollView {
    pub(super) now: Bounds,
    pub(super) base: Bounds,
}

/// The scroll views of a shot, whose boxes are <now>, each with the box of the
/// before shot's, among <base>, that shares the most of it. One that shares
/// none of any is not the before shot's.
pub(super) fn scroll_views(now: &[Bounds], base: &[Bounds]) -> Vec<ScrollView> {
    let shared = |a: &Bounds, b: &Bounds| {
        let across = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
        let down = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
        across.max(0.0) * down.max(0.0)
    };
    now.iter()
        .filter_map(|now| {
            let base = base
                .iter()
                .filter(|base| shared(now, base) > 0.0)
                .max_by(|a, b| shared(now, a).total_cmp(&shared(now, b)))?;
            Some(ScrollView {
                now: *now,
                base: *base,
            })
        })
        .collect()
}

impl Placed<'_> {
    /// How the pictures differ at the point of the board's frame, in each
    /// channel: the larger of how far the board's value lies outside the
    /// shot's range within one point of the pixel it maps to, and how far the
    /// shot's value lies outside the board's range within one point of the
    /// board's pixel. None where the comparison reads no pixel.
    fn difference(&self, board: &Side, point: (f64, f64)) -> Option<[u8; 3]> {
        let [board_pixel, shot_pixel] =
            pixels_at(board, self.shot, self.offset, self.window, point)?;
        apart_within(
            (board.picture, board_pixel, one_point(board)),
            (self.shot.picture, shot_pixel, one_point(self.shot)),
        )
    }

    /// How this shot differs from <other> at the point of the board's frame,
    /// as `difference` measures two pictures. Each channel takes the smaller
    /// of two readings of <other>: at the same point of the board's frame,
    /// where content that moved with the frame is, and at the same place of
    /// the picture, where content that did not move is.
    fn change(&self, other: &Placed, board: &Side, point: (f64, f64)) -> Option<[u8; 3]> {
        let [_, here] = pixels_at(board, self.shot, self.offset, self.window, point)?;
        let read = |offset| {
            let [_, there] = pixels_at(board, other.shot, offset, other.window, point)?;
            apart((self.shot.picture, here), (other.shot.picture, there))
        };
        [read(other.offset), read(self.offset)]
            .into_iter()
            .flatten()
            .reduce(|a, b| std::array::from_fn(|channel| a[channel].min(b[channel])))
    }
}

/// The pixels of <side>'s picture in one point, at least one.
fn one_point(side: &Side) -> i64 {
    (side.scale.round() as i64).max(1)
}

/// The middle of every pixel of the board's picture in the cells (columns and
/// rows of the grid), as points of the board's frame.
fn points<'a>(board: &Side, cells: &'a [(usize, usize)]) -> impl Iterator<Item = (f64, f64)> + 'a {
    let scale = board.scale;
    let steps = (REGION_CELL * scale) as i64;
    cells.iter().flat_map(move |&(column, row)| {
        let left = (column as f64 * REGION_CELL * scale).floor() as i64;
        let top = (row as f64 * REGION_CELL * scale).floor() as i64;
        (0..steps).flat_map(move |dy| {
            (0..steps).map(move |dx| {
                (
                    ((left + dx) as f64 + 0.5) / scale,
                    ((top + dy) as f64 + 0.5) / scale,
                )
            })
        })
    })
}

fn mean(difference: [u8; 3]) -> f64 {
    difference.iter().map(|&d| f64::from(d)).sum::<f64>() / 3.0
}

/// Whether a pixel's difference is more than two edges one pixel apart give.
fn past(difference: [u8; 3]) -> bool {
    difference.iter().any(|&d| d > EDGE_LEVELS)
}

/// Whether <differences>, one for each pixel compared, are only a residual:
/// none is `past`, and they average [`RESIDUAL_LEVELS`] or fewer.
fn alike(mut differences: impl Iterator<Item = [u8; 3]>) -> bool {
    let (mut levels, mut count) = (0.0, 0_u32);
    differences.all(|difference| {
        levels += mean(difference);
        count += 1;
        !past(difference)
    }) && count > 0
        && levels / f64::from(count) <= RESIDUAL_LEVELS
}

/// Whether the pictures of the cells differ only by a residual
/// ([`alike`], `Placed::difference`). Compares every pixel of the board's
/// picture in the cells.
fn residual(board: &Side, shot: &Placed, cells: &[(usize, usize)]) -> bool {
    alike(points(board, cells).filter_map(|point| shot.difference(board, point)))
}

/// Whether the shot <now> differs from the board in the cells where the shot
/// <base> did not, by more than a residual. What a pixel adds is how much
/// farther from the board <now> is than <base>, and no more than the two
/// shots differ there: where the shot stayed the same, within the one pixel
/// that `apart` allows, nothing is new. The cells differ more when a pixel is
/// more than [`EDGE_LEVELS`] from the board where the base's was within them
/// and the shot changed by more than them, or when what the pixels add passes
/// [`RESIDUAL_LEVELS`] on average. Where the base's shot gives no pixel, all
/// of <now>'s difference is new. Cells that differ more in these terms do not
/// when their content only moved (`only_moved`). A pixel at a place of the
/// window where the base's shot has the system's material, whose boxes are
/// <base_materials>, was never compared there, so what <now> shows is seen for
/// the first time and adds nothing.
pub(super) fn differs_more(
    board: &Side,
    now: &Placed,
    base: &Placed,
    scroll_views: &[ScrollView],
    base_materials: &[Bounds],
    cells: &[(usize, usize)],
) -> bool {
    differs_more_in_place(board, now, base, base_materials, cells)
        && !only_moved(board, now, base, scroll_views, cells)
}

/// Whether the shots <now> and <base> draw the area <at> of the window alike
/// ([`alike`]), each read at the same place of its picture.
pub(super) fn drawn_alike(now: &Side, base: &Side, at: Bounds) -> bool {
    let span = |from: f64, length: f64| {
        (from * now.scale).floor() as i64..((from + length) * now.scale).ceil() as i64
    };
    alike(span(at.y, at.height).flat_map(|y| {
        span(at.x, at.width)
            .filter_map(move |x| apart((now.picture, (x, y)), (base.picture, (x, y))))
    }))
}

/// Whether the cells of the shot <now> hold what the shot <base> drew up to
/// [`SHIFT_POINTS`] away, and are no farther from the board than that content
/// was where <base> drew it. Some one shift, across or down by whole pixels,
/// gives every pixel of the cells: each is the base's pixel at its own place,
/// which content that did not move has, or else at that shift, and those
/// distances are a residual ([`alike`]). A pixel the move brought into view
/// takes no part: one that did not stay, in a scroll view of <scroll_views>,
/// whose place at the shift is past that scroll view's box in the base's shot,
/// where the base could draw none of the content.
/// That holds only when some pixel of the cells shows the content moved by the
/// shift.
fn only_moved(
    board: &Side,
    now: &Placed,
    base: &Placed,
    scroll_views: &[ScrollView],
    cells: &[(usize, usize)],
) -> bool {
    let reach = (SHIFT_POINTS * now.shot.scale) as i64;
    (1..=reach)
        .flat_map(|by| [(0, by), (0, -by), (by, 0), (-by, 0)])
        .any(|shift| moved_by(board, now, base, scroll_views, cells, shift))
}

/// `only_moved` for the one <shift>, in pixels from a place of <now> to the
/// place where <base> drew its content.
fn moved_by(
    board: &Side,
    now: &Placed,
    base: &Placed,
    scroll_views: &[ScrollView],
    cells: &[(usize, usize)],
    (across, down): (i64, i64),
) -> bool {
    let scale = now.shot.scale;
    // How far <now> and the base's content are from the board, over the cells.
    let (mut differs, mut had, mut count) = (0.0, 0.0, 0_u32);
    // Whether a pixel shows the content moved, and whether the move brought
    // one into view.
    let (mut moved, mut revealed) = (false, false);
    let holds = |clip: &Bounds, (x, y): (i64, i64)| {
        clip.contains((x as f64 + 0.5) / scale, (y as f64 + 0.5) / scale)
    };
    let content = points(board, cells).filter_map(|point| {
        let difference = now.difference(board, point)?;
        let [_, here] = pixels_at(board, now.shot, now.offset, now.window, point)?;
        let read = |at: (i64, i64)| {
            let change = apart((now.shot.picture, here), (base.shot.picture, at))?;
            Some((at, change))
        };
        let there = (here.0 + across, here.1 + down);
        let stayed = read(here);
        let did_not_stay = stayed.is_none_or(|(_, change)| past(change));
        if did_not_stay
            && scroll_views
                .iter()
                .any(|view| holds(&view.now, here) && !holds(&view.base, there))
        {
            revealed = true;
            return None;
        }
        // The base's pixel at the same place, unless the one at the shift is
        // nearer: a tie is content that did not move.
        let nearest = [stayed, read(there)]
            .into_iter()
            .flatten()
            .min_by(|(_, a), (_, b)| {
                (past(*a), mean(*a))
                    .partial_cmp(&(past(*b), mean(*b)))
                    .expect("means are finite")
            });
        // A pixel the base's picture has at neither place is not its content.
        let Some((from, change)) = nearest else {
            return Some([u8::MAX; 3]);
        };
        moved |= did_not_stay && from == there && !past(change);
        // The point of the board's frame where the base's shot has that pixel.
        let source = (
            (from.0 as f64 + 0.5) / scale - base.offset.0,
            (from.1 as f64 + 0.5) / scale - base.offset.1,
        );
        differs += mean(difference);
        had += base.difference(board, source).map_or(0.0, mean);
        count += 1;
        Some(change)
    });
    alike(content) && (moved || !revealed) && (differs - had) / f64::from(count) <= RESIDUAL_LEVELS
}

/// `differs_more` for content judged where it is.
fn differs_more_in_place(
    board: &Side,
    now: &Placed,
    base: &Placed,
    base_materials: &[Bounds],
    cells: &[(usize, usize)],
) -> bool {
    let was_material = |point: (f64, f64)| {
        let (x, y) = (point.0 + now.offset.0, point.1 + now.offset.1);
        base_materials.iter().any(|at| at.contains(x, y))
    };
    let (mut added, mut count) = (0.0, 0_u32);
    for point in points(board, cells) {
        let Some(difference) = now.difference(board, point) else {
            continue;
        };
        count += 1;
        // Most pixels match the board, and add nothing.
        if difference == [0; 3] || was_material(point) {
            continue;
        }
        let had = base.difference(board, point).unwrap_or([0; 3]);
        let change = now.change(base, board, point).unwrap_or(difference);
        if past(difference) && !past(had) && past(change) {
            return true;
        }
        added += mean(std::array::from_fn(|channel| {
            difference[channel]
                .saturating_sub(had[channel])
                .min(change[channel])
        }));
    }
    count > 0 && added / f64::from(count) > RESIDUAL_LEVELS
}

/// The regions where the pictures differ outside the compared texts and the
/// areas one side's picture alone draws.
pub(super) fn regions(
    board: &Side,
    shot: &Side,
    offset: (f64, f64),
    window: Option<&Window>,
) -> Vec<Region> {
    let left_out: Vec<Bounds> = texts(board.elements, (0.0, 0.0))
        .into_iter()
        .chain(texts(shot.elements, offset))
        .chain(board.unshot.iter().copied())
        .chain(shot.unshot.iter().map(|b| Bounds {
            x: b.x - offset.0,
            y: b.y - offset.1,
            ..*b
        }))
        .collect();
    let width = f64::from(board.picture.width) / board.scale;
    let height = f64::from(board.picture.height) / board.scale;
    let columns = (width / REGION_CELL).ceil() as usize;
    let rows = (height / REGION_CELL).ceil() as usize;
    let mut marked: Vec<Vec<Option<f64>>> = vec![vec![None; columns]; rows];
    for (row, cells) in marked.iter_mut().enumerate() {
        for (column, cell) in cells.iter_mut().enumerate() {
            let (x, y) = (column as f64 * REGION_CELL, row as f64 * REGION_CELL);
            if left_out.iter().any(|b| meets(*b, x, y)) {
                continue;
            }
            *cell =
                cell_delta(board, shot, offset, x, y, window).filter(|d| *d > DELTA_E_TOLERANCE);
        }
    }
    // Neighbouring marked cells (sharing an edge) are one region.
    components(columns, rows, |column, row| marked[row][column].is_some())
        .into_iter()
        .filter(|component| {
            let placed = Placed {
                shot,
                offset,
                window,
            };
            !residual(board, &placed, &component.cells)
        })
        .map(|component| {
            let (left, top, right, bottom) = component.extent();
            let delta = component
                .cells
                .iter()
                .filter_map(|&(column, row)| marked[row][column])
                .fold(0.0, f64::max);
            Region {
                bounds: Bounds {
                    x: left as f64 * REGION_CELL,
                    y: top as f64 * REGION_CELL,
                    width: (right - left + 1) as f64 * REGION_CELL,
                    height: (bottom - top + 1) as f64 * REGION_CELL,
                },
                delta,
                cells: component.cells,
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "regions_tests.rs"]
mod tests;
