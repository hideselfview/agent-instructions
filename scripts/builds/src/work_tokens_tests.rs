use std::ffi::OsString;
use std::time::Duration;

use super::*;
use crate::procs::{Process, Processes};
use crate::step_meter::Usage;

const ROOT: i32 = 100;

/// A host whose processes a test sets look by look.
#[derive(Default)]
struct Host {
    list: Vec<Process>,
    usage: HashMap<i32, Usage>,
}

impl Host {
    /// A host where the command <ROOT> has used <cpu> seconds itself.
    fn of_root(cpu: f64) -> Host {
        let mut host = Host::default();
        host.run(ROOT, 1, cpu);
        host
    }

    /// Runs process <pid> under <ppid>, which has used <cpu> seconds itself.
    fn run(&mut self, pid: i32, ppid: i32, cpu: f64) {
        self.list.retain(|process| process.pid != pid);
        self.list.push(Process {
            pid,
            ppid,
            uid: 501,
            name: "work".to_string(),
            started: 1_000,
        });
        self.usage.insert(
            pid,
            Usage {
                own_cpu: cpu,
                children_cpu: 0.0,
                footprint: 0,
            },
        );
    }

    /// Process <pid> waited for children that used <cpu> seconds.
    fn reaped(&mut self, pid: i32, cpu: f64) {
        self.usage.get_mut(&pid).unwrap().children_cpu = cpu;
    }

    fn end(&mut self, pid: i32) {
        self.list.retain(|process| process.pid != pid);
        self.usage.remove(&pid);
    }
}

impl Reader for Host {
    fn processes(&self) -> Result<Processes> {
        Ok(Processes::of(self.list.clone()))
    }

    fn usage(&self, pid: i32) -> Option<Usage> {
        self.usage.get(&pid).copied()
    }

    fn args(&self, _pid: i32) -> std::result::Result<Option<Vec<String>>, String> {
        Ok(None)
    }

    fn environment(&self, _pid: i32) -> Option<Vec<OsString>> {
        None
    }
}

/// The work is the command's own threads and the processes below it, and
/// not a process below it that joined the pool as a job of its own, nor
/// the processes below that.
#[test]
fn the_work_leaves_out_each_job_of_its_own() {
    let mut host = Host::of_root(1.0);
    host.run(200, ROOT, 2.0);
    host.run(201, 200, 0.5);
    host.run(300, ROOT, 7.0);
    host.run(301, 300, 9.0);
    let mut meter = TreeMeter::new(ROOT);
    assert_eq!(meter.look(&host, &HashSet::from([300])).unwrap(), 3_500);
}

/// A process that ended under the command passes its whole time to the
/// command, which waited for it.
#[test]
fn an_ended_child_passes_its_time_to_the_command() {
    let mut host = Host::of_root(1.0);
    host.run(200, ROOT, 2.0);
    let mut meter = TreeMeter::new(ROOT);
    assert_eq!(meter.look(&host, &HashSet::new()).unwrap(), 3_000);
    host.end(200);
    host.reaped(ROOT, 2.5);
    assert_eq!(meter.look(&host, &HashSet::new()).unwrap(), 3_500);
}

/// A job's process that ends under a counted parent, which waits for it,
/// adds to the work only what the job used after the last look saw it.
#[test]
fn an_ended_job_adds_only_its_time_after_the_last_look() {
    let mut host = Host::of_root(0.0);
    host.run(200, ROOT, 0.1);
    host.run(300, 200, 1.0);
    host.run(301, 300, 9.0);
    let jobs = HashSet::from([300]);
    let mut meter = TreeMeter::new(ROOT);
    assert_eq!(meter.look(&host, &jobs).unwrap(), 100);
    host.end(301);
    host.end(300);
    host.reaped(200, 11.0);
    assert_eq!(meter.look(&host, &jobs).unwrap(), 1_100);
}

/// A process that ended under a counted parent, which waited for it, counts
/// once, in its parent's time.
#[test]
fn an_ended_grandchild_counts_once_in_its_parent() {
    let mut host = Host::of_root(0.0);
    host.run(200, ROOT, 1.0);
    host.run(201, 200, 2.0);
    let mut meter = TreeMeter::new(ROOT);
    assert_eq!(meter.look(&host, &HashSet::new()).unwrap(), 3_000);
    host.end(201);
    host.reaped(200, 2.5);
    assert_eq!(meter.look(&host, &HashSet::new()).unwrap(), 3_500);
}

/// A command whose CPU time does not read has no figure.
#[test]
fn a_command_that_does_not_read_fails() {
    let mut meter = TreeMeter::new(ROOT);
    let said = meter
        .look(&Host::default(), &HashSet::new())
        .unwrap_err()
        .text();
    assert!(said.contains(&ROOT.to_string()), "{said}");
}

/// Work that keeps <cores> cores busy from now on.
fn busy(cores: u64) -> Cpu {
    let start = Instant::now();
    Box::new(move || Ok(start.elapsed().as_millis() as u64 * cores))
}

/// The tokens the pool says the job <what> holds now; None while it is not
/// joined.
fn tokens_of(socket: &Path, what: &str) -> Option<u32> {
    crate::token_pool_serve::jobs(socket)
        .unwrap()
        .unwrap()
        .jobs
        .iter()
        .find(|job| job.what == what)
        .map(|job| job.tokens)
}

/// Waits until the pool says the job <what> holds <tokens>.
fn until(socket: &Path, what: &str, tokens: Option<u32>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while tokens_of(socket, what) != tokens {
        assert!(
            Instant::now() < deadline,
            "the job holds {tokens:?} tokens within 10 s"
        );
        std::thread::sleep(crate::token_pool::TICK);
    }
}

/// Work that keeps 2 cores busy holds 2 tokens of the pool as its job, and
/// gives them back and leaves the pool when it finishes.
#[test]
fn work_holds_a_token_for_each_core_it_keeps_busy() {
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("wt-hold"), 4);
    let socket = crate::token_pool::socket(&pool.dir);
    let hold = Hold::start(pool.dir.clone(), 1_000, "work".to_string(), busy(2));
    until(&socket, "work", Some(2));
    let missed = hold.finish();
    assert!(missed.is_empty(), "{missed:?}");
    until(&socket, "work", None);
}

/// Work on a host with no pool holds nothing, and its hold says why as soon
/// as the work ends.
#[test]
fn work_with_no_pool_holds_nothing_and_says_why() {
    let scratch = crate::testing::Scratch::new("wt-no-pool");
    let pool = scratch.dir.join(".token-pool");
    let missed = Hold::start(pool.clone(), 1_000, "work".to_string(), busy(2)).finish();
    let socket = crate::token_pool::socket(&pool).display().to_string();
    assert!(
        missed.len() == 1 && missed[0].contains(&socket),
        "{missed:?}"
    );
}
