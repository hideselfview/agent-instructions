-- What each step of an app build used, as the `builds programs hold` that
-- ran the step on its host measured it (step_meter.rs).
-- app_build_step_usage.rs owns these tables and is the only code that writes
-- them, in the transaction that writes the run (app_timing.rs). A step whose
-- hold printed no figures, such as one that ran past its limit or that a stop
-- signal ended, has no row.

-- One row per measured step: the host it ran on, the CPU time of every
-- process the step started, the simulator devices, the app under test and
-- the Gradle daemons it used included, and the most physical memory
-- (footprint) those processes had at once, read each second. A step that
-- used the Gradle daemons has their memory when it began (NULL when none ran
-- then) and the most they had at once while it ran; both are NULL for a step
-- that did not use them.
CREATE TABLE app_build_step_usage (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    host TEXT NOT NULL CONSTRAINT app_build_step_usage_host_is_named CHECK (host <> ''),
    cpu_ms INTEGER NOT NULL CONSTRAINT app_build_step_usage_cpu_counts CHECK (cpu_ms >= 0),
    peak_bytes INTEGER NOT NULL CONSTRAINT app_build_step_usage_peak_counts CHECK (peak_bytes >= 0),
    gradle_idle_bytes INTEGER CONSTRAINT app_build_step_usage_gradle_idle_counts CHECK (gradle_idle_bytes >= 0),
    gradle_peak_bytes INTEGER CONSTRAINT app_build_step_usage_gradle_peak_counts CHECK (gradle_peak_bytes >= 0),
    CONSTRAINT app_build_step_usage_gradle_idle_needs_its_peak CHECK (gradle_idle_bytes IS NULL OR gradle_peak_bytes IS NOT NULL),
    PRIMARY KEY (run_id, position),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

-- One row per simulator device a measured step ran in, by the device's name
-- (`builds-1`): its memory, the processes of the device and the app under
-- test in it, when the step began (NULL when the device did not run then),
-- and the most it had at once while the step ran.
CREATE TABLE app_build_step_devices (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    device TEXT NOT NULL CONSTRAINT app_build_step_devices_device_is_named CHECK (device <> ''),
    idle_bytes INTEGER CONSTRAINT app_build_step_devices_idle_counts CHECK (idle_bytes >= 0),
    peak_bytes INTEGER NOT NULL CONSTRAINT app_build_step_devices_peak_counts CHECK (peak_bytes >= 0),
    PRIMARY KEY (run_id, position, device),
    FOREIGN KEY (run_id, position) REFERENCES app_build_step_usage (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
