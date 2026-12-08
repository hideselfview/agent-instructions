"""A Bash command as the shell splits it, for the PreToolUse hooks: the
commands it runs, each as its words, with quoted text (a commit message, a
grep pattern) kept as one word and never read as a separator."""

import re
import shlex
from pathlib import Path

SEPARATOR = re.compile(r"[;&|()\n]+")


def unquoted_newlines_as_separators(command: str) -> str:
    # shlex reads a newline as whitespace; outside quotes it ends a command.
    out, quote, escaped = [], None, False
    for ch in command:
        if escaped:
            escaped = False
        elif ch == "\\" and quote != "'":
            escaped = True
        elif quote:
            if ch == quote:
                quote = None
        elif ch in "'\"":
            quote = ch
        elif ch == "\n":
            ch = ";"
        out.append(ch)
    return "".join(out)


def tokens(command: str):
    """Words and separators (`;`, `&&`, `|`, `(` ...), quotes removed."""
    lexer = shlex.shlex(unquoted_newlines_as_separators(command), posix=True, punctuation_chars=";&|()")
    lexer.whitespace_split = True
    lexer.commenters = "#"
    try:
        return joined_redirect_ampersands(list(lexer))
    except ValueError:
        return command.split()


def joined_redirect_ampersands(tokens):
    """The lexer reads the `&` of `2>&1`, `>&2` and `&> file` as an operator.
    Here the `&` of such a redirection joins its neighbors into one word, and
    only a lone `&` that backgrounds a command stays an operator."""
    out, i = [], 0
    while i < len(tokens):
        token = tokens[i]
        if token == "&" and out and re.search(r"[<>]$", out[-1]):
            out[-1] += "&"
            if i + 1 < len(tokens) and not SEPARATOR.fullmatch(tokens[i + 1]):
                out[-1] += tokens[i + 1]
                i += 1
        elif token == "&" and i + 1 < len(tokens) and re.match(r">", tokens[i + 1]):
            out.append("&" + tokens[i + 1])
            i += 1
        else:
            out.append(token)
        i += 1
    return out


def commands(command: str):
    """Each command's words, with the separator that ended it (None at the end)."""
    current = []
    for token in tokens(command):
        if SEPARATOR.fullmatch(token):
            yield current, token
            current = []
        else:
            current.append(token)
    yield current, None


def without_redirections(words):
    """The words without their redirections (`> log`, `2>&1`, `>>out`): a
    redirection's target is no argument of the command."""
    out, skip = [], False
    for word in words:
        if skip:
            skip = False
            continue
        if re.fullmatch(r"(\d*|&)(>>?|<)", word):
            skip = True
            continue
        if re.match(r"^(\d*|&)(>>?|<)", word):
            continue
        out.append(word)
    return out


ASSIGNMENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*=")
# Programs that run the command after them, with their options that take a
# value and the number of arguments of their own.
WRAPPERS = {
    "nohup": (set(), 0), "exec": ({"-a"}, 0), "command": (set(), 0), "time": (set(), 0),
    "nice": ({"-n"}, 0), "env": ({"-u", "-P", "-S"}, 0),
    "timeout": ({"-s", "-k"}, 1), "gtimeout": ({"-s", "-k"}, 1),
}
# Git's own options that take a value in the next word.
GIT_VALUE_OPTIONS = {"-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path", "--super-prefix"}


def program(words):
    """The words of the program a command runs, from its name on: without the
    variable assignments before it, the wrappers that run it and its
    redirections."""
    i = 0
    while i < len(words) and ASSIGNMENT.match(words[i]):
        i += 1
    while i < len(words) and words[i] in WRAPPERS:
        value_options, arguments = WRAPPERS[words[i]]
        i += 1
        while i < len(words) and (words[i].startswith("-") or ASSIGNMENT.match(words[i])):
            i += 2 if words[i] in value_options else 1
        i += arguments
    return without_redirections(words[i:])


def git_subcommand(words):
    """(subcommand, its arguments) of a git command, or None when the words
    are no git command or name no subcommand."""
    if not words or Path(words[0]).name != "git":
        return None
    i = 1
    while i < len(words) and words[i].startswith("-"):
        i += 2 if words[i] in GIT_VALUE_OPTIONS else 1
    if i >= len(words):
        return None
    return words[i], words[i + 1:]
