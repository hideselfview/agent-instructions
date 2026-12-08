-- The Swift files that xcodebuild compiled in each step of an app build, for
-- each target, as the step's output names them (`SwiftCompile normal <arch>
-- <file> (in target '<target>' from project '<project>')`).
-- app_build_step_swift.rs owns this table and is the only code that writes
-- it, in the transaction that writes the run (app_timing.rs). A step whose
-- output names no compiled Swift file, such as one that runs no xcodebuild or
-- compiled nothing, has no row, and neither has a step recorded before
-- builds kept these.

-- One row for each file a target compiled in a step, once however many
-- architectures compiled it, with the path as xcodebuild printed it.
CREATE TABLE app_build_step_swift_file (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    target TEXT NOT NULL CONSTRAINT app_build_step_swift_file_target_is_named CHECK (target <> ''),
    file TEXT NOT NULL CONSTRAINT app_build_step_swift_file_file_is_named CHECK (file <> ''),
    PRIMARY KEY (run_id, position, target, file),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
