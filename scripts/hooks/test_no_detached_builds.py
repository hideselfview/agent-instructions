"""Cases for no-detached-builds.py: python3 scripts/hooks/test_no_detached_builds.py"""

import json
import subprocess
import sys
from pathlib import Path

HOOK = str(Path(__file__).with_name("no-detached-builds.py"))
CASES = [
    (True, 'builds bazel test //bae-store:unit_tests > appbuild.log 2>&1 &'),
    (True, 'builds bazel test //bae-ui:unit_tests > appbuild.log 2>&1 & sleep 20'),
    (True, 'builds bazel test //a:b &'),
    (True, 'cd w && builds bazel test //a:b --test_filter=Foo > log 2>&1 &\nsleep 5; tail log'),
    (True, 'BUILDS_AGENT=a1 builds bazel test //a:b &> log &'),
    (True, 'builds --agent a1 bazel test //a:b > log 2>&1 &'),
    (True, '~/dev/agent-instructions/scripts/builds/target/debug/builds review w --kind code --item 1 &'),
    (True, 'builds land w --done 1 --project bae &'),
    (False, 'builds cargo test -p x > log 2>&1 &'),
    (True, 'scripts/cargo.sh test > log 2>&1 &'),
    (True, './scripts/cargo.sh check &'),
    (True, 'builds bazel test //a:b 2>&1 | tee log &'),
    (True, 'nohup builds bazel test //a:b > log 2>&1'),
    (True, 'nohup builds bazel test //a:b > log 2>&1 &'),
    (True, 'setsid builds bazel test //a:b'),
    (True, 'setsid -f builds review w --kind code'),
    (True, 'cd w && nohup scripts/cargo.sh test'),
    (True, '(builds bazel test //a:b > log 2>&1 &)'),
    (True, '(cd w && builds bazel test //a:b) &'),
    (True, 'cd w; (builds land w --done 1 &) ; echo started'),
    (True, 'builds bazel test //a:b > log 2>&1 & disown'),
    (True, 'builds bazel test //a:b; disown -a'),
    (True, 'bash -c "builds bazel test //a:b > log 2>&1 &"'),
    (True, 'timeout 600 builds bazel test //a:b &'),
    (True, 'builds bazel test //bae-store:unit_tests > log 2>&1 &'),
    (True, 'builds --agent a1 bazel build //:all &'),
    (True, 'nohup builds bazel test //a:b'),
    (True, 'bazel test //a:b &'),
    (True, '/Volumes/Builds/spike-bazel/bin/bazelisk build //a &'),
    (True, 'cd w && nohup bazelisk test //a:b > log 2>&1'),
    (False, 'builds bazel test //a:b'),
    (False, 'builds bazel test //a:b > log 2>&1'),
    (False, 'builds bazel test //a:b 2>&1 | tail -20'),
    (False, 'builds bazel test //a:b &> log'),
    (False, 'builds bazel test //a:b >&2'),
    (False, 'cd w && builds bazel test //a:b --test_filter=Foo'),
    (False, 'cd w && cargo update -p coven && echo done'),
    (False, 'builds bazel test //a:b || echo failed'),
    (False, 'builds land w --done 1 --project bae; builds main sync'),
    (False, 'scripts/cargo.sh test 2>&1 | tail -5'),
    (False, 'builds review wait 12'),
    (False, 'builds item list &'),
    (False, 'sleep 5 &'),
    (False, 'tail -f appbuild.log &'),
    (False, 'cargo build &'),
    (False, 'nohup sleep 9 &'),
    (False, 'echo started & builds bazel test //a:b'),
    (False, 'git commit -m "builds bazel test //a:b > log 2>&1 &"'),
    (False, 'grep -n "nohup builds bazel" notes.txt'),
    (False, 'echo "builds land w &" > fixture.sh'),
    (False, 'disown'),
    (False, 'bash -c "builds bazel test //a:b"'),
    (False, 'builds bazel test //bae-store:unit_tests --test_filter=opens 2>&1 | tail -20'),
    (False, 'bazel query //... > targets.txt'),
    (False, 'grep -n "bazel test" notes.txt &'),
]
bad = 0
for want, cmd in CASES:
    out = subprocess.run([sys.executable, "-I", HOOK], input=json.dumps({"tool_input": {"command": cmd}}),
                         capture_output=True, text=True).stdout
    got = "deny" in out
    print(("ok  " if got == want else "FAIL"), "deny " if got else "allow", cmd.replace("\n", " "))
    bad += got != want
sys.exit(bad)
