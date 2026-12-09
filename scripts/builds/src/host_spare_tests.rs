use super::*;

fn spare(free: u32, waiting: u32) -> Option<Spare> {
    Some(Spare { free, waiting })
}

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

/// The host with the most free tokens ranks first.
#[test]
fn the_host_with_the_most_free_tokens_ranks_first() {
    assert!(Rank::of(false, spare(8, 0)) < Rank::of(false, spare(3, 0)));
}

/// Tokens that hungry jobs wait for count against a host's free tokens.
#[test]
fn waiting_jobs_count_against_free_tokens() {
    assert!(Rank::of(false, spare(5, 0)) < Rank::of(false, spare(6, 3)));
    assert_eq!(Rank::of(false, spare(4, 0)), Rank::of(false, spare(6, 2)));
}

/// A host whose memory pressure is not normal ranks after every host whose
/// pressure is, however many tokens its pool shows free, and a host whose
/// pool did not answer ranks after those that did.
#[test]
fn a_pressed_host_ranks_last_and_an_unanswering_pool_after_the_answering() {
    assert!(Rank::of(false, spare(0, 9)) < Rank::of(true, spare(14, 0)));
    assert!(Rank::of(false, spare(0, 9)) < Rank::of(false, None));
    assert!(Rank::of(false, None) < Rank::of(true, spare(14, 0)));
}
