//! Which warnings of a pair the before run's warnings of the scene cover.
//!
//! A warning covers another when both are of one kind about one element (and
//! for a colour, one part or one side of it), and the other is no farther from
//! the board, within the comparison's own tolerance for that measure: a
//! length is between the board's and the covering warning's, and a colour
//! differs no more. A foreground colour is the covering one's colour. A region
//! lies inside the covering region and differs no more.
//!
//! Each before warning covers one warning of the pair, so a second element
//! with the same words shows as new. A region is an area of the picture and
//! no element, so one before region covers every region inside it.

use crate::compare::colour::{Lab, delta_e};
use crate::compare::{DELTA_E_TOLERANCE, EDGE_TOLERANCE, FONT_SIZE_TOLERANCE};
use crate::findings_file::{Element, What};

/// Whether <now>, a signed difference of the shot from the board, is no
/// farther from the board than <had> and on its side of the board, within
/// <tolerance>.
fn no_farther(now: f64, had: f64, tolerance: f64) -> bool {
    now >= had.min(0.0) - tolerance && now <= had.max(0.0) + tolerance
}

/// The colour a record names as `#RRGGBB` (compare/colour.rs `hex`).
fn lab(text: &str) -> Lab {
    let channel = |at: usize| {
        text.get(at..at + 2)
            .and_then(|digits| u8::from_str_radix(digits, 16).ok())
            .unwrap_or_else(|| panic!("a record's colour is #RRGGBB, not {text:?}"))
    };
    Lab::of([channel(1), channel(3), channel(5)])
}

impl What {
    /// The board's element a warning names; none for a finding or a warning
    /// about the frame or an area of the picture.
    pub(super) fn warned_element(&self) -> Option<&Element> {
        match self {
            Self::Moved { element, .. }
            | Self::Resized { element, .. }
            | Self::FontSize { element, .. }
            | Self::FontWeight { element, .. }
            | Self::Colour { element, .. }
            | Self::ForegroundColour { element, .. }
            | Self::TextColourUnavailable { element } => Some(element),
            _ => None,
        }
    }

    /// Whether <self>, a before run's warning, covers the warning <now>.
    fn covers_warning(&self, now: &What) -> bool {
        match (self, now) {
            (
                Self::FrameOffset { dx, dy },
                Self::FrameOffset {
                    dx: now_dx,
                    dy: now_dy,
                },
            ) => {
                no_farther(*now_dx, *dx, EDGE_TOLERANCE) && no_farther(*now_dy, *dy, EDGE_TOLERANCE)
            }
            (
                Self::Moved { element, dx, dy },
                Self::Moved {
                    element: now,
                    dx: now_dx,
                    dy: now_dy,
                },
            )
            | (
                Self::Resized {
                    element,
                    dw: dx,
                    dh: dy,
                },
                Self::Resized {
                    element: now,
                    dw: now_dx,
                    dh: now_dy,
                },
            ) => {
                element == now
                    && no_farther(*now_dx, *dx, EDGE_TOLERANCE)
                    && no_farther(*now_dy, *dy, EDGE_TOLERANCE)
            }
            (
                Self::FontSize {
                    element,
                    board,
                    shot,
                },
                Self::FontSize {
                    element: now,
                    board: now_board,
                    shot: now_shot,
                },
            ) => {
                element == now
                    && no_farther(now_shot - now_board, shot - board, FONT_SIZE_TOLERANCE)
            }
            (
                Self::FontWeight {
                    element,
                    board,
                    shot,
                },
                Self::FontWeight {
                    element: now,
                    board: now_board,
                    shot: now_shot,
                },
            ) => {
                let difference = |board: u32, shot: u32| f64::from(shot) - f64::from(board);
                element == now
                    && no_farther(
                        difference(*now_board, *now_shot),
                        difference(*board, *shot),
                        0.0,
                    )
            }
            (
                Self::Colour {
                    element,
                    part,
                    delta,
                    ..
                },
                Self::Colour {
                    element: now,
                    part: now_part,
                    delta: now_delta,
                    ..
                },
            ) => element == now && part == now_part && *now_delta <= delta + DELTA_E_TOLERANCE,
            (
                Self::ForegroundColour {
                    element,
                    side,
                    colour,
                },
                Self::ForegroundColour {
                    element: now,
                    side: now_side,
                    colour: now_colour,
                },
            ) => {
                element == now
                    && side == now_side
                    && delta_e(lab(colour), lab(now_colour)) <= DELTA_E_TOLERANCE
            }
            (
                Self::TextColourUnavailable { element },
                Self::TextColourUnavailable { element: now },
            ) => element == now,
            (
                Self::Region {
                    x,
                    y,
                    width,
                    height,
                    delta,
                },
                Self::Region {
                    x: now_x,
                    y: now_y,
                    width: now_width,
                    height: now_height,
                    delta: now_delta,
                },
            ) => {
                *now_x >= x - EDGE_TOLERANCE
                    && *now_y >= y - EDGE_TOLERANCE
                    && now_x + now_width <= x + width + EDGE_TOLERANCE
                    && now_y + now_height <= y + height + EDGE_TOLERANCE
                    && *now_delta <= delta + DELTA_E_TOLERANCE
            }
            (Self::WindowCorners, Self::WindowCorners) => true,
            _ => false,
        }
    }
}

/// Gives the warning at <at> of <now> a before warning of <had> that covers
/// it, moving earlier warnings to other before warnings that cover them when
/// that frees one: <holder> says which warning each before warning covers,
/// and <tried> which of them this search already asked.
fn cover(
    at: usize,
    now: &[What],
    had: &[&What],
    holder: &mut [Option<usize>],
    tried: &mut [bool],
) -> bool {
    for (slot, before) in had.iter().enumerate() {
        if tried[slot] || !before.covers_warning(&now[at]) {
            continue;
        }
        tried[slot] = true;
        if holder[slot].is_none_or(|other| cover(other, now, had, holder, tried)) {
            holder[slot] = Some(at);
            return true;
        }
    }
    false
}

/// The positions in <now> of the warnings that no warning of <had> covers,
/// with as many covered as <had> can cover at once.
pub(super) fn uncovered(had: &[What], now: &[What]) -> Vec<usize> {
    let (areas, singles): (Vec<&What>, Vec<&What>) = had
        .iter()
        .partition(|warning| matches!(warning, What::Region { .. }));
    let mut holder = vec![None; singles.len()];
    (0..now.len())
        .filter(|&at| {
            if matches!(now[at], What::Region { .. }) {
                !areas.iter().any(|area| area.covers_warning(&now[at]))
            } else {
                !cover(
                    at,
                    now,
                    &singles,
                    &mut holder,
                    &mut vec![false; singles.len()],
                )
            }
        })
        .collect()
}
