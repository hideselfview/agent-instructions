use super::*;
use crate::testing::Scratch;

#[test]
fn a_made_root_names_its_checkout() {
    let scratch = Scratch::new("roots-make");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1G\n");
    let checkout = Checkout::find(&main.display().to_string()).unwrap();
    let root = make(&tool, &checkout).unwrap();
    assert_eq!(root, checkout.build_root(&tool.places));
    assert!(Root::is_at(&root));
    assert_eq!(Root::named_top(&root).unwrap(), Some(checkout.top.clone()));
}
