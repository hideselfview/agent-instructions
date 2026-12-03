---
paths:
  - '**/*.rs'
  - '**/*.swift'
  - '**/*.kt'
  - '**/*.ts'
  - '**/*.tsx'
  - '**/*.js'
  - '**/*.md'
  - '**/*.txt'
blocking: true
---

## Fix the cause and measure outcomes; add no check for one past failure

When something goes wrong, fix what caused it. Never add a check, metric, report
row, warning, rule, instruction, command or help paragraph whose only job is to
watch for that one failure again. Each such addition names one cause that
already happened. Together they make a report too long to read, so people and
agents skim or filter it, and the next failure has a cause that no row names.

This holds for code and for process text alike: a status command, a health
report, a dashboard, a hook, a review rule, a skill and an agent's instructions.

### What to do instead

- Fix the cause in the code or the text where it lives, so the failure cannot
  happen again.
- Watch outcomes, not causes. A report that says whether work runs well shows
  what the work produces: how long a piece of work takes from start to finish,
  how much of it finishes, how old each piece in flight is, each against its
  usual value. When an outcome gets worse, the reader finds the cause from the
  whole picture.
- When an instruction already says what to do and nobody did it, adding more
  text changes nothing. Fix what kept it from being followed, or remove text so
  that the instruction can be read.

### What a review finds

- A new check, row, metric, warning, rule or command that names one past
  failure, where a fix of the cause or an outcome measure would cover it.
- A new paragraph of process text that restates an incident instead of changing
  what an agent or a program does.
- An existing check, row or rule that the change could delete because nobody
  acts on it or an outcome measure already shows the same problem.

A test that reproduces a fixed bug is not such a check: it guards the fix of the
cause, and it stays.
