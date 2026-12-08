#!/usr/bin/env python3
"""PreToolUse hook on Bash: refuse a builds command that starts detached from its shell.

An agent that starts `builds app-build ... > LOG 2>&1 &` inside a Bash call
leaves the build with no parent: the call's shell exits at once, no task of the
harness tracks the build, and when the agent starts a new build of a later
commit, the first one keeps its place and its processes on a stale commit. The
hook refuses a command in which `builds app-build`, `builds review`, `builds
land`, `builds cargo` or scripts/cargo.sh runs in the background of its shell
(a lone `&`, also in `( ... &)` and after `&&`), runs under `nohup` or
`setsid`, or shares its command with `disown`. A background task of the client
runs the builds command itself and reports when it ends.
"""

import json
import re
import sys
from pathlib import Path

# The hooks run under `python3 -I`, which leaves the script's own folder off
# the import path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import shell_words  # noqa: E402

REASON = (
    "no-detached-builds refuses a builds command that starts detached from its shell: a lone `&` "
    "after `builds app-build`, `builds review`, `builds land`, `builds cargo` or scripts/cargo.sh "
    "(also in `( ... &)` or after `&&`), `nohup`, `setsid`, or `disown`. The Bash call's shell "
    "exits at once, so no task tracks the build, and it keeps running on a stale commit when "
    "you commit again and start a new build. Run the builds command alone, with no `&`, as a "
    "background task of the client (run_in_background), and read its output when the task ends."
)

BUILDS_SUBCOMMANDS = {"app-build", "review", "land", "cargo"}
DETACHERS = {"nohup", "setsid"}
WRAPPERS = {**shell_words.WRAPPERS, "setsid": (set(), 0)}
SHELLS = {"bash", "sh", "zsh", "dash", "ksh"}
# The operators of a punctuation run, as the shell reads them.
OPERATORS = re.compile(r"&&|\|\||\|&|;;|[;()&|]")
CONTINUES_LIST = {"&&", "||", "|", "|&"}


def pieces(command: str):
    """The words and operators of `command` in order, as (is_operator, text).
    shell_words reads the `&` of `2>&1`, `>&2` and `&> file` as an operator;
    here it stays inside its redirection."""
    toks = shell_words.tokens(command)
    out = []
    for token in toks:
        if shell_words.SEPARATOR.fullmatch(token):
            out.extend((True, op) for op in OPERATORS.findall(token))
        else:
            out.append((False, token))
    for i, (is_op, text) in enumerate(out):
        if is_op and text == "&":
            after_redirect = i > 0 and not out[i - 1][0] and re.search(r"[<>]$", out[i - 1][1])
            before_redirect = i + 1 < len(out) and not out[i + 1][0] and out[i + 1][1].startswith(">")
            if after_redirect or before_redirect:
                out[i] = (False, "&")
    return out


def parse(command: str):
    """(commands, detached): each command's words, and the indexes of the
    commands that run in the background of the shell: the whole list before a
    `&` (`a && b &`), a pipeline, or a `( ... )` group before `&`."""
    commands, current = [], []
    detached, start, opens, closed = set(), 0, [], None

    def end_command():
        nonlocal current
        commands.append(current)
        current = []

    for is_op, text in pieces(command):
        if not is_op:
            current.append(text)
            continue
        end_command()
        k = len(commands) - 1
        if text in CONTINUES_LIST:
            continue
        if text == "&":
            if not commands[k] and closed and closed[1] == k - 1:
                detached.update(range(closed[0], k))
            else:
                detached.update(range(start, k + 1))
            start = k + 1
        elif text == "(":
            opens.append(k + 1)
            start = k + 1
        elif text == ")":
            closed = (opens.pop() if opens else start, k)
            start = k + 1
        else:
            start = k + 1
    end_command()
    return commands, detached


def split_wrappers(words: list[str]):
    """The wrapper names before a command's program, and the program's words."""
    i, names = 0, []
    while True:
        while i < len(words) and shell_words.ASSIGNMENT.match(words[i]):
            i += 1
        if i >= len(words) or (name := Path(words[i]).name) not in WRAPPERS:
            break
        names.append(name)
        value_options, arguments = WRAPPERS[name]
        i += 1
        while i < len(words) and (words[i].startswith("-") or shell_words.ASSIGNMENT.match(words[i])):
            i += 2 if words[i] in value_options else 1
        i += arguments
    return names, shell_words.without_redirections(words[i:])


def is_builds_command(program: list[str]) -> bool:
    if not program:
        return False
    if Path(program[0]).name == "cargo.sh":
        return True
    if Path(program[0]).name != "builds":
        return False
    i = 1
    while i < len(program) and program[i].startswith("--"):
        i += 1 if "=" in program[i] else 2
    return i < len(program) and program[i] in BUILDS_SUBCOMMANDS


def refused(command: str) -> bool:
    commands, detached = parse(command)
    builds_commands, disowns = [], False
    for k, words in enumerate(commands):
        wrappers, program = split_wrappers(words)
        if program[:1] == ["disown"]:
            disowns = True
        if program and Path(program[0]).name in SHELLS and "-c" in program:
            script = program[program.index("-c") + 1:][:1]
            if script and refused(script[0]):
                return True
        if is_builds_command(program):
            builds_commands.append(k)
            if k in detached or DETACHERS.intersection(wrappers):
                return True
    return disowns and bool(builds_commands)


def main():
    payload = json.load(sys.stdin)
    command = payload.get("tool_input", {}).get("command", "")
    if refused(command):
        print(json.dumps({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": REASON,
            }
        }))


if __name__ == "__main__":
    main()
