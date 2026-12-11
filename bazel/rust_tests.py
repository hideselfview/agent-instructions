"""Runs a Rust test binary as cargo would: in its crate's folder, with
CARGO_MANIFEST_DIR set.

Usage: rust_tests.py (together|apart) BINARY CRATE_FOLDER [PROGRAM...] -- [WORD...]

`together` runs the binary once, its tests as threads of one process.
`apart` runs each test in a process of its own, RUST_TEST_THREADS at a time
(the cores the target asks of NativeLink), as builds' tests need: each in a
sandbox that refuses a write outside its temporary folder
(tests/no-machine-temp.sh), with 30 seconds to finish. Every test of builds
runs in under 3 s, and the hosts run at high load. A target with Bazel's
shard_count runs each shard as its own action, which takes every nth of the
tests that match.

Each PROGRAM is a binary the tests start: CARGO_BIN_EXE_<its name> names it.
Each WORD, which Bazel's --test_arg adds, and Bazel's --test_filter reach
libtest.
"""

import concurrent.futures
import os
import pwd
import shutil
import subprocess
import sys
import tempfile

LIMIT = 30


def main():
    mode, binary, folder, *rest = sys.argv[1:]
    programs, words = rest[: rest.index("--")], rest[rest.index("--") + 1 :]
    binary = os.path.abspath(binary)
    env = dict(os.environ)
    for program in programs:
        env["CARGO_BIN_EXE_" + os.path.basename(program)] = os.path.abspath(program)
    if env.get("TESTBRIDGE_TEST_ONLY"):
        words.append(env.pop("TESTBRIDGE_TEST_ONLY"))
    os.chdir(folder)
    env["CARGO_MANIFEST_DIR"] = os.getcwd()
    if mode == "together":
        sys.exit(subprocess.run([binary, *words], env=env).returncode)

    listed = subprocess.run(
        [binary, "--list", "--format", "terse", *words], env=env, stdout=subprocess.PIPE, text=True, check=True
    ).stdout
    tests = [line.removesuffix(": test") for line in listed.splitlines() if line.endswith(": test")]
    if not tests:
        sys.exit("no test matches")
    if "TEST_TOTAL_SHARDS" in env:
        # The file tells Bazel that this runner splits the tests by shard.
        open(env["TEST_SHARD_STATUS_FILE"], "a").close()
        tests = tests[int(env["TEST_SHARD_INDEX"]) :: int(env["TEST_TOTAL_SHARDS"])]

    # In /private/tmp, whose path is short: a test makes sockets in the folder,
    # and a socket's path has at most 103 bytes.
    temp = tempfile.mkdtemp(prefix="bt-", dir="/private/tmp")
    env["TMPDIR"] = temp
    env["HOME"] = pwd.getpwuid(os.getuid()).pw_dir
    env["BUILDS_TEST_PROCESS"] = "1"
    options = [word for word in words if word in ("--nocapture", "--include-ignored", "--ignored")]

    def run(test):
        command = [os.path.abspath("tests/no-machine-temp.sh"), binary, "--exact", test, *options]
        try:
            done = subprocess.run(
                command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=LIMIT
            )
        except subprocess.TimeoutExpired as expired:
            return test, f"ran past {LIMIT} s\n" + (expired.stdout or b"").decode(errors="replace")
        output = done.stdout.decode(errors="replace")
        return test, output if done.returncode != 0 else None

    failed = []
    try:
        with concurrent.futures.ThreadPoolExecutor(int(env.get("RUST_TEST_THREADS", "1"))) as pool:
            for test, output in pool.map(run, tests):
                if output is not None:
                    print(f"---- {test} ----\n{output}")
                    failed.append(test)
    finally:
        shutil.rmtree(temp, ignore_errors=True)
    print(f"{len(tests)} tests, {len(failed)} failed")
    for test in failed:
        print(f"    {test}")
    sys.exit(1 if failed else 0)


main()
