use super::*;

fn work(moved_at: Option<i64>, doing: &[Key]) -> Work {
    let mut work = Work::new(moved_at);
    work.doing.extend(doing.iter().cloned());
    work
}

/// A worktree moved when the newest of its own time and the times of the
/// processes that do its work.
#[test]
fn a_worktree_moves_when_a_process_that_works_for_it_does() {
    let tree = Key::Worktree("/w/side-1".into());
    let build = Key::local(10);
    let compile = Key::local(11);
    let mut graph = WorkGraph::default();
    graph.0.insert(compile.clone(), work(Some(900), &[]));
    graph.0.insert(build.clone(), work(Some(100), &[compile]));
    graph
        .0
        .insert(tree.clone(), work(Some(50), std::slice::from_ref(&build)));
    let times = graph.times();
    assert_eq!(times[&build], Some(900));
    assert_eq!(times[&tree], Some(900));
}

/// A worktree with no process doing its work keeps its own time, and a
/// process with no time adds none.
#[test]
fn a_worktree_with_no_moving_process_keeps_its_own_time() {
    let tree = Key::Worktree("/w/side-1".into());
    let idle = Key::local(10);
    let mut graph = WorkGraph::default();
    graph.0.insert(idle.clone(), work(None, &[]));
    graph.0.insert(tree.clone(), work(Some(50), &[idle]));
    assert_eq!(graph.times()[&tree], Some(50));
}

/// Two processes that each list the other as doing its work end the walk
/// instead of looping.
#[test]
fn processes_that_work_for_each_other_end_the_walk() {
    let (a, b) = (Key::local(1), Key::local(2));
    let mut graph = WorkGraph::default();
    graph
        .0
        .insert(a.clone(), work(Some(10), std::slice::from_ref(&b)));
    graph
        .0
        .insert(b.clone(), work(Some(20), std::slice::from_ref(&a)));
    let times = graph.times();
    assert_eq!(times[&a], Some(20));
    assert!(times[&b] >= Some(20));
}
