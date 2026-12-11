"""//:format's program: bazel/format.py with each formatter and the BUILD
generator, and the Mac's Rust toolchain's cargo and rustc, which the generator
runs. The program runs on the Mac whichever platform //bazel/config:rust_exec
compiles on, so it names that toolchain rather than resolving one."""

def _format_impl(ctx):
    toolchain = ctx.attr.toolchain[platform_common.ToolchainInfo]
    script = ctx.actions.declare_file(ctx.label.name + ".sh")

    def runfile(file):
        # bazel run starts the program in its runfiles' main folder; another
        # repository's files are beside it.
        return '"$PWD/%s"' % file.short_path

    ctx.actions.write(
        script,
        "\n".join([
            "#!/bin/bash",
            "set -euo pipefail",
            "export RUSTFMT=" + runfile(toolchain.rustfmt),
            "export CARGO=" + runfile(toolchain.cargo),
            "export RUSTC=" + runfile(toolchain.rustc),
            "export BUILD_GEN=" + runfile(ctx.file.generator),
            "export MDFORMAT=" + runfile(ctx.executable.mdformat),
            "export KTLINT=" + runfile(ctx.executable.ktlint),
            'exec %s "$@"' % runfile(ctx.executable.tool),
            "",
        ]),
        is_executable = True,
    )
    runfiles = ctx.runfiles(
        files = [toolchain.rustfmt, toolchain.cargo, toolchain.rustc, ctx.file.generator],
        transitive_files = depset(transitive = [toolchain.rustc_lib, toolchain.rust_std]),
    )
    for program in [ctx.attr.tool, ctx.attr.mdformat, ctx.attr.ktlint]:
        runfiles = runfiles.merge(program[DefaultInfo].default_runfiles)
    runfiles = runfiles.merge(ctx.runfiles([ctx.executable.tool, ctx.executable.mdformat, ctx.executable.ktlint]))
    return [DefaultInfo(executable = script, runfiles = runfiles)]

format_binary = rule(
    implementation = _format_impl,
    executable = True,
    attrs = {
        "generator": attr.label(allow_single_file = True, mandatory = True),
        "ktlint": attr.label(executable = True, cfg = "target", mandatory = True),
        "mdformat": attr.label(executable = True, cfg = "target", mandatory = True),
        "tool": attr.label(executable = True, cfg = "target", mandatory = True),
        "toolchain": attr.label(
            default = "@rust_macos_aarch64__aarch64-apple-darwin__stable_tools//:rust_toolchain",
            providers = [platform_common.ToolchainInfo],
        ),
    },
)
