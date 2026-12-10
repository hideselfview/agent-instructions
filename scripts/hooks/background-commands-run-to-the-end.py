#!/usr/bin/env python3
"""PreToolUse hook on Bash: give a background command the longest time limit.

In print mode (`claude -p`), the mode of every agent that `builds agent run`
or `builds agent resume` starts, Claude Code stops a command that runs with
`run_in_background` once it has run for its `timeout`: 10 minutes when the
call gives none, and at most the session's longest timeout. A build or test run
that takes longer is stopped before it reports, and the agent loses its result.
The hook sets the `timeout` of each background call to the session's longest
timeout, which is BASH_MAX_TIMEOUT_MS in Claude Code's environment or else
Claude Code's own limit of 2 hours, whatever the call asked for. It leaves a
foreground call as it is. builds passes the hook to the agents it starts
(scripts/builds/src/agent_launch.rs).
"""

import json
import os
import sys

# Claude Code's longest timeout for a background command when
# BASH_MAX_TIMEOUT_MS is not set.
DEFAULT_LONGEST_MS = 7_200_000


def longest_ms(environment) -> int:
    text = environment.get("BASH_MAX_TIMEOUT_MS", "")
    return int(text) if text.isdigit() and int(text) > 0 else DEFAULT_LONGEST_MS


def updated_input(tool_input: dict, environment) -> dict | None:
    """The input of a background call with the longest timeout, None for a
    foreground call."""
    if tool_input.get("run_in_background") is not True:
        return None
    return {**tool_input, "timeout": longest_ms(environment)}


def main():
    payload = json.load(sys.stdin)
    updated = updated_input(payload.get("tool_input") or {}, os.environ)
    if updated is not None:
        print(json.dumps({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": updated,
            }
        }))


if __name__ == "__main__":
    main()
