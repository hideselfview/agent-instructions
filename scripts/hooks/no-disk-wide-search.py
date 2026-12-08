#!/usr/bin/env python3
"""PreToolUse hook on Bash: refuse a file search that starts at the whole disk
or at a whole top folder.

`find / -name 'ui-test-junit4*'` walked the whole disk for 1.5 minutes, kept
fseventsd and the kernel busy and pushed the load of a 14-core Mac to 70. An
agent's shell command takes no booking from builds, so nothing limits it. The
folder that holds what the agent looks for is always known, so the agent
searches that one.
"""

import json
import posixpath
import re
import sys
from pathlib import Path

# The hooks run under `python3 -I`, which leaves the script's own folder off
# the import path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import shell_words  # noqa: E402

REASON = (
    "no-disk-wide-search refuses a file search that starts at the whole disk or at a whole top folder "
    "(`/`, the home folder, /Users, /Volumes or a volume's root, /System, /Library, /private, /opt, /usr). "
    "Such a search walks every file for minutes, keeps fseventsd and the kernel busy and loads the Mac "
    "beyond what builds booked. Search the folder that holds what you look for instead: the repo or "
    "worktree; the build folder; ~/.gradle/caches for a Gradle library; ~/.cargo/registry for a crate; "
    "~/Library/Developer/Xcode/DerivedData for Xcode output. `builds help` says where builds keeps a file."
)

HOME = "/Users/~"
TOP_FOLDERS = {"/", "/Users", "/Volumes", "/System", "/Library", "/private", "/opt", "/usr"}
# `/Users/<name>` and `/Volumes/<name>`.
TOP_PATTERN = re.compile(r"/(Users|Volumes)/[^/]+")
HOME_WORDS = re.compile(r"(~|\$HOME|\$\{HOME\})(?=/|$)")
CD_COMMANDS = {"cd", "pushd"}

# Options that take a value in the next word (when not written `--opt=value`).
GREP_VALUE_OPTIONS = {
    "-e", "-f", "-A", "-B", "-C", "-m", "-d", "-D", "--regexp", "--file", "--include", "--exclude",
    "--exclude-dir", "--include-dir", "--exclude-from", "--max-count", "--context", "--after-context",
    "--before-context", "--directories", "--devices", "--label", "--binary-files",
}
RG_VALUE_OPTIONS = GREP_VALUE_OPTIONS | {
    "-g", "-t", "-T", "-j", "-M", "-r", "-E", "--glob", "--iglob", "--type", "--type-not", "--type-add",
    "--threads", "--max-columns", "--max-depth", "--max-filesize", "--replace", "--encoding", "--sort",
    "--sortr", "--ignore-file", "--pre", "--pre-glob", "--path-separator", "--colors", "--color",
}
PATTERN_OPTIONS = {"-e", "-f", "--regexp", "--file"}
FD_VALUE_OPTIONS = {
    "-d", "--max-depth", "--min-depth", "--exact-depth", "-t", "--type", "-e", "--extension", "-E",
    "--exclude", "-S", "--size", "-j", "--threads", "-x", "--exec", "-X", "--exec-batch", "-c", "--color",
    "--changed-within", "--changed-before", "-o", "--owner", "--base-directory", "--path-separator",
}
FIND_VALUE_OPTIONS = {"-f"}
LS_VALUE_OPTIONS = {"-I", "--ignore", "-w", "--width", "-T", "--tabsize", "--block-size", "--sort", "--time-style"}


def resolve(word: str, cwd: str | None) -> str | None:
    """The absolute path a word names, or None when it cannot be known
    (another variable, a command substitution, a relative path with no known
    folder). The home folder is written `/Users/~`, which no real folder is
    named, so that `..` from it leads to /Users."""
    word = HOME_WORDS.sub(HOME, word, count=1)
    if "$" in word or "`" in word:
        return None
    if not word.startswith("/"):
        if cwd is None:
            return None
        word = posixpath.join(cwd, word)
    path = posixpath.normpath(word)
    return "/" + path.lstrip("/")  # normpath keeps a leading `//`


def is_top(path: str | None) -> bool:
    if path is None:
        return False
    if path.endswith("/*"):  # the shell expands it to every entry of the folder
        path = path[:-2] or "/"
    return path in TOP_FOLDERS or bool(TOP_PATTERN.fullmatch(path))


def positionals(args: list[str], value_options: set[str]) -> list[str]:
    """The arguments that are no options, after `--` all of them."""
    out, i = [], 0
    while i < len(args):
        word = args[i]
        if word == "--":
            return out + args[i + 1:]
        if word.startswith("-") and word != "-":
            if word in value_options:
                i += 1
        else:
            out.append(word)
        i += 1
    return out


def short_flags(args: list[str]) -> str:
    return "".join(w[1:] for w in args if re.fullmatch(r"-[A-Za-z]+", w))


def searched_folders(name: str, args: list[str]) -> list[str] | None:
    """The starting folders a recursive search names, ["."] when it names none
    and searches the folder it runs in, or None for a command that is no
    recursive search."""
    if name in {"find", "bfs"}:
        out, i = [], 0
        while i < len(args) and args[i] != "--" and (args[i].startswith("-") or args[i] == "-"):
            if args[i] in {"-H", "-L", "-P", "-E", "-X", "-x", "-s", "-d"} or args[i].startswith("-O"):
                i += 1
            elif args[i] in FIND_VALUE_OPTIONS:
                out.append(args[i + 1]) if i + 1 < len(args) else None
                i += 2
            else:
                break
        if i < len(args) and args[i] == "--":
            i += 1
        while i < len(args) and not (args[i].startswith("-") or args[i] in {"!", "(", ")", ","}):
            out.append(args[i])
            i += 1
        return out or ["."]
    if name == "fd":
        paths = [args[i + 1] for i, w in enumerate(args[:-1]) if w == "--search-path"]
        paths += [w.split("=", 1)[1] for w in args if w.startswith("--search-path=")]
        pos = positionals(args, FD_VALUE_OPTIONS | {"--search-path"})
        return paths + pos[1:] or ["."]
    if name in {"grep", "egrep", "fgrep", "rg"}:
        if name == "rg":
            recursive = True
        else:
            flags = short_flags([w for w in args if not w.startswith("--")])
            recursive = "r" in flags or "R" in flags or any(
                w in {"--recursive", "--dereference-recursive"} or w.startswith("--directories=recurse")
                for w in args
            )
        if not recursive:
            return None
        options = RG_VALUE_OPTIONS if name == "rg" else GREP_VALUE_OPTIONS
        pos = positionals(args, options)
        has_pattern_option = any(
            w in PATTERN_OPTIONS or w.startswith(("--regexp=", "--file=")) or re.fullmatch(r"-[A-Za-z]*[ef]\S*", w)
            for w in args if w.startswith("-") and w != "--"
        )
        if name == "rg" and "--files" in args:
            has_pattern_option = True
        return (pos if has_pattern_option else pos[1:]) or ["."]
    if name == "ls":
        if "R" not in short_flags(args) and "--recursive" not in args:
            return None
        return positionals(args, LS_VALUE_OPTIONS) or ["."]
    if name == "mdfind":
        return [args[i + 1] for i, w in enumerate(args[:-1]) if w == "-onlyin"] or None
    return None


def blocked(command: str, cwd: str | None) -> bool:
    saved = []  # the folder before each open subshell
    for words, separator in shell_words.commands(command):
        words = shell_words.program(words)
        if words:
            name, args = Path(words[0]).name, words[1:]
            if name in CD_COMMANDS:
                target = positionals(args, set())
                cwd = resolve(target[0], cwd) if target and target[0] != "-" else (HOME if not target else None)
            elif (folders := searched_folders(name, args)) is not None:
                if any(is_top(resolve(folder, cwd)) for folder in folders):
                    return True
        for char in separator or "":
            if char == "(":
                saved.append(cwd)
            elif char == ")" and saved:
                cwd = saved.pop()
    return False


def main():
    payload = json.load(sys.stdin)
    command = payload.get("tool_input", {}).get("command", "")
    if blocked(command, payload.get("cwd")):
        print(json.dumps({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": REASON,
            }
        }))


if __name__ == "__main__":
    main()
