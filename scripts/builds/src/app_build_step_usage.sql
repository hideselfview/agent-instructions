-- What each step of an app build used, as the `builds programs hold` that
-- ran the step on its host measured it (step_meter.rs).
-- app_build_step_usage.rs owns this table and is the only code that writes
-- it, in the transaction that writes the run (app_timing.rs). A step whose
-- hold printed no figures, such as one that ran past its limit or that a stop
-- signal ended, has no row.

-- One row per measured step: the host it ran on, the CPU time of every
-- process the step started, the simulator device, the app under test and the
-- Gradle daemons it used included, and the most physical memory (footprint)
-- those processes had at once, read each second. A step that ran in a
-- simulator device has the device's name (`builds-1`), the memory of the
-- device's processes when the step began (NULL when the device did not run
-- then) and the most they had at once while it ran; the three are NULL for a
-- step in no device. A step that used the Gradle daemons has their memory
-- the same way; both are NULL for a step that did not use them.
CREATE TABLE app_build_step_usage (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    host TEXT NOT NULL CONSTRAINT app_build_step_usage_host_is_named CHECK (host <> ''),
    cpu_ms INTEGER NOT NULL CONSTRAINT app_build_step_usage_cpu_counts CHECK (cpu_ms >= 0),
    peak_bytes INTEGER NOT NULL CONSTRAINT app_build_step_usage_peak_counts CHECK (peak_bytes >= 0),
    device TEXT CONSTRAINT app_build_step_usage_device_is_named CHECK (device <> ''),
    device_idle_bytes INTEGER CONSTRAINT app_build_step_usage_device_idle_counts CHECK (device_idle_bytes >= 0),
    device_peak_bytes INTEGER CONSTRAINT app_build_step_usage_device_peak_counts CHECK (device_peak_bytes >= 0),
    gradle_idle_bytes INTEGER CONSTRAINT app_build_step_usage_gradle_idle_counts CHECK (gradle_idle_bytes >= 0),
    gradle_peak_bytes INTEGER CONSTRAINT app_build_step_usage_gradle_peak_counts CHECK (gradle_peak_bytes >= 0),
    CONSTRAINT app_build_step_usage_device_has_its_peak CHECK ((device IS NULL) = (device_peak_bytes IS NULL)),
    CONSTRAINT app_build_step_usage_device_idle_needs_the_device CHECK (device_idle_bytes IS NULL OR device IS NOT NULL),
    CONSTRAINT app_build_step_usage_gradle_idle_needs_its_peak CHECK (gradle_idle_bytes IS NULL OR gradle_peak_bytes IS NOT NULL),
    PRIMARY KEY (run_id, position),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
