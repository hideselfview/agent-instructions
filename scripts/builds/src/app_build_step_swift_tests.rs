use super::*;

/// What xcodebuild printed, in the order it printed it, for a target of two
/// architectures that compiled `C.swift`: a line for the compile as a whole
/// that names no file, and for each architecture one line that names the
/// file's short name first and one that names the file alone; then a file of
/// another target and lines of steps that compile no Swift.
const SAMPLE: &str = "\
SwiftDriver Lib normal arm64 com.apple.xcode.tools.swift.compiler (in target 'Lib' from project 'Lib')
SwiftEmitModule normal arm64 Emitting\\ module\\ for\\ Lib (in target 'Lib' from project 'Lib')
SwiftCompile normal arm64 (in target 'Lib' from project 'Lib')
SwiftCompile normal arm64 Compiling\\ C.swift /w/Sources/Lib/C.swift (in target 'Lib' from project 'Lib')
SwiftCompile normal arm64 /w/Sources/Lib/C.swift (in target 'Lib' from project 'Lib')
SwiftCompile normal x86_64 Compiling\\ C.swift /w/Sources/Lib/C.swift (in target 'Lib' from project 'Lib')
SwiftCompile normal x86_64 /w/Sources/Lib/C.swift (in target 'Lib' from project 'Lib')
SwiftCompile normal arm64 /w/Sources/Lib/A\\ File.swift (in target 'Lib' from project 'Lib')
SwiftCompile normal arm64 /w/bae/Views.swift (in target 'bae' from project 'bae')
Ld /w/dd/Lib.o normal arm64 (in target 'Lib' from project 'Lib')
    cd /w/.swiftpm/xcode
";

fn read(text: &str) -> Vec<TargetFiles> {
    let read = Read::default();
    for line in text.lines() {
        read.line(line);
    }
    read.compiled()
}

fn files(target: &str, files: &[&str]) -> TargetFiles {
    TargetFiles {
        target: target.to_string(),
        files: files.iter().map(|file| file.to_string()).collect(),
    }
}

#[test]
fn each_target_keeps_each_file_it_compiled_once_whatever_the_architectures() {
    assert_eq!(
        read(SAMPLE),
        vec![
            files(
                "Lib",
                &["/w/Sources/Lib/A File.swift", "/w/Sources/Lib/C.swift"]
            ),
            files("bae", &["/w/bae/Views.swift"]),
        ]
    );
}

#[test]
fn lines_that_name_no_swift_file_compile_nothing() {
    assert_eq!(
        read("SwiftCompile normal arm64 (in target 'Lib' from project 'Lib')"),
        vec![]
    );
    assert_eq!(
        read(
            "SwiftDriver Lib normal arm64 com.apple.xcode.tools.swift.compiler (in target 'Lib' from project 'Lib')"
        ),
        vec![]
    );
    assert_eq!(
        read("Copy /w/a.swift /w/b/a.swift (in target 'Lib' from project 'Lib')"),
        vec![]
    );
    assert_eq!(read(""), vec![]);
}
