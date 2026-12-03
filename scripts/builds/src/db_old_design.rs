//! The schema pieces of the design changes that builds stopped keeping, as the
//! migration tests put them back into today's schema to build every older
//! schema (`db::parts_with_design`). No code outside the tests reads them.

/// `lists/design.sql` as it was.
pub const DESIGN: &str = r"-- Design changes: a change to the design files, recorded when its boards are
-- drawn. design.rs owns these tables and is the only code that writes them.
-- What landed is the change's closing and its commits, not stored here.

CREATE TABLE design (
    id INTEGER PRIMARY KEY,
    record_kind TEXT NOT NULL DEFAULT 'design' CONSTRAINT design_is_a_design CHECK (record_kind = 'design'),
    title TEXT NOT NULL CONSTRAINT design_title_is_one_line CHECK (
        trim(title) <> '' AND title = trim(title)
        AND instr(title, char(9)) = 0 AND instr(title, char(10)) = 0 AND instr(title, char(13)) = 0
    ),
    details TEXT NOT NULL CONSTRAINT design_details_say_something CHECK (trim(details) <> ''),
    repo TEXT NOT NULL REFERENCES repo (name),
    -- The worktree the boards are drawn in.
    worktree TEXT NOT NULL CONSTRAINT design_worktree_is_absolute CHECK (substr(worktree, 1, 1) = '/'),
    -- Why shared design files changed and no drawing did.
    no_app_place TEXT CONSTRAINT design_no_app_place_says_something CHECK (no_app_place IS NULL OR trim(no_app_place) <> ''),
    CONSTRAINT design_is_a_record FOREIGN KEY (id, record_kind) REFERENCES record (id, kind)
) STRICT;

-- What lets the change land: the person's review, or the recording of a fix
-- (design_fix) or of a decided change (design_decision). An amend deletes it.
CREATE TABLE design_approval (
    design_id INTEGER PRIMARY KEY REFERENCES design (id) ON DELETE CASCADE,
    at INTEGER NOT NULL,
    by TEXT NOT NULL CONSTRAINT design_approval_by_says_something CHECK (trim(by) <> '')
) STRICT;

-- A change that changes no design: it makes boards follow the design system's
-- measures or corrects a drawing mistake, says which, and needs no review. An
-- amend that gives no fix deletes it.
CREATE TABLE design_fix (
    design_id INTEGER PRIMARY KEY REFERENCES design (id) ON DELETE CASCADE,
    fixes TEXT NOT NULL CONSTRAINT design_fix_says_what_it_fixes CHECK (trim(fixes) <> '')
) STRICT;

-- A board edit of a change the person decided (an existing screen that the
-- design system's existing parts can draw): the implementing agent records it
-- with the decision, which is the person's approval, so it needs no review. An
-- amend that names no decision deletes it.
CREATE TABLE design_decision (
    design_id INTEGER PRIMARY KEY REFERENCES design (id) ON DELETE CASCADE,
    decision_id INTEGER NOT NULL REFERENCES decision (id)
) STRICT;

-- Each design place the change touches. The design session resolves it after
-- the person approves the change, by the item that does the app work or by how
-- it was checked that none is needed; until then it has neither.
CREATE TABLE design_place (
    design_id INTEGER NOT NULL REFERENCES design (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    item_id INTEGER REFERENCES item (id),
    matches TEXT CONSTRAINT design_place_matches_says_something CHECK (matches IS NULL OR trim(matches) <> ''),
    PRIMARY KEY (design_id, path),
    CONSTRAINT design_place_is_resolved_one_way CHECK (item_id IS NULL OR matches IS NULL)
) STRICT, WITHOUT ROWID;
CREATE INDEX design_place_item ON design_place (item_id);

-- The review page's heading: one per design change.
CREATE TABLE review_section (
    design_id INTEGER PRIMARY KEY REFERENCES design (id) ON DELETE CASCADE,
    heading TEXT NOT NULL CONSTRAINT review_section_heading_says_something CHECK (trim(heading) <> '')
) STRICT;

-- An entry the review page shows, a board or a component's preview: the
-- recorder picks the fewest entries that show the proposal, and the page
-- lists the change's other boards by name. A board has its theme, and a
-- component has none.
CREATE TABLE review_board (
    design_id INTEGER NOT NULL,
    position INTEGER NOT NULL CONSTRAINT review_board_position_not_negative CHECK (position >= 0),
    board TEXT CONSTRAINT review_board_is_a_board_file CHECK (board NOT GLOB '*#*' AND board NOT GLOB '*/'),
    component TEXT CONSTRAINT review_board_component_is_a_name CHECK (component <> '' AND component NOT GLOB '*[^A-Za-z0-9]*'),
    caption TEXT NOT NULL CONSTRAINT review_board_caption_says_something CHECK (trim(caption) <> ''),
    theme TEXT CONSTRAINT review_board_theme_known CHECK (theme IN ('light', 'dark')),
    -- 1 when the page shows the board as it stands on origin/main beside the
    -- proposal, which it does only where the recorder asks for it.
    show_now INTEGER NOT NULL CONSTRAINT review_board_show_now_is_a_flag CHECK (show_now IN (0, 1)),
    PRIMARY KEY (design_id, position),
    CONSTRAINT review_board_shows_a_board_or_a_component CHECK ((board IS NULL) <> (component IS NULL)),
    CONSTRAINT review_board_has_a_theme_only_on_a_board CHECK ((board IS NULL) = (theme IS NULL)),
    CONSTRAINT review_board_is_on_a_section FOREIGN KEY (design_id) REFERENCES review_section (design_id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

-- An element the designer circles on a review board: the CSS selector that
-- finds it on the board's pages, now and proposed, and the words the circle
-- shows, if any.
CREATE TABLE review_circle (
    design_id INTEGER NOT NULL,
    board INTEGER NOT NULL,
    position INTEGER NOT NULL CONSTRAINT review_circle_position_not_negative CHECK (position >= 0),
    selector TEXT NOT NULL CONSTRAINT review_circle_selector_says_something CHECK (trim(selector) <> ''),
    label TEXT CONSTRAINT review_circle_label_says_something CHECK (label IS NULL OR trim(label) <> ''),
    PRIMARY KEY (design_id, board, position),
    CONSTRAINT review_circle_is_on_a_board FOREIGN KEY (design_id, board) REFERENCES review_board (design_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

-- A board or component the change deletes: a place of its range that is no file
-- or folder at the range's last commit. It needs no answer or place on the
-- review page, which names a deleted board as deleted.
CREATE TABLE design_deleted (
    design_id INTEGER NOT NULL REFERENCES design (id) ON DELETE CASCADE,
    path TEXT NOT NULL CONSTRAINT design_deleted_path_is_a_place CHECK (path NOT GLOB '*#*'),
    PRIMARY KEY (design_id, path)
) STRICT, WITHOUT ROWID;

-- The last commit of the range the change was recorded or amended over: the
-- boards are drawn from the files at it, not from what the worktree has checked
-- out. A change recorded before this table has no row until it is amended.
CREATE TABLE design_tip (
    design_id INTEGER PRIMARY KEY REFERENCES design (id) ON DELETE CASCADE,
    tip TEXT NOT NULL CONSTRAINT design_tip_is_a_commit CHECK (length(tip) >= 7 AND tip NOT GLOB '*[^0-9a-f]*')
) STRICT;
";

/// `lists/design_session.sql` as it was.
pub const DESIGN_SESSION: &str = r"-- The session that recorded a design change, as its own inbox: where the
-- approval is sent so that session lands the change. design.rs owns this table
-- and is the only code that writes it. The token is that session's secret for
-- its inbox: it stays in this table, and nothing prints it, logs it, puts it on
-- a page or returns it in JSON.
CREATE TABLE IF NOT EXISTS design_session (
    design_id INTEGER PRIMARY KEY REFERENCES design (id) ON DELETE CASCADE,
    runtime TEXT NOT NULL CONSTRAINT design_session_runtime_known CHECK (runtime IN ('claude', 'codex')),
    address TEXT NOT NULL CONSTRAINT design_session_address_matches_runtime CHECK (
        (runtime = 'claude' AND substr(address, 1, 1) = '/' AND instr(address, char(0)) = 0) OR
        (runtime = 'codex' AND length(CAST(address AS BLOB)) = 36
            AND substr(address, 9, 1) = '-' AND substr(address, 14, 1) = '-'
            AND substr(address, 19, 1) = '-' AND substr(address, 24, 1) = '-'
            AND length(replace(address, '-', '')) = 32
            AND replace(address, '-', '') NOT GLOB '*[^0-9a-f]*')
    ),
    token TEXT CONSTRAINT design_session_token_is_claude_inbox_secret CHECK (token IS NULL OR (runtime = 'claude' AND trim(token) <> '')),
    -- NULL before approval, then whether builds could confirm delivery.
    -- An amend clears the result.
    told TEXT CONSTRAINT design_session_told_known CHECK (told IS NULL OR told IN ('unconfirmed', 'delivered', 'queued', 'ended'))
) STRICT;
";

/// `lists/design_circle_box.sql` as it was.
pub const DESIGN_CIRCLE_BOX: &str = r"-- A circle of a review board that surrounds a box on the board, not the
-- elements of a selector (design_circle_box.rs owns this table and is the only
-- code that writes it). `review_circle` holds the circles of a selector. A board's
-- circles read in the order of their positions across both tables, and a
-- position is in one of them.
CREATE TABLE review_circle_box (
    design_id INTEGER NOT NULL,
    board INTEGER NOT NULL,
    position INTEGER NOT NULL CONSTRAINT review_circle_box_position_not_negative CHECK (position >= 0),
    -- The box in board pixels: its left and top edge, its width and height.
    x INTEGER NOT NULL,
    y INTEGER NOT NULL,
    width INTEGER NOT NULL CONSTRAINT review_circle_box_width_is_positive CHECK (width > 0),
    height INTEGER NOT NULL CONSTRAINT review_circle_box_height_is_positive CHECK (height > 0),
    label TEXT CONSTRAINT review_circle_box_label_says_something CHECK (label IS NULL OR trim(label) <> ''),
    PRIMARY KEY (design_id, board, position),
    CONSTRAINT review_circle_box_is_on_a_board FOREIGN KEY (design_id, board) REFERENCES review_board (design_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
";

/// `lists/record.sql` as it was: its kinds and closings took a design change.
pub fn record_with_design(record: &str) -> String {
    record
        .replacen(
            "('question', 'item', 'decision')",
            "('question', 'item', 'design', 'decision')",
            1,
        )
        .replacen(
            "            WHEN 'item' THEN how IN ('landed', 'finished', 'dropped', 'moved-to-stack')\n",
            "            WHEN 'item' THEN how IN ('landed', 'finished', 'dropped', 'moved-to-stack')\n            WHEN 'design' THEN how IN ('landed', 'dropped')\n",
            1,
        )
}

/// `lists/item.sql` as it was: an item could wait on a design change.
pub fn item_with_design(item: &str) -> String {
    item.replacen(
        "CREATE INDEX item_wait_question_target ON item_wait_question (on_question);\n",
        "CREATE INDEX item_wait_question_target ON item_wait_question (on_question);\n\nCREATE TABLE item_wait_design (\n    item_id INTEGER NOT NULL REFERENCES item (id),\n    on_design INTEGER NOT NULL REFERENCES design (id),\n    PRIMARY KEY (item_id, on_design)\n) STRICT, WITHOUT ROWID;\nCREATE INDEX item_wait_design_target ON item_wait_design (on_design);\n",
        1,
    )
}
