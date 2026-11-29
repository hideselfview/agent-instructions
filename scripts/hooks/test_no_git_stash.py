"""Cases for no-git-stash.py: python3 scripts/hooks/test_no_git_stash.py"""

import json
import subprocess
import sys
from pathlib import Path

HOOK = str(Path(__file__).with_name("no-git-stash.py"))
CASES = [
    (True, 'git stash'),
    (True, 'git stash push'),
    (True, 'git stash push -u -m "wip probe"'),
    (True, 'git stash -u'),
    (True, 'git stash -p'),
    (True, 'git stash save wip'),
    (True, 'git stash pop'),
    (True, 'git stash pop stash@{1}'),
    (True, 'git stash apply'),
    (True, 'git stash apply 3e193a1'),
    (True, 'git stash drop'),
    (True, 'git stash clear'),
    (True, 'git stash store -m x 3e193a1'),
    (True, 'git stash branch topic'),
    (True, 'git -C /tmp/w stash'),
    (True, 'git -C ~/dev/bae-worktrees/side-2 stash pop'),
    (True, 'git -c core.pager=cat stash push'),
    (True, 'git --git-dir=.git --work-tree=. stash'),
    (True, '/usr/bin/git stash'),
    (True, 'cd /tmp/w && git stash'),
    (True, 'cd /tmp/w && git stash && git pull && git stash pop'),
    (True, 'git status; git stash'),
    (True, 'git status\ngit stash pop'),
    (True, 'git diff || git stash'),
    (True, 'FOO=1 git stash'),
    (True, 'env GIT_PAGER=cat git stash pop'),
    (True, 'timeout 60 git stash'),
    (True, 'nohup git stash drop &'),
    (True, 'git stash > /tmp/out 2>&1'),
    (True, 'echo $(git stash)'),
    (True, 'x=`git stash`'),
    (True, '(git stash)'),
    (True, 'bash -c "git stash"'),
    (True, "sh -c 'cd /tmp/w && git stash pop'"),
    (True, "builds lock bae sh -c 'git stash'"),
    (True, 'eval "git stash pop"'),
    (False, 'git stash list'),
    (False, 'git stash list --format="%H %gs"'),
    (False, 'git stash show'),
    (False, 'git stash show -p stash@{0}'),
    (False, 'git -C /tmp/w stash list'),
    (False, 'cd /tmp/w && git stash show -p 3e193a1'),
    (False, 'git stash create'),
    (False, 'git status'),
    (False, 'git commit -m "never run git stash; commit instead"'),
    (False, 'grep -rn "git stash pop" scripts'),
    (False, 'echo "git stash"'),
    (False, 'git log --grep stash'),
    (False, 'git show stash@{0}'),
    (False, 'bash -c "git stash list"'),
]
bad = 0
for want, cmd in CASES:
    out = subprocess.run([sys.executable, "-I", HOOK], input=json.dumps({"tool_input": {"command": cmd}}),
                         capture_output=True, text=True).stdout
    got = "deny" in out
    print(("ok  " if got == want else "FAIL"), "deny " if got else "allow", cmd.replace("\n", " "))
    bad += got != want
sys.exit(bad)
