use super::*;
use crate::testing::Scratch;

/// A checkout at <scratch> whose `target` links into its build root, as
/// `builds setup` links it, with a binary in each.
fn checkout_with_products(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let top = scratch.dir.join("top");
    let root = scratch.dir.join("root");
    std::fs::create_dir_all(root.join("target/debug")).unwrap();
    std::fs::create_dir_all(top.join("out")).unwrap();
    std::os::unix::fs::symlink(root.join("target"), top.join("target")).unwrap();
    std::fs::write(root.join("target/debug/tool"), "binary").unwrap();
    std::fs::write(top.join("out/made"), "made").unwrap();
    (top, root)
}

/// A product under the build root is named from it, even through the
/// checkout's link, and one in the checkout alone from the top; one cargo
/// names twice is named once.
#[test]
fn products_are_named_from_the_build_root_or_the_checkout() {
    let scratch = Scratch::new("products-of");
    let (top, root) = checkout_with_products(&scratch);
    let products = Products::of(
        &[
            top.join("target/debug/tool"),
            root.join("target/debug/tool"),
            top.join("out/made"),
        ],
        &top,
        &root,
    )
    .unwrap();
    assert_eq!(products.in_root, vec!["target/debug/tool".to_string()]);
    assert_eq!(products.in_top, vec!["out/made".to_string()]);
}

/// A product outside the checkout and its build root cannot come back.
#[test]
fn a_product_outside_the_checkout_is_an_error() {
    let scratch = Scratch::new("products-outside");
    let (top, root) = checkout_with_products(&scratch);
    let elsewhere = scratch.dir.join("elsewhere");
    std::fs::write(&elsewhere, "x").unwrap();
    let error = Products::of(&[elsewhere], &top, &root).unwrap_err().text();
    assert!(
        error.contains("neither the checkout nor its build root"),
        "{error}"
    );
}

/// The line a host prints reads back as the same products.
#[test]
fn a_hosts_products_line_reads_back() {
    let products = Products {
        root: "/r".to_string(),
        top: "/t".to_string(),
        in_root: vec!["target/debug/tool".to_string()],
        in_top: Vec::new(),
    };
    assert_eq!(Products::in_line(&products.line()), Some(Ok(products)));
    assert_eq!(Products::in_line("Compiling x"), None);
}

/// The products come to the same paths in this Mac's build root and
/// checkout.
#[test]
fn products_come_back_to_the_same_paths() {
    let scratch = Scratch::new("products-back");
    let (top, root) = checkout_with_products(&scratch);
    let products = Products::of(
        &[top.join("target/debug/tool"), top.join("out/made")],
        &top,
        &root,
    )
    .unwrap();
    let (here_top, here_root) = (scratch.dir.join("here-top"), scratch.dir.join("here-root"));
    bring_back(&products, (&here_top, &here_root), &|script| {
        let mut sh = std::process::Command::new("sh");
        sh.arg("-c").arg(script);
        Ok(sh)
    })
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(here_root.join("target/debug/tool")).unwrap(),
        "binary"
    );
    assert_eq!(
        std::fs::read_to_string(here_top.join("out/made")).unwrap(),
        "made"
    );
}
