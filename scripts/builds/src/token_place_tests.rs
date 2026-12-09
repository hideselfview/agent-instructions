use super::*;
use crate::token_pool_job::Joined;

/// A pool of <total> tokens in a folder named <name>, a short path since a
/// socket's path must fit in SUN_LEN.
fn running(name: &str, total: u32) -> crate::testing::TokenPool {
    crate::testing::TokenPool::start_at(crate::testing::test_dir(name), total)
}

/// Takes a token from the FIFO of <joined>, as a job's process does; the
/// token stays taken until the file is written back.
fn take(joined: &Joined) -> std::fs::File {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(joined.fifo())
        .unwrap();
    let mut byte = [0u8];
    std::io::Read::read_exact(&mut file, &mut byte).unwrap();
    file
}

/// Gives back the token <file> holds.
fn give_back(mut file: std::fs::File) {
    std::io::Write::write_all(&mut file, b"+").unwrap();
}

fn ways(pools: &[&crate::testing::TokenPool]) -> Vec<(Way, Extra)> {
    pools
        .iter()
        .map(|pool| {
            (
                Way::Socket(crate::token_pool::socket(&pool.dir)),
                Extra::default(),
            )
        })
        .collect()
}

/// With every token of both pools held, a job that places itself in both
/// starts on the host that frees a token first, the one at <frees>, and its
/// placement on the other ends.
fn starts_where_a_token_frees(frees: usize) {
    {
        let first = running(&format!("tpl-a{frees}"), 1);
        let second = running(&format!("tpl-b{frees}"), 1);
        let pools = [&first, &second];
        let holders: Vec<Joined> = pools
            .iter()
            .map(|pool| Joined::join(&pool.dir, 1_000, "holder").unwrap())
            .collect();
        let mut held: Vec<Option<std::fs::File>> =
            holders.iter().map(|joined| Some(take(joined))).collect();
        let name = new_name();
        let placed = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| place_among(ways(&pools), (&name, 2_000, "job"), &|_| {}));
            // Both pools hold the placement before a token frees.
            for pool in pools {
                pool.lines_once(|lines| lines.iter().any(|line| line.starts_with("placed: job")));
            }
            give_back(held[frees].take().unwrap());
            waiting.join().unwrap()
        })
        .unwrap()
        .unwrap();
        assert_eq!(placed.at, frees);
        // The other host's placement ended, never granted.
        pools[1 - frees].lines_once(|lines| {
            lines.iter().any(|line| {
                line.starts_with("placement ended: job") && line.ends_with("never granted a token")
            })
        });
        // The job's join ends the placement on its host.
        let joined = Joined::join(&pools[frees].dir, 2_000, "job").unwrap();
        placed
            .joined(&crate::token_pool::socket(&pools[frees].dir))
            .unwrap();
        pools[frees].lines_once(|lines| {
            lines.iter().any(|line| {
                line.starts_with("placement ended: job") && line.ends_with("its job joined")
            })
        });
        drop(joined);
    }
}

#[test]
fn a_job_starts_on_the_first_host_when_it_frees_a_token_first() {
    starts_where_a_token_frees(0);
}

#[test]
fn a_job_starts_on_the_second_host_when_it_frees_a_token_first() {
    starts_where_a_token_frees(1);
}

/// When both hosts have a token free as the job starts, it goes to the one
/// with more to give.
#[test]
fn a_job_that_finds_tokens_free_on_both_goes_to_the_one_with_more() {
    let small = running("tpl-small", 1);
    let large = running("tpl-large", 3);
    let placed = place_among(
        ways(&[&small, &large]),
        (&new_name(), 1_000, "job"),
        &|_| {},
    )
    .unwrap()
    .unwrap();
    assert_eq!(placed.at, 1);
    assert_eq!(
        placed.spares[0],
        Some(Spare {
            free: 1,
            waiting: 0
        })
    );
    assert_eq!(
        placed.spares[1],
        Some(Spare {
            free: 3,
            waiting: 0
        })
    );
}

/// An older job's placement takes the token a pool frees before a younger
/// job's: the pool's line goes by start.
#[test]
fn the_older_placement_gets_the_token_first() {
    let pool = running("tpl-older", 1);
    let holder = Joined::join(&pool.dir, 1_000, "holder").unwrap();
    let token = take(&holder);
    std::thread::scope(|scope| {
        let younger = scope.spawn(|| {
            place_among(ways(&[&pool]), (&new_name(), 3_000, "younger"), &|_| {}).unwrap()
        });
        pool.lines_once(|lines| lines.iter().any(|line| line.starts_with("placed: younger")));
        let older = scope
            .spawn(|| place_among(ways(&[&pool]), (&new_name(), 2_000, "older"), &|_| {}).unwrap());
        pool.lines_once(|lines| lines.iter().any(|line| line.starts_with("placed: older")));
        give_back(token);
        let older = older.join().unwrap().unwrap();
        // The younger waits until the older ends its placement.
        drop(older);
        younger.join().unwrap().unwrap();
    });
}

/// A host that has no pool takes no part, and a job with no pool to take
/// its placement says why.
#[test]
fn hosts_with_no_pool_take_no_part() {
    let pool = running("tpl-one", 2);
    let gone = Way::Socket(crate::testing::test_dir("tpl-none").join("pool.sock"));
    let placed = place_among(
        vec![
            (gone, Extra::default()),
            (
                Way::Socket(crate::token_pool::socket(&pool.dir)),
                Extra::default(),
            ),
        ],
        (&new_name(), 1_000, "job"),
        &|_| {},
    )
    .unwrap()
    .unwrap();
    assert_eq!(placed.at, 1);
    let alone = Way::Socket(crate::testing::test_dir("tpl-none2").join("pool.sock"));
    let Err(why) = place_among(
        vec![(alone, Extra::default())],
        (&new_name(), 1_000, "job"),
        &|_| {},
    )
    .unwrap() else {
        panic!("no pool took the placement");
    };
    assert!(why[0].contains("no token pool listens"), "{why:?}");
}

/// A host whose start adds <extra> ms, granted <granted> ms after the job
/// placed itself at <placed>, with <free> free tokens.
fn heard(placed: Instant, extra: u64, granted: Option<u64>, free: u32) -> Host {
    Host {
        extra: Duration::from_millis(extra),
        spare: Some(Spare { free, waiting: 0 }),
        granted_at: granted.map(|ms| placed + Duration::from_millis(ms)),
        gone: None,
    }
}

/// The job takes the granted host where it would finish first, and waits
/// on a host that has not granted only while that host could still finish
/// sooner.
#[test]
fn the_job_waits_on_a_host_only_while_it_could_finish_sooner() {
    let placed = Instant::now();
    let ms = |ms| placed + Duration::from_millis(ms);
    // A cold host granted at once; the warm one answered with no token, and
    // could still win for 90 s.
    let hosts = [heard(placed, 0, None, 0), heard(placed, 90_000, Some(0), 8)];
    assert_eq!(
        best_and_until(&hosts, placed, ms(10)),
        (Some(1), Wait::Until(ms(90_000)))
    );
    // Past that, the warm host could no longer finish first.
    assert_eq!(
        best_and_until(&hosts, placed, ms(90_001)),
        (Some(1), Wait::Done)
    );
    // The warm host granted within it, and wins.
    let hosts = [
        heard(placed, 0, Some(30_000), 0),
        heard(placed, 90_000, Some(0), 8),
    ];
    assert_eq!(
        best_and_until(&hosts, placed, ms(30_000)),
        (Some(0), Wait::Done)
    );
    // A host still to answer could grant at once and tie.
    let silent = Host::new(Duration::ZERO);
    let hosts = [heard(placed, 0, Some(0), 1), silent];
    assert_eq!(
        best_and_until(&hosts, placed, ms(10)),
        (Some(0), Wait::Answers)
    );
}

/// Two hosts granted at once with the same extra go by what they had to
/// give, then by their order.
#[test]
fn a_tie_goes_to_the_host_with_more_to_give_then_the_first() {
    let placed = Instant::now();
    let hosts = [heard(placed, 0, Some(0), 2), heard(placed, 0, Some(0), 6)];
    assert_eq!(best_and_until(&hosts, placed, placed).0, Some(1));
    let hosts = [heard(placed, 0, Some(0), 2), heard(placed, 0, Some(0), 2)];
    assert_eq!(best_and_until(&hosts, placed, placed).0, Some(0));
}

/// A job holds a token of a host that adds time (the copy of a stored step's
/// outputs) while the host that adds none may still free one soon enough,
/// and starts on that host when it does.
#[test]
fn a_host_that_adds_nothing_and_frees_a_token_in_time_wins_over_a_free_one_that_adds_time() {
    let warm = running("tpl-warm", 1);
    let cold = running("tpl-cold", 4);
    let holder = Joined::join(&warm.dir, 1_000, "holder").unwrap();
    let token = take(&holder);
    let placed = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let mut ways = ways(&[&warm, &cold]);
            ways[1].1 = Extra(Duration::from_secs(60));
            place_among(ways, (&new_name(), 2_000, "job"), &|_| {})
        });
        warm.lines_once(|lines| lines.iter().any(|line| line.starts_with("placed: job")));
        give_back(token);
        waiting.join().unwrap()
    })
    .unwrap()
    .unwrap();
    assert_eq!(placed.at, 0);
}

/// A job whose host that adds nothing frees no token soon enough starts on
/// the host that adds time and granted one, once the other could no longer
/// finish first.
#[test]
fn a_free_host_that_adds_time_wins_once_the_other_could_no_longer_finish_first() {
    let warm = running("tpl-late", 1);
    let cold = running("tpl-early", 4);
    let holder = Joined::join(&warm.dir, 1_000, "holder").unwrap();
    let _token = take(&holder);
    let mut ways = ways(&[&warm, &cold]);
    ways[1].1 = Extra(Duration::from_millis(200));
    let placed = place_among(ways, (&new_name(), 2_000, "job"), &|_| {})
        .unwrap()
        .unwrap();
    assert_eq!(placed.at, 1);
}

/// A compile's own request in its job's pool waits beside a placement on
/// another host, with every token of both held: the side whose token frees
/// first, by <frees>, wins, and the other side keeps nothing.
fn a_request_races_a_placement(frees: usize, name: &str) {
    let here = running(&format!("tpr-h{name}"), 1);
    let there = running(&format!("tpr-t{name}"), 1);
    let holders: Vec<Joined> = [&here, &there]
        .iter()
        .map(|pool| Joined::join(&pool.dir, 1_000, "holder").unwrap())
        .collect();
    let mut held: Vec<Option<std::fs::File>> =
        holders.iter().map(|joined| Some(take(joined))).collect();
    let job = Joined::join(&here.dir, 2_000, "job").unwrap();
    let spare = Spare {
        free: 0,
        waiting: 0,
    };
    let placed = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            place_among(
                vec![
                    (
                        Way::Request(job.fifo().to_path_buf(), spare),
                        Extra::default(),
                    ),
                    (
                        Way::Socket(crate::token_pool::socket(&there.dir)),
                        Extra::default(),
                    ),
                ],
                (&new_name(), 2_000, "job"),
                &|_| {},
            )
        });
        there.lines_once(|lines| lines.iter().any(|line| line.starts_with("placed: job")));
        give_back(held[frees].take().unwrap());
        waiting.join().unwrap()
    })
    .unwrap()
    .unwrap();
    assert_eq!(placed.at, frees);
    match frees {
        0 => {
            assert!(placed.held().is_some(), "the request holds its token");
            there.lines_once(|lines| {
                lines.iter().any(|line| {
                    line.starts_with("placement ended: job")
                        && line.ends_with("never granted a token")
                })
            });
        }
        _ => {
            drop(placed);
            // The request stopped, so the token that frees here goes to the
            // job's next request.
            give_back(held[0].take().unwrap());
            assert!(crate::token_request::take(job.fifo()).unwrap().is_some());
        }
    }
}

#[test]
fn a_request_wins_when_its_jobs_pool_frees_a_token_first() {
    a_request_races_a_placement(0, "0");
}

#[test]
fn a_placement_wins_when_its_pool_frees_a_token_first() {
    a_request_races_a_placement(1, "1");
}

/// A cargo run whose checkout's last run was on a host with no free token
/// goes at once to another host with a free token: a cold build folder there
/// adds nothing (cargo_place.rs `choose`), so the job waits for no token of
/// the warm host.
#[test]
fn a_run_goes_at_once_to_a_free_host_whose_folder_is_cold() {
    let warm = running("tpl-full", 1);
    let cold = running("tpl-free", 4);
    let holder = Joined::join(&warm.dir, 1_000, "holder").unwrap();
    let _token = take(&holder);
    let started = Instant::now();
    let placed = place_among(ways(&[&warm, &cold]), (&new_name(), 2_000, "job"), &|_| {})
        .unwrap()
        .unwrap();
    assert_eq!(placed.at, 1);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the job waited for the warm host"
    );
}
