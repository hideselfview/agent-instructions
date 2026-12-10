use super::*;

fn job(tokens: u32, waiting: bool) -> crate::token_pool::JobNow {
    crate::token_pool::JobNow {
        what: "job".to_string(),
        started_ms: 0,
        tokens,
        waiting,
        waited_ms: 0,
        placing: false,
    }
}

/// A pool's free tokens are those no job holds, and each job that holds none
/// and wants one counts as waiting.
#[test]
fn a_pool_has_the_tokens_no_job_holds_and_counts_the_jobs_that_wait() {
    let now = PoolNow {
        total: 14,
        jobs: vec![job(10, false), job(0, true), job(0, true), job(2, false)],
    };
    assert_eq!(
        Spare::of(&now),
        Spare {
            free: 2,
            waiting: 2
        }
    );
    let idle = PoolNow {
        total: 10,
        jobs: Vec::new(),
    };
    assert_eq!(
        Spare::of(&idle),
        Spare {
            free: 10,
            waiting: 0
        }
    );
}
