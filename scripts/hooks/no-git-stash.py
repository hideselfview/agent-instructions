#!/usr/bin/env python3
"""PreToolUse hook on Bash: refuse a git stash that changes the stash list.

Every worktree of a repo shares one stash list, so a stash, pop, apply or drop
in one agent's worktree can take or drop another agent's edits, and the rules
forbid stashing. The hook refuses `git stash` in every form that changes the
list (a bare `git stash`, push, save, pop, apply, drop, clear, store, branch),
in any checkout and behind any wrapper the other hooks read: `git -C PATH`,
git's global options, `cd PATH &&`, a variable prefix, `env`, `timeout`,
`$(...)`, backticks, and a script given to `sh -c` or `eval`. `git stash list`,
`show` and `create` change no list and pass. A command the person runs with
the `!` prefix does not pass through this hook.
"""

import json
import sys
from pathlib import Path

# The hooks run under `python3 -I`, which leaves the script's own folder off
# the import path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import shell_words  # noqa: E402

REASON = (
    "no-git-stash refuses every `git stash` that changes the stash list (a bare `git stash`, push, "
    "save, pop, apply, drop, clear, store and branch), because every worktree of a repo shares one "
    "stash list, so your stash can take or drop another agent's edits. To set work aside, commit "
    "it on your branch as a work-in-progress commit, and amend that commit when you go on. "
    "`git stash list` and `git stash show` still run."
)

# Stash subcommands that leave the stash list as it is.
READS = {"list", "show", "create"}
SHELLS = {"sh", "bash", "zsh", "dash", "ksh"}


def changes_stash_list(arguments: list[str]) -> bool:
    """The arguments after `git stash` change the stash list: a bare stash, a
    stash with only options (a push) or any subcommand but a read."""
    return not arguments or arguments[0] not in READS


def blocked(command: str) -> bool:
    # A backtick runs the command inside it, as `$(...)` does.
    for words, _ in shell_words.commands(command.replace("`", ";")):
        words = shell_words.program(words)
        if not words:
            continue
        name = Path(words[0]).name
        if name == "eval" and blocked(" ".join(words[1:])):
            return True
        for i, word in enumerate(words[:-2]):
            if Path(word).name in SHELLS and words[i + 1] == "-c" and blocked(words[i + 2]):
                return True
        found = shell_words.git_subcommand(words)
        if found and found[0] == "stash" and changes_stash_list(found[1]):
            return True
    return False


def main():
    payload = json.load(sys.stdin)
    command = payload.get("tool_input", {}).get("command", "")
    if blocked(command):
        print(json.dumps({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": REASON,
            }
        }))


if __name__ == "__main__":
    main()
