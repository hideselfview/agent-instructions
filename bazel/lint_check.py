"""Runs a formatter's check or a linter over files of one suffix: a test
tagged `check` (BUILD.bazel).

Usage: lint_check.py SUFFIX PROGRAM [ARG...]

The files are those below the working folder whose names end in SUFFIX, which
the test's data holds.
"""

import os
import sys

suffix, program, *args = sys.argv[1:]
files = sorted(
    os.path.relpath(os.path.join(folder, name))
    for folder, _, names in os.walk(".", followlinks=True)
    for name in names
    if name.endswith(suffix) and not os.path.relpath(folder).startswith("..")
)
if not files:
    sys.exit(f"no {suffix} file to check")
if "/" in program:
    program = os.path.abspath(program)
os.execvp(program, [program, *args, *files])
