use super::*;

/// `cut` of <hunk> of a file at <path>.
fn read(path: &str, hunk: &str) -> (String, LeftOut) {
    let mut left_out = LeftOut::default();
    let kept = cut(Language::of(path), hunk, &mut left_out);
    (kept, left_out)
}

/// A test for each pair of lines that differ only by what builds leaves out:
/// the hunk that changes one into the other goes, in both directions.
macro_rules! noise {
    ($($name:ident: $path:literal, $old:literal, $new:literal;)*) => {$(
        #[test]
        fn $name() {
            assert_eq!(read($path, &changing($old, $new)).0, "");
            assert_eq!(read($path, &changing($new, $old)).0, "");
        }
    )*};
}

/// A test for each pair of lines whose change a reviewer reads.
macro_rules! stays {
    ($($name:ident: $path:literal, $old:literal, $new:literal;)*) => {$(
        #[test]
        fn $name() {
            let hunk = changing($old, $new);
            assert_eq!(read($path, &hunk).0, hunk);
        }
    )*};
}

/// A hunk that changes the line <old> into <new>.
fn changing(old: &str, new: &str) -> String {
    format!("@@ -1 +1 @@\n-{old}\n+{new}\n")
}

noise! {
    a_property_made_public: "a.swift", "var x: Int", "public var x: Int";
    an_initializer_made_internal: "a.swift", "    init() {}", "    internal init() {}";
    a_struct_made_public_and_sendable: "a.swift", "struct A {", "public struct A: Sendable {";
    an_enum_made_sendable: "a.swift", "enum A: String {", "enum A: String, Sendable {";
    a_kotlin_class_and_property: "a.kt", "class A(val x: Int)", "internal class A(public val x: Int)";
    a_rust_function_made_pub: "a.rs", "fn f() {}", "pub fn f() {}";
    a_rust_field_made_pub_crate: "a.rs", "    x: u8,", "    pub(crate) x: u8,";
}

stays! {
    a_changed_value: "a.swift", "var x = 1", "public var x = 2";
    a_word_in_a_string: "a.swift", "let a = \"a public thing\"", "let a = \"a thing\"";
    a_word_in_a_raw_string: "a.swift", "let a = #\"a \" public x\"#", "let a = #\"a \" x\"#";
    a_word_in_a_comment: "a.swift", "f() // a public thing", "f() // a thing";
    a_sendable_type_argument: "a.swift", "let a = [String]()", "let a = [String: Sendable]()";
    a_sendable_closure: "a.swift", "func f(g: () -> Void)", "func f(g: @Sendable () -> Void)";
    a_private_property_opened: "a.swift", "private var x = 1", "var x = 1";
    a_line_indented_more: "a.swift", "var x = 1", "    public var x = 1";
    a_rust_pub_super: "a.rs", "fn f() {}", "pub(super) fn f() {}";
    a_language_with_no_lexer: "a.py", "x = 1", "public x = 1";
    a_csharp_property: "a.cs", "int x;", "public int x;";
    a_change_of_spacing: "a.swift", "a(x)", "a( x )";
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
