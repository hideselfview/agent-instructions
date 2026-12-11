"""Runs shellcheck over the boot script that the cloud boxes' stack template
holds: a test tagged `check` (BUILD.bazel). The template holds the script
because the person uploads that one file to AWS.

Usage: shellcheck_boot.py SHELLCHECK RCFILE TEMPLATE
"""

import os
import sys
import textwrap

shellcheck, rcfile, template = sys.argv[1:]
with open(template, encoding="utf-8") as file:
    lines = file.read().splitlines()

# The script is the block that the one `!Base64 |` item holds: the lines
# indented more than the item.
(start,) = [at for at, line in enumerate(lines) if line.strip() == "- !Base64 |"]
indent = lines[start].index("-")
block = []
for line in lines[start + 1 :]:
    if line.strip() and len(line) - len(line.lstrip()) <= indent:
        break
    block.append(line)

script = os.path.join(os.environ["TEST_TMPDIR"], "boot.sh")
with open(script, "w", encoding="utf-8") as file:
    file.write(textwrap.dedent("\n".join(block)).rstrip() + "\n")
os.execv(shellcheck, [shellcheck, "--rcfile", os.path.abspath(rcfile), script])
