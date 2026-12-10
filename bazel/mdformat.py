"""mdformat with its plugins, as pinned in bazel/requirements.txt."""

import sys

from mdformat.__main__ import run

sys.exit(run())
