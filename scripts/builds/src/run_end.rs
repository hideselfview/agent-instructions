//! How a run that builds started ended, as the record of a `builds build-app`
//! run the dashboard started keeps it in its `outcome` (daemon/runs.rs).

/// How a run ended. Serialized as its name in lower case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunEnd {
    Passed,
    Failed,
    /// A signal ended it, or builds stopped it.
    Stopped,
}

impl RunEnd {
    /// How a run whose program exited with <code> ended: a code above 128 is
    /// a signal's (`fail::exit_code`).
    pub fn of_code(code: i32) -> RunEnd {
        match code {
            0 => RunEnd::Passed,
            129.. => RunEnd::Stopped,
            _ => RunEnd::Failed,
        }
    }
}
