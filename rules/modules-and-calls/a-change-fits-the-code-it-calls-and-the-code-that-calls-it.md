---
paths:
  - '**/*.rs'
  - '**/*.swift'
  - '**/*.kt'
  - '**/*.ts'
  - '**/*.tsx'
  - '**/*.js'
blocking: true
---

## A change fits the code it calls and the code that calls it

A changed line is right only when it holds up against both of its neighbours:

- **What it calls.** Each function, type or value a changed line uses has a
  contract and limits: what it accepts, what it returns, what it may fail on.
  The line must keep to them.
- **What calls it.** Each caller of a function the change adds or changes passes
  values the function must handle. A changed line that assumes a value is
  bounded, non-empty, unique or valid fits only when every caller makes it so,
  or when the function checks it.

Open the definitions the changed lines call, and search for the callers of each
function the change adds or changes. Follow each value the change relies on up
the callers to where it is made, and read the range it can have there.

Flag a changed line when:

- it assumes a bound, a count, a sign or a shape that a caller does not
  guarantee, and nothing in the function enforces it;
- it breaks a callee's contract: an argument out of range, a result used as if
  it could not fail, a precondition that nobody checks.

A test that builds the function's argument by hand, past its callers, does not
show the change fits them. The test starts from a caller's real input.

```rust
// Bad: `devices` takes the number of devices a job may boot from the job's
// scene count, and bounds it only by the host's spare cores.
fn devices(&self, cores: u32, spare: u32) -> usize {
    let others = cores.min(spare).saturating_sub(self.per_device()) / self.per_device();
    self.simulators.min(1 + others as usize)   // `simulators` is the caller's scene count
}
// The caller passes 14 scenes on a host that has 3 devices and 14 cores, so
// the job books 14 devices' cores and the other jobs wait for cores that no
// device will use.

// Good: the function bounds the count by what the host has, the fact that
// only the host knows, and the caller's count asks for no more than that.
fn devices(&self, cores: u32, spare: u32, host_devices: usize) -> usize {
    let others = cores.min(spare).saturating_sub(self.per_device()) / self.per_device();
    self.simulators.min(1 + others as usize).min(host_devices)
}
```

When the value comes out wrong at the caller, fix the caller
(`fix-a-bug-at-its-cause`); when the function can be called with any value, the
function checks it. Never leave both to trust each other.
