-- How busy each build host's CPU was and when a simulator step waited on a
-- boot, kept so health can set the hosts against the target that each build
-- Mac's CPU stays busy while work waits and no step waits on a cold boot.
-- host_usage.rs owns these tables and is the only code that writes them.
-- Every project's store holds the same rows, since the hosts are the
-- machine's, not a project's, and each store keeps the rows of the last 30
-- days.

-- The share of a host's CPU in use, measured over about a second when the
-- dashboard daemon asked the host (host_sample.rs).
CREATE TABLE host_cpu_sample (
    -- `local` for this Mac, else the host's name.
    host TEXT NOT NULL CONSTRAINT host_cpu_sample_host_is_named CHECK (host <> ''),
    -- When the host answered, seconds since 1970.
    at INTEGER NOT NULL CONSTRAINT host_cpu_sample_at_is_a_time CHECK (at > 0),
    -- Whole percent of all the host's cores.
    used_percent INTEGER NOT NULL CONSTRAINT host_cpu_sample_percent_is_a_share CHECK (used_percent BETWEEN 0 AND 100),
    PRIMARY KEY (host, at)
) STRICT, WITHOUT ROWID;

-- Each boot of a simulator device that a step waited for: the step leased the
-- device and found it shut down, so builds booted it before the step began.
CREATE TABLE simulator_boot_wait (
    host TEXT NOT NULL CONSTRAINT simulator_boot_wait_host_is_named CHECK (host <> ''),
    -- When the boot ended, seconds since 1970.
    at INTEGER NOT NULL CONSTRAINT simulator_boot_wait_at_is_a_time CHECK (at > 0),
    -- The device's name (`builds-1`).
    device TEXT NOT NULL CONSTRAINT simulator_boot_wait_device_is_named CHECK (device <> ''),
    PRIMARY KEY (host, at, device)
) STRICT, WITHOUT ROWID;
