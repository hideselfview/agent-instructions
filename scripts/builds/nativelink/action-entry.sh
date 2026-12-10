#!/bin/bash
# The NativeLink worker runs each action as `action-entry.sh COMMAND...`, and
# builds runs it (`builds worker-action`, scripts/builds/src/worker_action.rs).
# The worker's entrypoint is one program with no arguments of its own, and
# builds' path is in NL_BUILDS (worker.json5.in).
exec "${NL_BUILDS:?the worker sets NL_BUILDS}" worker-action -- "$@"
