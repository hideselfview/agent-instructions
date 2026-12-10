# builds

builds is the Rust tool in agent-instructions (scripts/builds) that manages
worktrees, builds, reviews, landings and the work lists for several projects.

## Hard limits

- Never edit, build or commit in `~/dev/agent-instructions`, whose main checkout
  is the live copy (builds help, its opening).
- Build and test builds with cargo in your worktree, with `RUSTC_WRAPPER` unset,
  and run its tests with `cargo nextest run --bin builds`.
- Try a change with the worktree's own `scripts/builds/target/debug/builds`,
  never the installed builds (builds help, its opening).

## Dashboard shots

A change to the dashboard (scripts/builds/src/daemon) compares its page with its
board in design/mocks. Stage the fixture of each screen it touches with
`builds dashboard stage` (the fixtures are in scripts/builds/src/daemon/shots),
take a picture of the staged page with `builds web picture`, and read it.
