use super::*;
use crate::compare::normalize::tests::element;
use crate::shots::Role;

const GREY: [u8; 3] = [40, 40, 48];
const WHITE: [u8; 3] = [240, 240, 240];

/// A `width` by `height` pixel picture of grey with white squares at the
/// given pixel rectangles (x, y, size).
fn picture(width: u32, height: u32, squares: &[(u32, u32, u32)]) -> Picture {
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let inside = squares
                .iter()
                .any(|(sx, sy, n)| x >= *sx && x < sx + n && y >= *sy && y < sy + n);
            let [r, g, b] = if inside { WHITE } else { GREY };
            pixels.extend([r, g, b, 255]);
        }
    }
    Picture {
        width,
        height,
        pixels,
    }
}

fn side<'a>(elements: &'a [Element], picture: &'a Picture, scale: f64) -> Side<'a> {
    Side {
        elements,
        picture,
        scale,
        unshot: &[],
    }
}

/// Like `picture`, with the given grey in place of the usual one.
fn picture_on(grey: [u8; 3], width: u32, height: u32, squares: &[(u32, u32, u32)]) -> Picture {
    let mut picture = picture(width, height, squares);
    for pixel in picture.pixels.chunks_exact_mut(4) {
        if pixel[..3] == GREY {
            pixel[..3].copy_from_slice(&grey);
        }
    }
    picture
}

/// A shade of the grey that differs from it by a few levels and draws a
/// colour difference past the tolerance.
const SLIGHTLY_OFF: [u8; 3] = [40, 40, 54];

#[test]
fn a_colour_off_by_a_few_levels_under_the_same_ink_marks_no_region() {
    let board = picture(64, 64, &[(20, 20, 8)]);
    let shot = picture_on(SLIGHTLY_OFF, 64, 64, &[(20, 20, 8)]);
    let colour = crate::compare::colour::rgb_delta(GREY, SLIGHTLY_OFF);
    assert!(colour > 3.0, "the test needs a difference past 3: {colour}");
    let found = regions(
        &side(&[], &board, 1.0),
        &side(&[], &shot, 1.0),
        (0.0, 0.0),
        None,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn the_same_square_with_differently_antialiased_edges_marks_no_region() {
    let edge = |grey: u8| {
        let mut picture = picture(64, 64, &[(20, 20, 12)]);
        for y in 20..32_usize {
            for x in 20..32_usize {
                if x == 20 || x == 31 || y == 20 || y == 31 {
                    let at = (y * 64 + x) * 4;
                    picture.pixels[at..at + 3].fill(grey);
                }
            }
        }
        picture
    };
    let (board, shot) = (edge(80), edge(200));
    let found = regions(
        &side(&[], &board, 1.0),
        &side(&[], &shot, 1.0),
        (0.0, 0.0),
        None,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_one_pixel_move_at_two_pixels_to_the_point_marks_no_region() {
    let board = picture(128, 128, &[(41, 40, 16)]);
    let shot = picture(128, 128, &[(42, 40, 16)]);
    let found = regions(
        &side(&[], &board, 2.0),
        &side(&[], &shot, 2.0),
        (0.0, 0.0),
        None,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_move_of_one_point_marks_no_region() {
    // At 2 pixels to the point, two pixels are one point: two renderers draw
    // the same ink that far apart.
    let board = picture(128, 128, &[(41, 40, 16)]);
    let shot = picture(128, 128, &[(43, 40, 16)]);
    let found = regions(
        &side(&[], &board, 2.0),
        &side(&[], &shot, 2.0),
        (0.0, 0.0),
        None,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_shape_drawn_a_point_larger_marks_no_region() {
    // A glyph or corner one renderer draws heavier or rounder: the shot's
    // square reaches two pixels, one point, past the board's on each side.
    let board = picture(128, 128, &[(42, 42, 12)]);
    let shot = picture(128, 128, &[(40, 40, 16)]);
    let found = regions(
        &side(&[], &board, 2.0),
        &side(&[], &shot, 2.0),
        (0.0, 0.0),
        None,
    );
    assert!(found.is_empty(), "{found:?}");
}

/// The regions of a board with a square and a shot with the square moved
/// three pixels across, a point and a half at 2 pixels to the point, over the
/// background `grey`.
fn moved_past_one_point(grey: [u8; 3]) -> Vec<Region> {
    let board = picture(128, 128, &[(41, 40, 16)]);
    let shot = picture_on(grey, 128, 128, &[(44, 40, 16)]);
    regions(
        &side(&[], &board, 2.0),
        &side(&[], &shot, 2.0),
        (0.0, 0.0),
        None,
    )
}

#[test]
fn a_move_past_one_point_marks_its_region() {
    let found = moved_past_one_point(GREY);
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn a_move_past_one_point_over_a_background_a_few_levels_off_marks_its_region() {
    let found = moved_past_one_point(SLIGHTLY_OFF);
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn another_word_in_the_same_box_marks_its_region() {
    // Strokes three pixels wide, as a 13 pt glyph's are at 2 pixels to the
    // point: the board's word has three, the shot's five, in the same box.
    let strokes = |at: &[u32]| {
        let mut picture = picture(128, 128, &[]);
        for &x in at {
            for y in 40..60_usize {
                for dx in 0..3 {
                    let i = (y * 128 + x as usize + dx) * 4;
                    picture.pixels[i..i + 3].copy_from_slice(&WHITE);
                }
            }
        }
        picture
    };
    let board = strokes(&[40, 52, 64]);
    let shot = strokes(&[40, 46, 52, 58, 64]);
    let found = regions(
        &side(&[], &board, 2.0),
        &side(&[], &shot, 2.0),
        (0.0, 0.0),
        None,
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn the_same_shape_in_another_colour_marks_its_region() {
    let board = picture(128, 128, &[(40, 40, 16)]);
    let mut shot = picture(128, 128, &[(40, 40, 16)]);
    for pixel in shot.pixels.chunks_exact_mut(4) {
        if pixel[..3] == WHITE {
            pixel[..3].copy_from_slice(&[240, 120, 120]);
        }
    }
    let found = regions(
        &side(&[], &board, 2.0),
        &side(&[], &shot, 2.0),
        (0.0, 0.0),
        None,
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn equal_pictures_have_no_regions() {
    let p = picture(64, 64, &[(20, 20, 8)]);
    assert!(regions(&side(&[], &p, 1.0), &side(&[], &p, 1.0), (0.0, 0.0), None).is_empty());
}

#[test]
fn a_changed_icon_marks_its_cell() {
    let board = picture(64, 64, &[(20, 20, 8)]);
    let shot = picture(64, 64, &[]);
    let found = regions(
        &side(&[], &board, 1.0),
        &side(&[], &shot, 1.0),
        (0.0, 0.0),
        None,
    );
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].bounds,
        Bounds {
            x: 16.0,
            y: 16.0,
            width: 16.0,
            height: 16.0
        }
    );
    assert!(found[0].delta > 3.0);
}

#[test]
fn neighbouring_cells_merge_into_one_rectangle() {
    let board = picture(64, 64, &[(10, 20, 10), (30, 20, 10)]);
    let shot = picture(64, 64, &[]);
    let found = regions(
        &side(&[], &board, 1.0),
        &side(&[], &shot, 1.0),
        (0.0, 0.0),
        None,
    );
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].bounds,
        Bounds {
            x: 0.0,
            y: 16.0,
            width: 48.0,
            height: 16.0
        }
    );
}

#[test]
fn cells_apart_are_separate_regions() {
    let board = picture(64, 64, &[(2, 2, 8), (50, 50, 8)]);
    let shot = picture(64, 64, &[]);
    let found = regions(
        &side(&[], &board, 1.0),
        &side(&[], &shot, 1.0),
        (0.0, 0.0),
        None,
    );
    assert_eq!(found.len(), 2);
}

/// An element of `role` whose box is the square of `size` at (`at`, `at`).
fn boxed(role: Role, at: f64, size: f64) -> Element {
    let mut boxed = element(role, Some("Go"), None);
    boxed.bounds = Bounds {
        x: at,
        y: at,
        width: size,
        height: size,
    };
    boxed
}

/// The regions of a square that only the board draws, inside a control of
/// `role` that fills both pictures.
fn regions_inside(role: Role) -> Vec<Region> {
    let board = picture(64, 64, &[(20, 20, 8)]);
    let shot = picture(64, 64, &[]);
    let list = [boxed(role, 0.0, 64.0)];
    regions(
        &side(&list, &board, 1.0),
        &side(&list, &shot, 1.0),
        (0.0, 0.0),
        None,
    )
}

#[test]
fn a_difference_inside_a_button_with_no_text_there_marks_its_region() {
    let found = regions_inside(Role::Button);
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn a_difference_inside_a_field_with_no_text_there_marks_its_region() {
    let found = regions_inside(Role::Field);
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn a_difference_inside_a_text_box_in_a_control_is_left_to_the_text_checks() {
    let board = picture(64, 64, &[(20, 20, 8), (50, 50, 8)]);
    let shot = picture(64, 64, &[]);
    let list = [
        boxed(Role::Button, 0.0, 64.0),
        boxed(Role::Text, 18.0, 12.0),
    ];
    let found = regions(
        &side(&list, &board, 1.0),
        &side(&list, &shot, 1.0),
        (0.0, 0.0),
        None,
    );
    let [only] = found.as_slice() else {
        panic!("one region, away from the text: {found:?}");
    };
    assert_eq!((only.bounds.x, only.bounds.y), (48.0, 48.0));
}

#[test]
fn a_text_folded_into_a_named_control_is_compared() {
    let board = picture(64, 64, &[(20, 20, 8)]);
    let shot = picture(64, 64, &[]);
    let mut text = boxed(Role::Text, 18.0, 12.0);
    text.parent = Some(0);
    let list = [boxed(Role::Button, 0.0, 64.0), text];
    let found = regions(
        &side(&list, &board, 1.0),
        &side(&list, &shot, 1.0),
        (0.0, 0.0),
        None,
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn an_image_element_is_compared() {
    let board = picture(64, 64, &[(20, 20, 8)]);
    let shot = picture(64, 64, &[]);
    let mut image = element(Role::Image, Some("Cover"), None);
    image.bounds = Bounds {
        x: 10.0,
        y: 10.0,
        width: 40.0,
        height: 40.0,
    };
    let list = [image];
    let found = regions(
        &side(&list, &board, 1.0),
        &side(&list, &shot, 1.0),
        (0.0, 0.0),
        None,
    );
    assert_eq!(found.len(), 1);
}

#[test]
fn the_frames_are_aligned_by_the_offset_and_pictures_by_their_scale() {
    // The board's square at (20, 20) pt; the shot draws it 4 pt right and
    // 4 pt down at two pixels to the point.
    let board = picture(64, 64, &[(20, 20, 8)]);
    let shot = picture(128, 128, &[(48, 48, 16)]);
    let found = regions(
        &side(&[], &board, 1.0),
        &side(&[], &shot, 2.0),
        (4.0, 4.0),
        None,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn an_area_the_board_marks_as_not_in_the_shot_is_left_out() {
    let board = picture(64, 64, &[(20, 40, 8)]);
    let shot = picture(64, 64, &[]);
    let area = [Bounds {
        x: 0.0,
        y: 32.0,
        width: 64.0,
        height: 32.0,
    }];
    let mut with = side(&[], &board, 1.0);
    with.unshot = &area;
    assert!(regions(&with, &side(&[], &shot, 1.0), (0.0, 0.0), None).is_empty());
    assert_eq!(
        regions(
            &side(&[], &board, 1.0),
            &side(&[], &shot, 1.0),
            (0.0, 0.0),
            None
        )
        .len(),
        1
    );
}

/// Whether a shot of <now> differs in <cells> from a board of <board> where a
/// base shot of <base> did not, all of them 32 pt square at two pixels to the
/// point, each given as its white squares, with the scroll views
/// <scroll_views>.
fn new_since_in(
    scroll_views: &[ScrollView],
    cells: &[(usize, usize)],
    board: &[(u32, u32, u32)],
    base: &[(u32, u32, u32)],
    now: &[(u32, u32, u32)],
) -> bool {
    let [board, base, now] = [board, base, now].map(|squares| picture(64, 64, squares));
    let (board, base, now) = (
        side(&[], &board, 2.0),
        side(&[], &base, 2.0),
        side(&[], &now, 2.0),
    );
    let placed = |shot| Placed {
        shot,
        offset: (0.0, 0.0),
        window: None,
    };
    differs_more(
        &board,
        &placed(&now),
        &placed(&base),
        scroll_views,
        &[],
        cells,
    )
}

/// The cells of a 32 pt square picture.
const ALL_CELLS: [(usize, usize); 4] = [(0, 0), (1, 0), (0, 1), (1, 1)];

/// `new_since_in` over the whole picture, with no scroll view.
fn new_since(board: &[(u32, u32, u32)], base: &[(u32, u32, u32)], now: &[(u32, u32, u32)]) -> bool {
    new_since_in(&[], &ALL_CELLS, board, base, now)
}

#[test]
fn content_that_the_base_drew_two_and_a_half_points_away_is_not_new() {
    // Up and to the left of the base's place, which the board lacks.
    assert!(!new_since(&[], &[(20, 30, 12)], &[(20, 25, 12)]));
    assert!(!new_since(&[], &[(25, 20, 12)], &[(20, 20, 12)]));
}

#[test]
fn content_that_changed_is_new_though_it_also_moved() {
    assert!(new_since(&[], &[(20, 30, 12)], &[(20, 25, 16)]));
}

#[test]
fn content_that_moved_off_the_place_where_it_matched_the_board_is_new() {
    assert!(new_since(&[(20, 30, 12)], &[(20, 30, 12)], &[(20, 25, 12)]));
}

#[test]
fn content_farther_away_than_a_few_points_is_new() {
    assert!(new_since(&[], &[(20, 44, 12)], &[(20, 20, 12)]));
}

#[test]
fn a_difference_beside_pixels_that_stayed_does_not_excuse_a_move_off_the_board() {
    // Below the cells the board draws a square that neither shot has. The
    // pixels above it stayed, so it says nothing of the square that moved off
    // its place.
    let below = (16, 32, 32);
    assert!(new_since_in(
        &[],
        &[(0, 0), (1, 0)],
        &[(4, 15, 8), below],
        &[(4, 15, 8)],
        &[(4, 10, 8)],
    ));
}

#[test]
fn content_past_the_end_of_the_base_s_picture_is_new() {
    // The base's picture is shorter, and the shot draws a square below it.
    let board = picture(64, 64, &[]);
    let base = picture(64, 40, &[(20, 20, 12)]);
    let now = picture(64, 64, &[(20, 15, 12), (20, 50, 12)]);
    let (board, base, now) = (
        side(&[], &board, 2.0),
        side(&[], &base, 2.0),
        side(&[], &now, 2.0),
    );
    let placed = |shot| Placed {
        shot,
        offset: (0.0, 0.0),
        window: None,
    };
    assert!(differs_more(
        &board,
        &placed(&now),
        &placed(&base),
        &[],
        &[],
        &[(0, 0), (1, 0), (0, 1), (1, 1)],
    ));
}

/// A scroll view box 32 pt wide from the top down to <height>.
const fn down_to(height: f64) -> Bounds {
    Bounds {
        x: 0.0,
        y: 0.0,
        width: 32.0,
        height,
    }
}

/// A scroll view that shows its content down to row 40, 20 pt, in both shots.
const CLIPPED_AT_20: [ScrollView; 1] = [ScrollView {
    now: down_to(20.0),
    base: down_to(20.0),
}];

/// Content that moved 2.5 pt up in that scroll view: the base shows one square
/// of it, and the shot shows it higher with the top of the next one, which was
/// past the edge.
const BEFORE_THE_MOVE: [(u32, u32, u32); 1] = [(20, 24, 6)];
const AFTER_THE_MOVE: [(u32, u32, u32); 2] = [(20, 19, 6), (36, 37, 3)];

#[test]
fn rows_a_move_brings_into_view_at_a_scroll_view_s_edge_are_not_new() {
    assert!(!new_since_in(
        &CLIPPED_AT_20,
        &ALL_CELLS,
        &[],
        &BEFORE_THE_MOVE,
        &AFTER_THE_MOVE,
    ));
    // With no scroll view there, nothing says the base could not draw them.
    assert!(new_since(&[], &BEFORE_THE_MOVE, &AFTER_THE_MOVE));
}

#[test]
fn content_added_inside_a_scroll_view_is_new_though_the_rest_moved() {
    let mut added = AFTER_THE_MOVE.to_vec();
    added.push((50, 8, 6));
    assert!(new_since_in(
        &CLIPPED_AT_20,
        &ALL_CELLS,
        &[],
        &BEFORE_THE_MOVE,
        &added,
    ));
}

#[test]
fn content_added_at_a_scroll_view_s_edge_is_new_when_nothing_moved() {
    assert!(new_since_in(
        &CLIPPED_AT_20,
        &ALL_CELLS,
        &[],
        &BEFORE_THE_MOVE,
        &[(20, 24, 6), (36, 37, 3)],
    ));
}

#[test]
fn rows_the_base_s_scroll_view_reached_are_compared_with_what_it_drew_there() {
    // The base's scroll view went on to row 64, and drew nothing where the
    // shot's content comes from.
    let scroll_views = scroll_views(&[down_to(20.0)], &[down_to(32.0)]);
    assert!(new_since_in(
        &scroll_views,
        &ALL_CELLS,
        &[],
        &BEFORE_THE_MOVE,
        &AFTER_THE_MOVE,
    ));
}

#[test]
fn a_scroll_view_pairs_with_the_base_s_that_shares_the_most_of_its_box() {
    let beside = Bounds {
        x: 40.0,
        ..down_to(20.0)
    };
    let found = scroll_views(&[down_to(20.0)], &[beside, down_to(8.0), down_to(18.0)]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].base, down_to(18.0));
    // One the base lacks has none.
    assert!(scroll_views(&[down_to(20.0)], &[beside]).is_empty());
}

#[test]
fn a_difference_where_the_base_s_shot_was_the_system_s_material_is_not_new() {
    // The base's material covered the top 20 pt of the window, where its
    // picture is not compared, so what the shot shows there is seen for the
    // first time, though the base lines up with the board 12 pt lower.
    let new_below = |now: &[(u32, u32, u32)]| {
        let [board, base, now] = [&[][..], &[], now].map(|squares| picture(64, 64, squares));
        let (board, base, now) = (
            side(&[], &board, 2.0),
            side(&[], &base, 2.0),
            side(&[], &now, 2.0),
        );
        let placed = |shot, down| Placed {
            shot,
            offset: (0.0, down),
            window: None,
        };
        differs_more(
            &board,
            &placed(&now, 0.0),
            &placed(&base, 12.0),
            &[],
            &[down_to(20.0)],
            &ALL_CELLS,
        )
    };
    assert!(!new_below(&[(20, 20, 8)]));
    assert!(new_below(&[(20, 50, 8)]));
}
