"""Cases for background-commands-run-to-the-end.py:
python3 scripts/hooks/test_background_commands_run_to_the_end.py"""

import json
import os
import subprocess
import sys
from pathlib import Path

HOOK = str(Path(__file__).with_name("background-commands-run-to-the-end.py"))

# (tool input, BASH_MAX_TIMEOUT_MS or None, the timeout the hook gives, or None
# when it leaves the call as it is)
CASES = [
    ({"command": "make", "run_in_background": True, "timeout": 600000}, None, 7200000),
    ({"command": "make", "run_in_background": True}, None, 7200000),
    ({"command": "make", "run_in_background": True, "timeout": 15000}, "86400000", 86400000),
    ({"command": "make", "run_in_background": True, "timeout": 9000000}, None, 7200000),
    ({"command": "make", "run_in_background": True}, "not a number", 7200000),
    ({"command": "make", "run_in_background": True}, "0", 7200000),
    ({"command": "make", "timeout": 600000}, None, None),
    ({"command": "make", "run_in_background": False, "timeout": 20000}, None, None),
    ({"command": "make"}, "86400000", None),
]
bad = 0
for tool_input, longest, want in CASES:
    environment = {name: value for name, value in os.environ.items() if name != "BASH_MAX_TIMEOUT_MS"}
    if longest is not None:
        environment["BASH_MAX_TIMEOUT_MS"] = longest
    payload = {"tool_name": "Bash", "tool_input": tool_input}
    out = subprocess.run([sys.executable, "-I", HOOK], input=json.dumps(payload),
                         capture_output=True, text=True, env=environment).stdout
    if out.strip():
        updated = json.loads(out)["hookSpecificOutput"]["updatedInput"]
        got = updated["timeout"]
        kept = {name: value for name, value in updated.items() if name != "timeout"} == {
            name: value for name, value in tool_input.items() if name != "timeout"}
    else:
        got, kept = None, True
    ok = got == want and kept
    print(("ok  " if ok else "FAIL"), got, json.dumps(tool_input), longest)
    bad += not ok
sys.exit(bad)
