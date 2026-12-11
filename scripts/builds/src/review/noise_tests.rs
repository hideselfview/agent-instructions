use super::*;

/// `cut` of <hunk> of a file at <path>.
fn read(path: &str, hunk: &str) -> (String, LeftOut) {
    let mut left_out = LeftOut::default();
    let kept = cut(Language::of(path), hunk, &mut left_out);
    (kept, left_out)
}

#[test]
fn a_line_that_gains_only_a_modifier_or_a_conformance_is_noise() {
    let pairs = [
        ("a.swift", "var x: Int", "public var x: Int"),
        ("a.swift", "    init() {}", "    internal init() {}"),
        ("a.swift", "struct A {", "public struct A: Sendable {"),
        ("a.swift", "enum A: String {", "enum A: String, Sendable {"),
        (
            "a.kt",
            "class A(val x: Int)",
            "internal class A(public val x: Int)",
        ),
        ("a.rs", "fn f() {}", "pub fn f() {}"),
        ("a.rs", "    x: u8,", "    pub(crate) x: u8,"),
    ];
    for (path, old, new) in pairs {
        for (old, new) in [(old, new), (new, old)] {
            let (kept, _) = read(path, &format!("@@ -1 +1 @@\n-{old}\n+{new}\n"));
            assert_eq!(kept, "", "{path}: {old} to {new}");
        }
    }
}

#[test]
fn a_line_that_changes_more_than_a_modifier_stays() {
    let pairs = [
        ("a.swift", "var x = 1", "public var x = 2"),
        (
            "a.swift",
            "let a = \"a public thing\"",
            "let a = \"a thing\"",
        ),
        (
            "a.swift",
            "let a = [String]()",
            "let a = [String: Sendable]()",
        ),
        (
            "a.swift",
            "func f(g: () -> Void)",
            "func f(g: @Sendable () -> Void)",
        ),
        ("a.swift", "private var x = 1", "var x = 1"),
        ("a.swift", "var x = 1", "    public var x = 1"),
        ("a.rs", "fn f() {}", "pub(super) fn f() {}"),
        ("a.py", "x = 1", "public x = 1"),
        ("a.swift", "a(x)", "a( x )"),
    ];
    for (path, old, new) in pairs {
        let hunk = format!("@@ -1 +1 @@\n-{old}\n+{new}\n");
        assert_eq!(read(path, &hunk).0, hunk, "{path}: {old} to {new}");
    }
}

#[test]
fn the_lines_that_stay_keep_their_numbers() {
    let hunk = "@@ -10,5 +10,6 @@ struct A {\n import A\n+import B\n+@testable import C\n-var x\n+public var x\n \n-old()\n+new()\n }\n";
    let (kept, left_out) = read("a.swift", hunk);
    assert_eq!(
        kept,
        "@@ -12,3 +14,3 @@ struct A {\n \n-old()\n+new()\n }\n"
    );
    let report = left_out.report().unwrap();
    assert!(report.contains("import lines (2 lines"), "{report}");
    assert!(report.contains("conformance (2 lines"), "{report}");
}

#[test]
fn a_hunk_that_only_deletes_once_its_noise_is_gone_goes_whole() {
    let (kept, left_out) = read("a.rs", "@@ -1,2 +1 @@\n-gone();\n+use a::B;\n-also();\n");
    assert_eq!(kept, "");
    let report = left_out.report().unwrap();
    assert!(report.contains("only delete (2 lines"), "{report}");
}

#[test]
fn a_blank_context_line_with_no_sign_stays_in_the_hunk() {
    let (kept, _) = read("a.swift", "@@ -1,2 +1,3 @@\n+import A\n\n-old()\n+new()\n");
    assert_eq!(kept, "@@ -1,2 +2,2 @@\n\n-old()\n+new()\n");
}
