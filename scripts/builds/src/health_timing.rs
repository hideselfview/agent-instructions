//! How long each step of `builds health` takes, so that a slow run says which
//! step made it slow. `builds health` prints one line, and so does each part that times itself, when a run takes
//! `SLOW` or longer.

use std::time::Duration;

use crate::clock::Moment;

/// A run that takes this long or longer prints its steps' times.
const SLOW: Duration = Duration::from_secs(30);

/// The steps of one run so far, each with the time from the end of the step
/// before it.
pub struct Timing {
    what: &'static str,
    last: Moment,
    steps: Vec<(&'static str, Duration)>,
}

impl Timing {
    pub fn start(what: &'static str) -> Timing {
        Timing {
            what,
            last: Moment::now(),
            steps: Vec::new(),
        }
    }

    /// Ends the step <name>, which began where the last step ended.
    pub fn done(&mut self, name: &'static str) {
        let now = Moment::now();
        self.steps.push((name, now.duration_since(self.last)));
        self.last = now;
    }

    /// The line that says where a run that took `SLOW` or longer spent its
    /// time, its steps longest first, or None for a faster run.
    pub fn slow_line(&self) -> Option<String> {
        let total: Duration = self.steps.iter().map(|(_, took)| *took).sum();
        if total < SLOW {
            return None;
        }
        let mut steps = self.steps.clone();
        steps.sort_by_key(|step| std::cmp::Reverse(step.1));
        let words: Vec<String> = steps
            .iter()
            .filter(|(_, took)| *took >= Duration::from_secs(1))
            .map(|(name, took)| format!("{name} {:.0}s", took.as_secs_f64()))
            .collect();
        Some(format!(
            "{} took {:.0}s: {}",
            self.what,
            total.as_secs_f64(),
            words.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_run_lists_its_steps_longest_first_and_a_fast_one_says_nothing() {
        let mut timing = Timing::start("health");
        timing.steps = vec![
            ("claims", Duration::from_secs(2)),
            ("ssh", Duration::from_secs(40)),
            ("git", Duration::from_millis(300)),
        ];
        assert_eq!(
            timing.slow_line().unwrap(),
            "health took 42s: ssh 40s, claims 2s"
        );
        timing.steps = vec![("ssh", Duration::from_secs(5))];
        assert_eq!(timing.slow_line(), None);
    }
}
