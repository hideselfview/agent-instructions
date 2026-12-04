use super::*;
use crate::design::Frame;
use crate::names::App;
use crate::render::board::render;
use crate::render::fixture;
use crate::settings::Settings;

const BOX: Bounds = Bounds {
    x: 0.0,
    y: 0.0,
    width: 10.0,
    height: 10.0,
};

fn node(id: &str, role: &str, children: &[&str]) -> Raw {
    Raw {
        id: id.to_string(),
        chrome_role: role.to_string(),
        children: children.iter().map(|c| c.to_string()).collect(),
        geometry: Some(Geometry {
            bounds: BOX,
            size: None,
            weight: None,
            color: None,
            placeholder: None,
            field_value: None,
            value_text: None,
            spoken: None,
            current: false,
            in_selected: false,
            component: None,
            cover: Cover::Clear,
            secret: false,
        }),
        ..Raw::default()
    }
}

fn named(mut node: Raw, name: &str) -> Raw {
    node.name = Some(Name {
        text: name.to_string(),
        origin: Origin::Computed,
    });
    node
}

fn given(node: Raw, name: &str) -> Raw {
    let mut node = named(node, name);
    node.name.as_mut().unwrap().origin = Origin::Given;
    node
}

#[test]
fn chrome_roles_become_the_shots_words() {
    let words: Vec<Role> = [
        "button",
        "switch",
        "checkbox",
        "radio",
        "textbox",
        "searchbox",
        "combobox",
        "listbox",
        "tab",
        "link",
        "img",
        "slider",
        "progressbar",
        "spinbutton",
        "StaticText",
        "heading",
    ]
    .iter()
    .map(|r| Role::of(r))
    .collect();
    use Role::*;
    assert_eq!(
        words,
        [
            Button, Toggle, Toggle, Radio, Field, Field, Popup, Popup, Tab, Link, Image, Slider,
            Progress, Stepper, Text, Other
        ]
    );
}

#[test]
fn a_controls_text_is_its_name_and_not_an_element() {
    let raw = [
        node("1", "RootWebArea", &["2"]),
        named(node("2", "button", &["3"]), "Add library\u{2026}"),
        named(node("3", "StaticText", &[]), "Add library\u{2026}"),
    ];
    let elements = build(&raw, Platform::Mac).unwrap();
    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].role, Role::Button);
    assert_eq!(elements[0].label.as_deref(), Some("Add library\u{2026}"));
}

#[test]
fn an_unnamed_fields_text_is_its_value_and_not_an_element() {
    let mut field = node("2", "textbox", &["3"]);
    field.value = Some("harbor".to_string());
    let raw = [
        node("1", "RootWebArea", &["2"]),
        field,
        named(node("3", "StaticText", &[]), "harbor"),
    ];
    let elements = build(&raw, Platform::Android).unwrap();
    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].role, Role::Field);
    assert_eq!(elements[0].value.as_deref(), Some("harbor"));
}

#[test]
fn ignored_nodes_are_left_out_and_their_children_attach_to_the_next_kept_ancestor() {
    let mut hidden = named(node("3", "StaticText", &[]), "Note");
    hidden.ignored = true;
    let mut wrapper = node("2", "group", &["3", "4"]);
    wrapper.ignored = true;
    let raw = [
        node("1", "list", &["2"]),
        wrapper,
        hidden,
        named(node("4", "StaticText", &[]), "Visible"),
    ];
    let elements = build(&raw, Platform::Mac).unwrap();
    assert_eq!(elements.len(), 2);
    assert_eq!(elements[0].native, "list");
    assert_eq!(elements[1].label.as_deref(), Some("Visible"));
    assert_eq!(elements[1].parent, Some(0));
}

fn order(elements: &[Element]) -> Vec<&str> {
    elements
        .iter()
        .map(|e| e.label.as_deref().unwrap_or(&e.native))
        .collect()
}

#[test]
fn an_open_menu_is_read_after_the_page_it_opens_over_on_a_mac() {
    let raw = [
        node("1", "list", &["2", "3", "5"]),
        named(node("2", "button", &[]), "Kitchen"),
        node("3", "menu", &["4"]),
        named(node("4", "button", &[]), "Details"),
        named(node("5", "button", &[]), "Den"),
    ];
    let elements = build(&raw, Platform::Mac).unwrap();
    assert_eq!(
        order(&elements),
        ["list", "Kitchen", "Den", "menu", "Details"]
    );
    assert_eq!(elements[3].parent, Some(0));
    assert_eq!(elements[4].parent, Some(3));
}

#[test]
fn an_android_menu_is_read_before_the_page_it_opens_over() {
    let raw = [
        node("1", "list", &["2", "3", "5"]),
        named(node("2", "button", &[]), "Kitchen"),
        node("3", "menu", &["4"]),
        named(node("4", "button", &[]), "Details"),
        named(node("5", "button", &[]), "Den"),
    ];
    let elements = build(&raw, Platform::Android).unwrap();
    assert_eq!(
        order(&elements),
        ["menu", "Details", "list", "Kitchen", "Den"]
    );
    assert_eq!(elements[0].parent, None, "a window hangs from no page node");
    assert_eq!(elements[1].parent, Some(0));
    assert_eq!(elements[2].parent, None);
    assert_eq!(elements[3].parent, Some(2));
    assert_eq!(elements[4].parent, Some(2));
}

#[test]
fn an_android_dialog_is_read_before_the_page_it_opens_over() {
    let raw = [
        node("1", "list", &["2", "3"]),
        named(node("2", "button", &[]), "Page"),
        given(node("3", "dialog", &["4"]), "Pair with Kitchen"),
        named(node("4", "button", &[]), "Cancel"),
    ];
    let elements = build(&raw, Platform::Android).unwrap();
    assert_eq!(
        order(&elements),
        ["Pair with Kitchen", "Cancel", "list", "Page"]
    );
}

#[test]
fn android_windows_are_read_in_tree_order_each_without_the_windows_in_it() {
    let raw = [
        node("1", "list", &["2", "3", "7", "9"]),
        named(node("2", "button", &[]), "Page"),
        given(node("3", "dialog", &["4", "5"]), "Sheet"),
        named(node("4", "button", &[]), "In sheet"),
        node("5", "menu", &["6"]),
        named(node("6", "button", &[]), "In nested menu"),
        node("7", "menu", &["8"]),
        named(node("8", "button", &[]), "In second menu"),
        named(node("9", "button", &[]), "Footer"),
    ];
    let elements = build(&raw, Platform::Android).unwrap();
    assert_eq!(
        order(&elements),
        [
            "Sheet",
            "In sheet",
            "menu",
            "In nested menu",
            "menu",
            "In second menu",
            "list",
            "Page",
            "Footer"
        ]
    );
}

#[test]
fn an_ignored_android_window_is_no_window() {
    let mut hidden = given(node("3", "dialog", &["4"]), "Hidden");
    hidden.ignored = true;
    let raw = [
        node("1", "list", &["2", "3"]),
        named(node("2", "button", &[]), "Page"),
        hidden,
        named(node("4", "button", &[]), "Inside"),
    ];
    let elements = build(&raw, Platform::Android).unwrap();
    assert_eq!(order(&elements), ["list", "Page", "Inside"]);
}

#[test]
fn a_dialog_stays_in_its_place_on_a_mac() {
    let raw = [
        node("1", "list", &["2", "3", "5"]),
        named(node("2", "button", &[]), "Before"),
        given(node("3", "dialog", &["4"]), "Sheet"),
        named(node("4", "button", &[]), "Inside"),
        named(node("5", "button", &[]), "After"),
    ];
    let elements = build(&raw, Platform::Mac).unwrap();
    assert_eq!(
        order(&elements),
        ["list", "Before", "Sheet", "Inside", "After"]
    );
}

#[test]
fn open_menus_are_read_in_the_order_the_page_opens_them() {
    let mut hidden = node("6", "menu", &["7"]);
    hidden.ignored = true;
    let raw = [
        node("1", "list", &["2", "4", "6", "8"]),
        node("2", "menu", &["3"]),
        named(node("3", "button", &[]), "First"),
        node("4", "menu", &["5"]),
        named(node("5", "button", &[]), "Second"),
        hidden,
        named(node("7", "button", &[]), "Inside a hidden menu"),
        named(node("8", "button", &[]), "Page"),
    ];
    let elements = build(&raw, Platform::Mac).unwrap();
    let order: Vec<_> = elements
        .iter()
        .map(|e| e.label.as_deref().unwrap_or(&e.native))
        .collect();
    assert_eq!(
        order,
        [
            "list",
            "Inside a hidden menu",
            "Page",
            "menu",
            "First",
            "menu",
            "Second"
        ],
        "an ignored menu is no window: its visible children stay in the page"
    );
}

#[test]
fn a_button_that_opens_a_menu_is_a_popup() {
    let mut menu = named(node("2", "button", &[]), "Never");
    menu.has_popup = true;
    let raw = [
        node("1", "list", &["2", "3"]),
        menu,
        named(node("3", "button", &[]), "Set up"),
    ];
    let elements = build(&raw, Platform::Mac).unwrap();
    assert_eq!(elements[1].role, Role::Popup);
    assert_eq!(elements[2].role, Role::Button);
}

#[test]
fn an_android_board_keeps_a_button_that_opens_a_menu_a_button() {
    let mut menu = named(node("2", "button", &[]), "More");
    menu.has_popup = true;
    let mut combo = named(node("3", "combobox", &[]), "Sort");
    combo.has_popup = true;
    let raw = [node("1", "list", &["2", "3"]), menu, combo];
    let elements = build(&raw, Platform::Android).unwrap();
    assert_eq!(elements[1].role, Role::Button);
    assert_eq!(elements[2].role, Role::Popup);
}

#[test]
fn a_node_of_role_other_keeps_a_label_its_board_gives_and_not_one_chrome_computes() {
    let raw = [
        node("1", "list", &["2", "3", "4"]),
        given(node("2", "menuitem", &[]), "5 of 5 stars"),
        named(node("3", "heading", &[]), "Shuffle"),
        node("4", "group", &[]),
    ];
    let elements = build(&raw, Platform::Android).unwrap();
    assert_eq!(elements[1].role, Role::Other);
    assert_eq!(elements[1].label.as_deref(), Some("5 of 5 stars"));
    assert_eq!(elements[2].label, None, "a name from content is no label");
    assert_eq!(elements[3].label, None, "a node with no name has no label");
}

#[test]
fn a_named_node_of_role_other_with_no_sources_is_an_error() {
    let mut unsent = named(node("2", "menuitem", &[]), "Play next");
    unsent.name.as_mut().unwrap().origin = Origin::Unsent;
    let raw = [node("1", "list", &["2"]), unsent];
    assert!(matches!(
        build(&raw, Platform::Android),
        Err(ReadError::NoNameSources { id, .. }) if id == "2"
    ));
}

#[test]
fn a_child_the_tree_does_not_hold_is_an_error() {
    let raw = [node("1", "list", &["2"])];
    assert!(matches!(build(&raw, Platform::Mac), Err(ReadError::NoNode(id)) if id == "2"));
}

#[test]
fn colours_are_srgb_with_alpha_or_absent() {
    assert_eq!(srgb("rgb(27, 27, 34)").as_deref(), Some("#1B1B22FF"));
    assert_eq!(srgb("rgba(255, 0, 128, 0.5)").as_deref(), Some("#FF008080"));
    assert_eq!(srgb("color(srgb 1 0 0)"), None);
}

const BOARD: &str = r##"<x-dc><helmet><style>body{margin:0;font:13px sans-serif}</style></helmet>
<div style="width:400px"><span id="short" style="font-weight:600">Short</span></div>
<button>Add <b>library</b>&hellip;</button>
<div role="switch" aria-checked="true" aria-label="Sync" tabindex="0">x</div>
<div role="switch" aria-checked="false" aria-label="Offline" tabindex="0">x</div>
<div role="radio" aria-checked="true" aria-label="Dark" tabindex="0">x</div>
<input type="text" aria-label="Name" placeholder="Library name" value="Odile">
<input type="text" aria-label="Restore" placeholder="Restore code">
<input type="password" aria-label="Secret" value="abc">
<input type="password" aria-label="Secret empty" value="">
<div role="textbox" aria-label="Code empty"><span aria-hidden="true">Code empty</span></div>
<div role="textbox" aria-label="Code typed">CVR1 ABCD</div>
<select aria-label="Mode"><option>Never</option><option selected>Always</option></select>
<div role="tab" aria-selected="true" tabindex="0">Library</div>
<a href="#x">More</a>
<button aria-current="page">Open pane</button>
<button aria-current="false">Closed pane</button>
<button>Plain pane</button>
<div role="row" aria-selected="true"><span>Picked one</span><div><span>Picked two</span></div><div aria-selected="false"><span>Unpicked inside</span></div><img alt="Picked art" width="10" height="10" src="data:image/gif;base64,R0lGODlhAQABAAAAACw="></div>
<div role="row" aria-selected="false"><span>Other row</span><img alt="Other art" width="10" height="10" src="data:image/gif;base64,R0lGODlhAQABAAAAACw="></div>
<p>Plain words</p>
<img alt="Cover" width="10" height="10" src="data:image/gif;base64,R0lGODlhAQABAAAAACw=">
<div role="slider" aria-valuenow="5" aria-valuemin="0" aria-valuemax="10" aria-label="Volume" tabindex="0">x</div>
<div role="slider" aria-valuenow="34" aria-valuetext="1:42" aria-valuemin="0" aria-valuemax="100" aria-label="Position" tabindex="0">x</div>
<div role="progressbar" aria-valuenow="40" aria-valuetext="40 percent" aria-valuemin="0" aria-valuemax="100" aria-label="Import">x</div>
<span role="spinbutton" aria-label="Number of CD" tabindex="0">1</span>
<p aria-hidden="true">Note for the builder</p>
<p>Words   with
   <span>spans</span> mixed</p>
<button disabled>Off</button>
<ul style="padding-left:16px"><li><span>First address</span><button aria-label="Copy first">c</button></li><li><span>Second address</span></li></ul>
<button aria-haspopup="menu">Never</button>
<div class="demo-keyboard" aria-hidden="true" style="position:absolute;left:0;top:400px;width:300px;height:150px">k</div>
</x-dc>"##;

async fn read_fixture() -> Vec<Element> {
    read_fixture_on(Platform::Mac).await
}

async fn read_fixture_on(platform: Platform) -> Vec<Element> {
    let root = fixture::tree(&[("fixture.roles", BOARD)]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.roles");
        let rendered = render(&page, "fixture.roles", &url, Frame { w: 500, h: 600 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, platform).await
    })
    .await;
    elements.unwrap()
}

fn find<'a>(elements: &'a [Element], role: Role, label: &str) -> &'a Element {
    elements
        .iter()
        .find(|e| e.role == role && e.label.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no {role:?} {label:?} in {elements:#?}"))
}

#[tokio::test]
async fn an_ios_board_gives_a_slider_its_aria_valuetext_and_a_range_with_none_its_number() {
    let elements = read_fixture_on(Platform::Ios).await;
    assert_eq!(
        find(&elements, Role::Slider, "Position").value.as_deref(),
        Some("1:42")
    );
    assert_eq!(
        find(&elements, Role::Slider, "Volume").value.as_deref(),
        Some("5")
    );
    assert_eq!(
        find(&elements, Role::Progress, "Import").value.as_deref(),
        Some("40"),
        "an iOS progress bar's shot value is its percent number"
    );
}

#[tokio::test]
async fn a_board_reads_elements_with_area_inside_its_frame_and_overflow_clips() {
    let root = fixture::tree(&[(
        "fixture.clips",
        r#"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}</style></helmet>
<div style="height:30px;overflow:auto">
  <div style="height:60px;overflow:hidden">
    <div>Inside</div><div>Partly inside</div><div>Below the scroll area</div>
  </div>
</div>
<div style="width:100px;overflow-x:clip;white-space:nowrap">
  <div style="margin-left:90px">Partly across</div>
  <div style="margin-left:100px">Past the right edge</div>
</div>
<div style="height:0;overflow:hidden">
  <div>Inside a hidden box</div>
  <button style="position:absolute;top:80px">Outside the clip</button>
</div>
<div style="position:absolute;top:110px">Partly in the window</div>
<div style="position:absolute;top:130px">Below the window</div>
</x-dc>"#,
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.clips");
        let rendered = render(&page, "fixture.clips", &url, Frame { w: 300, h: 120 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, Platform::Mac)
            .await
            .unwrap()
    })
    .await;
    let labels: Vec<_> = elements.iter().filter_map(|e| e.label.as_deref()).collect();
    assert_eq!(
        labels,
        [
            "Inside",
            "Partly inside",
            "Partly across",
            "Outside the clip",
            "Partly in the window",
        ]
    );
    let partial = find(&elements, Role::Text, "Partly across");
    assert!(partial.bounds.x + partial.bounds.width > 100.0);
}

#[tokio::test]
async fn an_ios_board_lists_no_row_a_scroll_container_clips() {
    let root = fixture::tree(&[(
        "fixture.scrolled",
        r#"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}</style></helmet>
<div style="height:30px;overflow:hidden">
  <div>First row</div><div>Second row</div><div>Third row</div>
</div>
<div style="height:0;overflow:hidden"><div>Collapsed</div></div>
<div style="height:30px;overflow:hidden"><div style="margin-top:200px">Below the frame</div></div>
</x-dc>"#,
    )]);
    let labels = |platform| {
        let root = root.path();
        async move {
            fixture::with_browser(root, async |server, chrome| {
                let page = chrome.new_page().await.unwrap();
                let url = server.board_url("fixture.scrolled");
                let rendered = render(&page, "fixture.scrolled", &url, Frame { w: 300, h: 120 })
                    .await
                    .unwrap();
                elements(&page, rendered.frame, None, platform)
                    .await
                    .unwrap()
                    .iter()
                    .filter_map(|e| e.label.clone())
                    .collect::<Vec<_>>()
            })
            .await
        }
    };
    assert_eq!(labels(Platform::Ios).await, ["First row", "Second row"]);
    assert_eq!(labels(Platform::Mac).await, ["First row", "Second row"]);
}

#[tokio::test]
async fn an_element_is_shown_only_when_half_of_it_shows() {
    let root = fixture::tree(&[(
        "fixture.slivers",
        r#"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}button{display:block;height:20px;padding:0;border:0}</style></helmet>
<div style="height:50px;overflow:hidden">
  <button>First</button><button>Second</button><button>Half shown</button>
</div>
<div style="height:44px;overflow:hidden">
  <button>Other first</button><button>Other second</button><button>Sliver</button>
</div>
</x-dc>"#,
    )]);
    let labels = |platform| {
        let root = root.path();
        async move {
            fixture::with_browser(root, async |server, chrome| {
                let page = chrome.new_page().await.unwrap();
                let url = server.board_url("fixture.slivers");
                let rendered = render(&page, "fixture.slivers", &url, Frame { w: 300, h: 120 })
                    .await
                    .unwrap();
                elements(&page, rendered.frame, None, platform)
                    .await
                    .unwrap()
                    .iter()
                    .filter_map(|e| e.label.clone())
                    .collect::<Vec<_>>()
            })
            .await
        }
    };
    // The iOS list drops a row that shows under half its height with its text.
    assert_eq!(
        labels(Platform::Ios).await,
        [
            "First",
            "Second",
            "Half shown",
            "Other first",
            "Other second"
        ]
    );
    // The Mac list keeps any element that overlaps its area.
    assert!(labels(Platform::Mac).await.contains(&"Sliver".to_string()));
}

#[tokio::test]
async fn a_clipped_fields_typed_text_is_no_element() {
    let root = fixture::tree(&[(
        "fixture.clipped-field",
        r#"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}</style></helmet>
<div style="height:40px;overflow:hidden">
  <div><input aria-label="Shown" value="Shown value"></div>
  <div style="margin-top:40px"><input aria-label="Hidden" value="Hidden value"></div>
</div>
</x-dc>"#,
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.clipped-field");
        let rendered = render(
            &page,
            "fixture.clipped-field",
            &url,
            Frame { w: 300, h: 200 },
        )
        .await
        .unwrap();
        elements(&page, rendered.frame, None, Platform::Mac)
            .await
            .unwrap()
    })
    .await;
    let labels: Vec<_> = elements.iter().filter_map(|e| e.label.as_deref()).collect();
    assert_eq!(labels, ["Shown"], "{elements:#?}");
}

#[tokio::test]
async fn a_boards_on_screen_keyboard_is_found_and_not_an_element() {
    let root = fixture::tree(&[("fixture.roles", BOARD)]);
    let found = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.roles");
        let rendered = render(&page, "fixture.roles", &url, Frame { w: 500, h: 600 })
            .await
            .unwrap();
        (
            unshot(
                &page,
                &[".demo-keyboard".to_string()],
                "document",
                (0.0, 0.0),
            )
            .await
            .unwrap(),
            elements(&page, rendered.frame, None, Platform::Android)
                .await
                .unwrap(),
        )
    })
    .await;
    let (boxes, elements) = found;
    assert_eq!(boxes.len(), 1);
    assert_eq!((boxes[0].width, boxes[0].height), (300.0, 150.0));
    assert!(!elements.iter().any(|e| e.label.as_deref() == Some("k")));
}

#[tokio::test]
async fn a_board_reads_as_the_shots_do() {
    let elements = read_fixture().await;

    let button = find(&elements, Role::Button, "Add library\u{2026}");
    assert!(button.enabled);
    assert!(
        !elements
            .iter()
            .any(|e| e.role == Role::Text
                && e.label.as_deref().is_some_and(|l| l.starts_with("Add"))),
        "the button's text is its name only"
    );
    assert!(!find(&elements, Role::Button, "Off").enabled);
    find(&elements, Role::Popup, "Never");

    assert_eq!(
        find(&elements, Role::Toggle, "Sync").value.as_deref(),
        Some("on")
    );
    assert_eq!(
        find(&elements, Role::Toggle, "Offline").value.as_deref(),
        Some("off")
    );
    assert_eq!(find(&elements, Role::Radio, "Dark").selected, Some(true));

    let field = find(&elements, Role::Field, "Name");
    assert_eq!(field.value.as_deref(), Some("Odile"));
    assert_eq!(field.placeholder.as_deref(), Some("Library name"));
    let empty = find(&elements, Role::Field, "Restore");
    assert_eq!(
        empty.value.as_deref(),
        Some(""),
        "an empty field's value is not its placeholder"
    );
    assert_eq!(empty.placeholder.as_deref(), Some("Restore code"));
    assert_eq!(
        find(&elements, Role::Field, "Secret").value.as_deref(),
        Some("\u{F79A}"),
        "a password field reads masked, as a Mac's secure field does"
    );
    assert_eq!(
        find(&elements, Role::Field, "Secret empty")
            .value
            .as_deref(),
        Some("")
    );
    assert_eq!(
        find(&elements, Role::Field, "Code empty").value.as_deref(),
        Some("")
    );
    assert_eq!(
        find(&elements, Role::Field, "Code typed").value.as_deref(),
        Some("CVR1 ABCD")
    );

    assert_eq!(
        find(&elements, Role::Popup, "Mode").value.as_deref(),
        Some("Always")
    );
    assert_eq!(find(&elements, Role::Tab, "Library").selected, Some(true));
    find(&elements, Role::Link, "More");
    assert_eq!(
        find(&elements, Role::Button, "Open pane").selected,
        Some(true)
    );
    assert_ne!(
        find(&elements, Role::Button, "Closed pane").selected,
        Some(true)
    );
    assert_ne!(
        find(&elements, Role::Button, "Plain pane").selected,
        Some(true)
    );
    assert_eq!(
        find(&elements, Role::Text, "Picked one").selected,
        Some(true),
        "a text in a row that marks itself selected reads as selected, as the Mac's does"
    );
    assert_eq!(
        find(&elements, Role::Text, "Picked two").selected,
        Some(true),
        "a text deeper in the selected row reads as selected too"
    );
    for unselected in ["Unpicked inside", "Other row", "Plain words"] {
        assert_ne!(
            find(&elements, Role::Text, unselected).selected,
            Some(true),
            "{unselected:?} sits under no selected ancestor"
        );
    }
    assert_eq!(
        find(&elements, Role::Image, "Picked art").selected,
        Some(true),
        "an image in the selected row reads as selected, as the Mac's does"
    );
    for unselected in ["Other art", "Cover"] {
        assert_ne!(
            find(&elements, Role::Image, unselected).selected,
            Some(true),
            "{unselected:?} sits under no selected ancestor"
        );
    }
    find(&elements, Role::Stepper, "Number of CD");
    assert_eq!(
        find(&elements, Role::Slider, "Volume").value.as_deref(),
        Some("5")
    );
    assert_eq!(
        find(&elements, Role::Slider, "Position").value.as_deref(),
        Some("34"),
        "a Mac shot gives a slider its number, so its board does too"
    );
    assert_eq!(
        find(&elements, Role::Progress, "Import").value.as_deref(),
        Some("40")
    );

    assert!(
        !elements
            .iter()
            .any(|e| e.label.as_deref().is_some_and(|l| l.contains("builder"))),
        "an aria-hidden note is left out"
    );
    find(&elements, Role::Text, "Words with");
    find(&elements, Role::Text, "spans");
    find(&elements, Role::Text, "mixed");
}

#[tokio::test]
async fn a_board_element_is_read_where_the_board_draws_it_after_its_transforms() {
    let root = fixture::tree(&[(
        "fixture.transforms",
        r#"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}
.raised{position:absolute;left:20px;top:50px;transform:translateY(-10px)}
.spun{position:absolute;left:100px;top:50px;width:40px;height:20px;rotate:90deg;scale:2}
.moved{position:absolute;left:200px;top:50px;translate:30px 30px}
.centred{position:absolute;left:50%;top:120px;transform:translateX(-50%);margin:0;font-size:16px}</style></helmet>
<button class="raised">Raised</button>
<button class="spun">Spun</button>
<div class="moved">Moved words</div>
<h1 class="centred">Storage</h1>
</x-dc>"#,
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.transforms");
        let rendered = render(&page, "fixture.transforms", &url, Frame { w: 300, h: 150 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, Platform::Ios)
            .await
            .unwrap()
    })
    .await;
    let near = |got: f64, want: f64| (got - want).abs() < 0.01;
    let raised = find(&elements, Role::Button, "Raised");
    assert_eq!(raised.bounds.y, 40.0, "{:?}", raised.bounds);
    // Turned a quarter and doubled about its centre (120, 60): 40 wide, 80 high.
    let spun = find(&elements, Role::Button, "Spun").bounds;
    assert!(
        near(spun.x, 100.0)
            && near(spun.y, 20.0)
            && near(spun.width, 40.0)
            && near(spun.height, 80.0),
        "{spun:?}"
    );
    let moved = find(&elements, Role::Text, "Moved words");
    // The words' box sits inside the 20 pt line the layout gives them, moved 30 down.
    assert_eq!(moved.bounds.x, 230.0);
    assert!((80.0..82.0).contains(&moved.bounds.y), "{:?}", moved.bounds);
    // A title the board centres with half its own width is read centred, as
    // the board's picture draws it.
    let centred = find(&elements, Role::Text, "Storage").bounds;
    assert!(
        (centred.x + centred.width / 2.0 - 150.0).abs() < 0.5,
        "{centred:?}"
    );
}

#[tokio::test]
async fn a_button_or_link_that_wraps_a_glyph_is_boxed_by_the_glyphs_ink_not_its_room() {
    // A glyph's svg is its ink, and its margins are the rest of its room.
    let root = fixture::tree(&[(
        "fixture.glyph-room",
        r##"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}
.demo-glyph{display:block}
.only{position:absolute;left:10px;top:10px;padding:0;border:0;display:block}
.only svg{width:10px;height:11px;margin:1px 2px 1.5px 1px}
.link{position:absolute;left:10px;top:60px;display:inline-flex;align-items:center;gap:4px;height:20px}
.link svg{width:6.208px;height:6.19px;margin:2.86px 2.905px 2.95px 2.888px}</style></helmet>
<button class="only" aria-label="Play"><svg class="demo-glyph" viewBox="0 0 10 11"><path d="M0 0h10v11z"/></svg></button>
<a class="link" href="#">Words<svg class="demo-glyph" viewBox="0 0 6 6"><path d="M0 0h6v6z"/></svg></a>
<div style="position:absolute;left:10px;top:100px">Words</div>
<button class="only" role="switch" aria-checked="true" aria-label="Quiet" style="top:130px"><svg class="demo-glyph" viewBox="0 0 10 11"><path d="M0 0h10v11z"/></svg></button>
</x-dc>"##,
    )]);
    let settings = fixture::marked();
    let glyph = settings.glyph.as_deref();
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.glyph-room");
        let rendered = render(&page, "fixture.glyph-room", &url, Frame { w: 300, h: 150 })
            .await
            .unwrap();
        elements(&page, rendered.frame, glyph, Platform::Mac)
            .await
            .unwrap()
    })
    .await;
    // The button's room is 13 by 13.5; its ink is the svg's 10 by 11.
    let play = find(&elements, Role::Button, "Play");
    assert_eq!(
        (play.bounds.width, play.bounds.height),
        (10.0, 11.0),
        "{:?}",
        play.bounds
    );
    // The link's words are as wide as the same words drawn alone below it,
    // then the 4 pt gap, the arrow's room to its left and its 6.208 pt of
    // ink: its room's 2.905 pt margin on the right is not the link's. The
    // margins are the design system's own, fractions that layout rounds to
    // 1/64 pt, which the room's edge may miss by. Its line's 20 pt height
    // stays, which the room does not reach.
    let words = find(&elements, Role::Text, "Words");
    let link = find(&elements, Role::Link, "Words");
    assert!(
        (link.bounds.width - (words.bounds.width + 4.0 + 2.888 + 6.208)).abs() < 0.03,
        "{:?} {:?}",
        link.bounds,
        words.bounds
    );
    assert_eq!(link.bounds.height, 20.0, "{:?}", link.bounds);
    // A button whose role Chrome computes as a switch is no button: it keeps
    // its room.
    let quiet = find(&elements, Role::Toggle, "Quiet");
    assert_eq!(
        (quiet.bounds.width, quiet.bounds.height),
        (13.0, 13.5),
        "{:?}",
        quiet.bounds
    );
}

#[tokio::test]
async fn a_mac_pop_up_is_boxed_by_its_frame_and_any_other_button_by_its_glyphs_ink() {
    // The same button with a glyph whose ink (10 by 11) is narrower than its
    // room (13 by 13.5), drawn as a button that opens a menu and as one that
    // does not.
    let root = fixture::tree(&[(
        "fixture.popup-box",
        r##"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}
.demo-glyph{display:block}
button{position:absolute;left:10px;padding:0;border:0;display:block}
button svg{width:10px;height:11px;margin:1px 2px 1.5px 1px}</style></helmet>
<button style="top:10px" aria-label="Plain"><svg class="demo-glyph" viewBox="0 0 10 11"><path d="M0 0h10v11z"/></svg></button>
<button style="top:50px" aria-haspopup="menu" aria-label="Menu"><svg class="demo-glyph" viewBox="0 0 10 11"><path d="M0 0h10v11z"/></svg></button>
</x-dc>"##,
    )]);
    let settings = fixture::marked();
    let glyph = settings.glyph.as_deref();
    let read = async |platform| {
        fixture::with_browser(root.path(), async |server, chrome| {
            let page = chrome.new_page().await.unwrap();
            let url = server.board_url("fixture.popup-box");
            let rendered = render(&page, "fixture.popup-box", &url, Frame { w: 300, h: 150 })
                .await
                .unwrap();
            elements(&page, rendered.frame, glyph, platform)
                .await
                .unwrap()
        })
        .await
    };
    let size = |e: &Element| (e.bounds.width, e.bounds.height);
    let mac = read(Platform::Mac).await;
    assert_eq!(size(find(&mac, Role::Button, "Plain")), (10.0, 11.0));
    // The Mac boxes a pop-up by its whole frame, the glyph's room.
    assert_eq!(size(find(&mac, Role::Popup, "Menu")), (13.0, 13.5));
    // An Android button that opens a menu is a button like the other.
    let android = read(Platform::Android).await;
    assert_eq!(size(find(&android, Role::Button, "Plain")), (10.0, 11.0));
    assert_eq!(size(find(&android, Role::Button, "Menu")), (10.0, 11.0));
}

#[tokio::test]
async fn a_texts_box_is_its_words_not_its_container() {
    let elements = read_fixture().await;
    let short = find(&elements, Role::Text, "Short");
    assert!(short.bounds.width < 80.0, "{:?}", short.bounds);
    assert!(
        short.bounds.height > 10.0 && short.bounds.height < 30.0,
        "{:?}",
        short.bounds
    );
    let style = short.text.as_ref().unwrap();
    assert_eq!(style.size, Some(13.0));
    assert_eq!(style.weight, Some(600));
    assert_eq!(style.color.as_ref().map(String::len), Some(9));
}

#[tokio::test]
async fn each_board_element_names_the_nearest_component_that_draws_it() {
    let root = fixture::tree(&[(
        "fixture.components",
        "<x-dc><p>Loose words</p><x-import component-from-global-scope=\"Demo.Card\"></x-import></x-dc>",
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.components");
        let rendered = render(&page, "fixture.components", &url, Frame { w: 300, h: 200 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, Platform::Mac).await
    })
    .await
    .unwrap();
    let component = |label: &str| find(&elements, Role::Text, label).component.clone();
    assert_eq!(component("hello").as_deref(), Some("Box"));
    assert_eq!(component("Card title").as_deref(), Some("Card"));
    assert_eq!(component("Loose words"), None);
}

const THROWING_GLOBAL: &str = "<script>Object.defineProperty(window, 'Broken', \
    { get() { throw new Error('no reading this'); } });</script>";

#[tokio::test]
async fn a_page_global_that_throws_when_read_fails_the_read() {
    let root = fixture::tree(&[(
        "fixture.throws",
        &format!("{THROWING_GLOBAL}<x-dc><p>Words</p></x-dc>"),
    )]);
    let read = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.throws");
        let rendered = render(&page, "fixture.throws", &url, Frame { w: 300, h: 200 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, Platform::Mac).await
    })
    .await;
    let error = read.expect_err("the read fails").to_string();
    assert!(error.contains("no reading this"), "{error}");
}

#[tokio::test]
async fn the_reader_leaves_out_a_clipped_node_without_reading_its_component() {
    let root = fixture::tree(&[(
        "fixture.clipped",
        &format!(
            "{THROWING_GLOBAL}<x-dc><div style='height:0;overflow:hidden'><p>Words</p></div></x-dc>"
        ),
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.clipped");
        let rendered = render(&page, "fixture.clipped", &url, Frame { w: 300, h: 200 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, Platform::Mac)
            .await
            .unwrap()
    })
    .await;
    assert!(elements.is_empty());
}

#[test]
fn a_kept_node_with_no_box_fails_the_read_and_says_why() {
    let mut button = named(node("2", "button", &[]), "Add");
    button.geometry = None;
    button.no_box = Some("its DOM node has no box to measure");
    let mut hidden = node("3", "button", &[]);
    hidden.geometry = None;
    hidden.ignored = true;
    let root = node("1", "generic", &["3"]);
    assert!(build(&[root, hidden.clone()], Platform::Mac).is_ok());
    let root = node("1", "generic", &["2", "3"]);
    let error = build(&[root, button, hidden], Platform::Mac)
        .unwrap_err()
        .to_string();
    assert_eq!(
        error,
        "the board's button node \"Add\" has no box: its DOM node has no box to measure"
    );
}

#[tokio::test]
async fn a_list_items_marker_is_no_element_of_its_own() {
    let elements = read_fixture().await;
    find(&elements, Role::Text, "First address");
    assert!(
        !elements.iter().any(|e| e.native == "ListMarker"),
        "a marker has no element of its own"
    );
    let items: Vec<&Element> = elements.iter().filter(|e| e.native == "listitem").collect();
    assert_eq!(items.len(), 2);
}

#[test]
fn a_password_field_reads_masked_as_each_platform_masks_it() {
    let mut secret = named(node("2", "textbox", &[]), "Secret");
    secret.value = Some("abcd".to_string());
    secret.secret = true;
    let raw = [node("1", "RootWebArea", &["2"]), secret];
    let value = |platform| {
        build(&raw, platform)
            .unwrap()
            .into_iter()
            .find(|e| e.role == Role::Field)
            .unwrap()
            .value
    };
    assert_eq!(value(Platform::Mac).as_deref(), Some("\u{F79A}"));
    assert_eq!(
        value(Platform::Android).as_deref(),
        Some("\u{2022}\u{2022}\u{2022}\u{2022}")
    );
    assert_eq!(
        value(Platform::Web).as_deref(),
        Some("\u{2022}\u{2022}\u{2022}\u{2022}")
    );
}

#[test]
fn mac_masking_uses_empty_and_filled_states_only_for_passwords() {
    let mut empty = named(node("2", "textbox", &[]), "Empty password");
    empty.secret = true;
    empty.value = Some(String::new());
    let mut plain = named(node("3", "textbox", &[]), "Ordinary field");
    plain.value = Some("\u{F79A}\u{F79A}".to_string());
    let raw = [node("1", "RootWebArea", &["2", "3"]), empty, plain];
    let elements = build(&raw, Platform::Mac).unwrap();
    assert_eq!(
        find(&elements, Role::Field, "Empty password")
            .value
            .as_deref(),
        Some("")
    );
    assert_eq!(
        find(&elements, Role::Field, "Ordinary field")
            .value
            .as_deref(),
        Some("\u{F79A}\u{F79A}")
    );
}

#[tokio::test]
async fn chrome_says_whether_the_board_gave_a_name_or_computed_it_from_content() {
    let root = fixture::tree(&[(
        "fixture.names",
        r#"<x-dc><helmet><style>body{margin:0;font:13px sans-serif}</style></helmet>
<div role="menuitem" aria-label="5 of 5 stars" tabindex="0">x</div>
<h2>Shuffle</h2>
<div role="menuitem" tabindex="0">Play next</div>
<div role="group" aria-labelledby="t"><span id="t">Devices</span></div>
</x-dc>"#,
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.names");
        let rendered = render(&page, "fixture.names", &url, Frame { w: 300, h: 200 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, Platform::Android)
            .await
            .unwrap()
    })
    .await;
    let other = |native: &str, nth: usize| {
        elements
            .iter()
            .filter(|e| e.role == Role::Other && e.native == native)
            .nth(nth)
            .unwrap_or_else(|| panic!("no {native} {nth} in {elements:#?}"))
            .label
            .as_deref()
    };
    assert_eq!(other("menuitem", 0), Some("5 of 5 stars"));
    assert_eq!(other("heading", 0), None);
    assert_eq!(other("menuitem", 1), None);
    assert_eq!(other("group", 0), Some("Devices"));
}

#[tokio::test]
async fn the_reader_marks_what_a_scrim_covers_or_a_sheet_clips() {
    let root = fixture::tree(&[(
        "fixture.obscured",
        r#"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}</style></helmet>
<div style="position:absolute;left:0;top:0">Behind the scrim</div>
<button style="position:absolute;left:0;top:30px">Behind too</button>
<div style="position:absolute;left:0;top:200px">Beside the scrim</div>
<div style="position:absolute;left:0;top:0;width:200px;height:100px;background:#000;opacity:.5"></div>
<div style="position:absolute;left:210px;top:0;width:90px;height:110px;overflow:hidden">
  <div style="position:absolute;top:95px">Cut by the sheet</div>
  <div style="position:absolute;top:20px">Whole in the sheet</div>
</div>
</x-dc>"#,
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.obscured");
        let rendered = render(&page, "fixture.obscured", &url, Frame { w: 300, h: 300 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, Platform::Mac)
            .await
            .unwrap()
    })
    .await;
    let obscured = |role, label| find(&elements, role, label).cover == Cover::Covered;
    assert!(obscured(Role::Text, "Behind the scrim"));
    assert!(obscured(Role::Button, "Behind too"));
    assert!(obscured(Role::Text, "Cut by the sheet"));
    assert!(!obscured(Role::Text, "Beside the scrim"));
    assert!(!obscured(Role::Text, "Whole in the sheet"));
}

#[tokio::test]
async fn an_element_beyond_the_viewport_is_asked_after_scrolling_to_it() {
    let root = fixture::tree(&[(
        "fixture.beyond",
        r#"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}</style></helmet>
<div style="position:absolute;left:0;top:400px">Far below the scrim</div>
<div style="position:absolute;left:0;top:380px;width:200px;height:100px;background:#000"></div>
<div style="position:absolute;left:0;top:520px">Far below, uncovered</div>
<div style="position:absolute;left:0;top:700px;width:1px;height:1px"></div>
</x-dc>"#,
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.beyond");
        let rendered = render(&page, "fixture.beyond", &url, Frame { w: 300, h: 300 })
            .await
            .unwrap();
        // Read a frame taller than the viewport, as a preview's row is.
        let taller = Bounds {
            height: 800.0,
            ..rendered.frame
        };
        elements(&page, taller, None, Platform::Mac).await.unwrap()
    })
    .await;
    assert!(find(&elements, Role::Text, "Far below the scrim").cover == Cover::Covered);
    assert_eq!(
        find(&elements, Role::Text, "Far below, uncovered").cover,
        Cover::Clear
    );
}

const WINDOW_BOARD: &str = r##"<x-dc><helmet><style>body{margin:0}</style></helmet>
<div class="demo-window" style="position:absolute;left:10px;top:20px;width:200px;height:100px;border-radius:24px;corner-shape:superellipse(1.585)"></div>
</x-dc>"##;

#[tokio::test]
async fn a_boards_window_reads_as_its_frame_radius_and_curve() {
    let root = fixture::tree(&[
        ("fixture.window", WINDOW_BOARD),
        ("fixture.none", "<x-dc><div>no window</div></x-dc>"),
    ]);
    let settings = fixture::marked();
    let selector = settings.window[0].1.as_str();
    let (window, none) = fixture::with_browser(root.path(), async |server, chrome| {
        let mut read = Vec::new();
        for board in ["fixture.window", "fixture.none"] {
            let page = chrome.new_page().await.unwrap();
            let rendered = render(
                &page,
                board,
                &server.board_url(board),
                Frame { w: 300, h: 200 },
            )
            .await
            .unwrap();
            let read_window = window(&page, Some(selector), "document", rendered.frame);
            read.push(read_window.await.unwrap());
        }
        let none = read.pop().unwrap();
        (read.pop().unwrap(), none)
    })
    .await;
    assert_eq!(
        window.frame,
        Bounds {
            x: 10.0,
            y: 20.0,
            width: 200.0,
            height: 100.0
        }
    );
    assert_eq!(window.radius, 24.0);
    assert!((window.exponent - 3.0).abs() < 0.01, "{}", window.exponent);
    // A page with no window element draws its frame with square corners.
    assert_eq!(
        none,
        WindowShape {
            frame: Bounds {
                x: 0.0,
                y: 0.0,
                width: 300.0,
                height: 200.0
            },
            radius: 0.0,
            exponent: 2.0
        }
    );
}

/// A board with a slot, a window and a button that holds a glyph in more
/// room than its ink.
const MARKED_BOARD: &str = r##"<x-dc><helmet><style>body{margin:0}.demo-glyph{display:block}
button{position:absolute;left:10px;top:150px;padding:0;border:0;display:block}
button svg{width:10px;height:11px;margin:1px 2px 1.5px 1px}</style></helmet>
<div class="demo-sheet" style="position:absolute;left:10px;top:20px;width:200px;height:100px;border-radius:8px"></div>
<div class="demo-slot" style="position:absolute;left:30px;top:40px;width:50px;height:30px"></div>
<button aria-label="Play"><svg class="demo-glyph" viewBox="0 0 10 11"><path d="M0 0h10v11z"/></svg></button>
</x-dc>"##;

#[tokio::test]
async fn a_board_has_only_the_slots_glyph_boxes_and_window_that_the_apps_lines_mark() {
    let root = fixture::tree(&[("fixture.marked", MARKED_BOARD)]);
    let marked = fixture::marked();
    let unmarked = Settings::default();
    let app = |platform| App::named_for(platform);
    let read = fixture::with_browser(root.path(), async |server, chrome| {
        let mut read = Vec::new();
        for (settings, platform) in [
            (&marked, Platform::Mac),
            (&marked, Platform::Android),
            (&unmarked, Platform::Mac),
        ] {
            let page = chrome.new_page().await.unwrap();
            let url = server.board_url("fixture.marked");
            let rendered = render(&page, "fixture.marked", &url, Frame { w: 300, h: 200 })
                .await
                .unwrap();
            let markers = settings.markers(&app(platform));
            let page_read =
                crate::render::read_page(&page, markers, rendered.frame, platform).await;
            let page_read = page_read.unwrap();
            let play = find(&page_read.elements, Role::Button, "Play").bounds;
            read.push((
                page_read.slots.len(),
                (play.width, play.height),
                (page_read.window.frame.width, page_read.window.radius),
            ));
        }
        read
    })
    .await;
    assert_eq!(
        read,
        [
            (1, (10.0, 11.0), (200.0, 8.0)),
            // The window line names the Mac app only.
            (1, (10.0, 11.0), (300.0, 0.0)),
            (0, (13.0, 13.5), (300.0, 0.0)),
        ]
    );
}

#[test]
fn a_corner_shape_reads_as_the_exponent_of_its_curve() {
    assert_eq!(curve_exponent("round").unwrap(), 2.0);
    assert_eq!(curve_exponent("bevel").unwrap(), 1.0);
    assert_eq!(curve_exponent("superellipse(2)").unwrap(), 4.0);
    assert!(matches!(
        curve_exponent("scoop"),
        Err(ReadError::CornerShape(shape)) if shape == "scoop"
    ));
}

const LINES_BOARD: &str = r##"<x-dc><helmet><style>body{margin:0;font:13px sans-serif}p{margin:0;width:60px}</style></helmet>
<p style="line-height:21px;position:absolute;left:0;top:10px">One line</p>
<p style="line-height:21px;position:absolute;left:100px;top:10px">Two lines of words</p>
<p style="line-height:normal;position:absolute;left:200px;top:10px">Normal</p>
</x-dc>"##;

async fn read_lines(platform: Platform) -> Vec<Element> {
    let root = fixture::tree(&[("fixture.lines", LINES_BOARD)]);
    fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let rendered = render(
            &page,
            "fixture.lines",
            &server.board_url("fixture.lines"),
            Frame { w: 300, h: 100 },
        )
        .await
        .unwrap();
        elements(&page, rendered.frame, None, platform).await
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_mac_texts_box_is_its_lines_by_the_style_line_height() {
    let elements = read_lines(Platform::Mac).await;
    let one = find(&elements, Role::Text, "One line");
    assert_eq!((one.bounds.y, one.bounds.height), (10.0, 21.0));
    let two = find(&elements, Role::Text, "Two lines of words");
    assert_eq!((two.bounds.y, two.bounds.height), (10.0, 42.0));
    // A style that leaves the line height to the font boxes the glyphs' room.
    let normal = find(&elements, Role::Text, "Normal");
    assert!(normal.bounds.height < 21.0, "{}", normal.bounds.height);
}

#[tokio::test]
async fn an_android_texts_box_is_the_glyphs_room() {
    let elements = read_lines(Platform::Android).await;
    let one = find(&elements, Role::Text, "One line");
    assert!(one.bounds.height < 21.0, "{}", one.bounds.height);
}

fn at(mut node: Raw, x: f64, width: f64) -> Raw {
    let geometry = node.geometry.as_mut().unwrap();
    geometry.bounds = Bounds {
        x,
        y: 0.0,
        width,
        height: 10.0,
    };
    node
}

#[test]
fn a_run_of_text_with_links_reads_as_one_text_then_a_link_for_each() {
    let raw = vec![
        node("1", "RootWebArea", &["2"]),
        node("2", "generic", &["3", "4", "5", "6"]),
        at(named(node("3", "StaticText", &[]), "by "), 0.0, 10.0),
        at(node("4", "link", &["7"]), 10.0, 10.0),
        at(named(node("5", "StaticText", &[]), " and "), 20.0, 20.0),
        at(node("6", "link", &["8"]), 40.0, 10.0),
        at(named(node("7", "StaticText", &[]), "A"), 10.0, 10.0),
        at(named(node("8", "StaticText", &[]), "B"), 40.0, 10.0),
    ];
    let raw: Vec<Raw> = raw
        .into_iter()
        .map(|n| match n.id.as_str() {
            "4" => named(n, "A"),
            "6" => named(n, "B"),
            _ => n,
        })
        .collect();
    let elements = build(&raw, Platform::Android).unwrap();
    let read: Vec<(Role, Option<&str>)> = elements
        .iter()
        .map(|e| (e.role, e.label.as_deref()))
        .collect();
    assert_eq!(
        read,
        [
            (Role::Text, Some("by A and B")),
            (Role::Link, Some("A")),
            (Role::Link, Some("B")),
        ]
    );
    assert_eq!(elements[0].bounds.width, 50.0);
    assert_eq!(elements[1].bounds.x, 10.0);
    assert_eq!(elements[1].parent, elements[0].parent);
    assert_eq!(elements[2].parent, elements[0].parent);
}

#[test]
fn a_link_with_no_words_beside_it_reads_alone() {
    let raw = vec![
        node("1", "RootWebArea", &["2"]),
        node("2", "generic", &["3"]),
        named(node("3", "link", &["4"]), "A"),
        named(node("4", "StaticText", &[]), "A"),
    ];
    let elements = build(&raw, Platform::Android).unwrap();
    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].role, Role::Link);
}

#[tokio::test]
async fn chromes_inline_links_read_as_one_text_and_a_link_each() {
    let root = fixture::tree(&[(
        "fixture.credit-line",
        r##"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}</style></helmet>
<div style="position:absolute;left:10px;top:10px"><span>by <a href="#">A</a> and <a href="#">B</a></span></div>
</x-dc>"##,
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.credit-line");
        let rendered = render(&page, "fixture.credit-line", &url, Frame { w: 300, h: 60 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, Platform::Android)
            .await
            .unwrap()
    })
    .await;
    let read: Vec<(Role, Option<&str>)> = elements
        .iter()
        .map(|e| (e.role, e.label.as_deref()))
        .collect();
    assert_eq!(
        read,
        [
            (Role::Text, Some("by A and B")),
            (Role::Link, Some("A")),
            (Role::Link, Some("B")),
        ],
        "{elements:?}"
    );
    assert!(elements[0].bounds.width > elements[1].bounds.width + elements[2].bounds.width);
}

#[tokio::test]
async fn a_text_reads_as_the_aria_label_of_the_element_that_draws_it() {
    let root = fixture::tree(&[(
        "fixture.spoken",
        r#"<x-dc><helmet><style>body{margin:0;font:16px/20px sans-serif}</style></helmet>
<div><span aria-label="16-bit / 44.1 kHz">16&#8209;bit&nbsp;/&nbsp;44.1&nbsp;kHz</span></div>
<div aria-label="Spoken whole">Drawn <b>mixed</b></div>
<div>Plain words</div>
</x-dc>"#,
    )]);
    let elements = fixture::with_browser(root.path(), async |server, chrome| {
        let page = chrome.new_page().await.unwrap();
        let url = server.board_url("fixture.spoken");
        let rendered = render(&page, "fixture.spoken", &url, Frame { w: 400, h: 200 })
            .await
            .unwrap();
        elements(&page, rendered.frame, None, Platform::Mac)
            .await
            .unwrap()
    })
    .await;
    let texts: Vec<_> = elements
        .iter()
        .filter(|e| e.role == Role::Text)
        .map(|e| e.label.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(texts[0], "16-bit / 44.1 kHz", "{elements:#?}");
    assert!(!texts.iter().any(|t| t.contains('\u{2011}')), "{texts:?}");
    assert!(texts.contains(&"Plain words"), "{texts:?}");
}
