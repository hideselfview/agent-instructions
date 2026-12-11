"""rust_test as the BUILD files call it (bazel/build_gen_config.py): each test
target runs its binary through bazel/rust_tests.py, builds' tests one process
each. The binary is the target <name>_binary, which the check configuration's
clippy lints and `bazel test` leaves out."""

load("@rules_python//python:py_test.bzl", "py_test")
load("@rules_rust//rust:defs.bzl", _rust_test = "rust_test")

# builds' tests take locks without waiting, which a child that another test of
# the same process starts holds open until it execs.
APART = ["scripts/builds"]

# The shards of the test targets whose whole run takes minutes on one core,
# each a one-core action that runs its part of the tests.
SHARDS = {"scripts/builds:unit_tests": 16}

# The test targets that run a script of the dashboard's page in node, which
# Bazel gives them (CARGO_BIN_EXE_node), never the machine's PATH.
NODE = ["scripts/builds:unit_tests"]

def rust_test(name, size = "medium", tags = [], data = [], exec_properties = None, target_compatible_with = None, **kwargs):
    package = native.package_name()
    apart = package in APART
    binary = name + "_binary"
    _rust_test(
        name = binary,
        data = data,
        tags = tags + ["in-process"],
        target_compatible_with = target_compatible_with,
        **kwargs
    )
    programs = [":builds"] if apart else []
    if "%s:%s" % (package, name) in NODE:
        programs.append("@nodejs_darwin_arm64//:node_bin")
    py_test(
        name = name,
        srcs = ["//bazel:rust_tests.py"],
        main = "//bazel:rust_tests.py",
        args = [
            "apart" if apart else "together",
            "$(rootpath :%s)" % binary,
            package,
        ] + ["$(rootpath %s)" % program for program in programs] + ["--"],
        data = data + programs + [":" + binary],
        exec_properties = exec_properties,
        shard_count = SHARDS.get("%s:%s" % (package, name)),
        size = size,
        tags = tags,
        target_compatible_with = target_compatible_with,
    )
