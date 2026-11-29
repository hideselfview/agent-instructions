import XCTest

/// Every key of an element but `placeholder` is written, null when the tree
/// has no answer.
private enum ElementKey: String, CodingKey {
    case role, native, label, value, placeholder, bounds, enabled, selected,
        focused
    case parent
}

/// What a shot holds, as the app's accessibility tree lists it to XCUITest:
/// each element's role, words, value and box, written beside the shot's PNG
/// as `<board>@ios.json` for the shot check to compare with the board, in
/// the shape the checker reads on every platform: points from the shot's
/// top-left, `scale` PNG pixels per point, elements in the tree's order, no
/// guesses for what the tree lacks. XCUITest gives no text style.
///
/// An alert, a sheet or a menu the scene shows hides the screen under it
/// from the tree, as it does from VoiceOver, so the list then holds what
/// the alert, sheet or menu shows and nothing of the screen.
struct ShotElementList: Encodable {
    let board: String
    let platform = "ios"
    let size: Size
    let scale: Int
    let elements: [Element]

    struct Size: Encodable, Equatable {
        let width: Double
        let height: Double
    }

    struct Bounds: Encodable, Equatable {
        let x: Double
        let y: Double
        let width: Double
        let height: Double
    }

    struct Element: Encodable {
        let role: String
        /// The name of the platform's own element type.
        let native: String
        let label: String?
        let value: String?
        /// The words a field shows while it is empty; absent when the tree
        /// gives none.
        let placeholder: String?
        let bounds: Bounds
        let enabled: Bool
        let selected: Bool?
        let focused: Bool?
        /// The index in the list of the element that holds this one.
        let parent: Int?

        func encode(to encoder: Encoder) throws {
            var container = encoder.container(keyedBy: ElementKey.self)
            try container.encode(role, forKey: .role)
            try container.encode(native, forKey: .native)
            try container.encode(label, forKey: .label)
            try container.encode(value, forKey: .value)
            try container.encodeIfPresent(placeholder, forKey: .placeholder)
            try container.encode(bounds, forKey: .bounds)
            try container.encode(enabled, forKey: .enabled)
            try container.encode(selected, forKey: .selected)
            try container.encode(focused, forKey: .focused)
            try container.encode(parent, forKey: .parent)
        }
    }

    /// The elements of the app's tree `host`, the snapshot of the shots
    /// host app, that show inside `frame`, the scene's frame on the screen,
    /// boxed in points from its top-left, which is the shot's top-left. The
    /// mark's window is the harness's, never the scene's, and is left out.
    static func read(
        board: String,
        host: XCUIElementSnapshot,
        frame: CGRect,
        scale: Int
    ) throws -> Self {
        var elements: [Element] = []
        for window in host.children where !holdsMark(window) {
            try add(
                window,
                parent: nil,
                in: frame,
                origin: frame.origin,
                to: &elements
            )
        }
        return Self(
            board: board,
            size: Size(width: frame.width, height: frame.height),
            scale: scale,
            elements: elements
        )
    }

    /// Adds `node` and the nodes it holds to `elements`, as children of the
    /// element at `parent`. A node whose box lies wholly outside `area`, the
    /// shot's frame cut down by the scroll area that holds the node, is a
    /// row scrolled out of view or clipped, and goes with what it holds.
    private static func add(
        _ node: XCUIElementSnapshot,
        parent: Int?,
        in area: CGRect,
        origin: CGPoint,
        to elements: inout [Element]
    ) throws {
        let box = node.frame
        let overlaps =
            box.maxX > area.minX && box.minX < area.maxX
            && box.maxY > area.minY && box.minY < area.maxY
        guard overlaps, !isScrollIndicator(node) else { return }
        let passed =
            scrollAreas.contains(node.elementType)
            ? area.intersection(box) : area
        var holder = parent
        if !isPartOfHolder(node, parent.map { elements[$0] }) {
            elements.append(
                try Element(node: node, origin: origin, parent: parent)
            )
            holder = elements.count - 1
        }
        for child in node.children {
            try add(
                child,
                parent: holder,
                in: passed,
                origin: origin,
                to: &elements
            )
        }
    }

    /// Whether `node` is the harness's mark or holds it.
    private static func holdsMark(_ node: XCUIElementSnapshot) -> Bool {
        node.identifier == ShotLaunch.ready
            || node.children.contains(where: holdsMark)
    }

    /// Whether `node` is a scroll view's indicator, which UIKit lists as an
    /// element labelled "Vertical scroll bar, 1 page" in the simulator's
    /// English. The indicator is the platform's: it shows on the screen only
    /// while the person scrolls, and a board draws none.
    private static func isScrollIndicator(_ node: XCUIElementSnapshot) -> Bool {
        node.elementType == .scrollBar
            || (node.elementType == .other
                && (node.label.hasPrefix("Vertical scroll bar, ")
                    || node.label.hasPrefix("Horizontal scroll bar, ")))
    }

    /// Whether `node` is a part of the control `holder` that the tree lists
    /// apart: a nameless element of the holder's own type, such as the
    /// switch a SwiftUI toggle holds or the button inside a menu's button.
    /// The holder is the one element.
    private static func isPartOfHolder(
        _ node: XCUIElementSnapshot,
        _ holder: Element?
    ) -> Bool {
        guard let holder, node.label.isEmpty else { return false }
        let role = Element.role(of: node.elementType)
        return role != "other" && role != "text"
            && holder.native == node.elementType.name
    }

    /// The element types whose box clips what they hold.
    private static let scrollAreas: Set<XCUIElement.ElementType> = [
        .scrollView, .table, .collectionView, .webView,
    ]

    /// The JSON the list is written as.
    func json() throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        return try encoder.encode(self)
    }
}

extension ShotElementList.Element {
    /// The element a tree node is, boxed from `origin`: its role from the
    /// platform's own type, its words and value as the tree gives them.
    init(node: XCUIElementSnapshot, origin: CGPoint, parent: Int?) throws {
        let role = Self.role(of: node.elementType)
        try self.init(
            role: role,
            native: node.elementType.name,
            label: node.label.isEmpty ? nil : node.label,
            value: role == "text" || role == "radio" || role == "stepper"
                ? nil : try Self.valueText(node.value, role: role),
            placeholder: node.placeholderValue.flatMap {
                $0.isEmpty ? nil : $0
            },
            bounds: ShotElementList.Bounds(
                x: node.frame.minX - origin.x,
                y: node.frame.minY - origin.y,
                width: node.frame.width,
                height: node.frame.height
            ),
            enabled: node.isEnabled,
            selected: node.isSelected,
            focused: node.hasFocus,
            parent: parent
        )
    }

    /// A toggle's value 1 or 0 is written `"on"` or `"off"`, and any other
    /// toggle value fails; any other role's value is written as the tree
    /// gives it, a secure field's bullets among them.
    private static func valueText(_ value: Any?, role: String) throws
        -> String?
    {
        guard let value else { return nil }
        let text = "\(value)"
        switch (role, text) {
        case ("toggle", "1"): return "on"
        case ("toggle", "0"): return "off"
        case ("toggle", _): throw ShotError.toggleValue(text)
        default: return text.isEmpty ? nil : text
        }
    }

    /// The element role of the platform's element type.
    static func role(of type: XCUIElement.ElementType) -> String {
        roles[type] ?? "other"
    }

    /// The element roles by the platform's own element type.
    private static let roles: [XCUIElement.ElementType: String] = [
        .staticText: "text",
        .button: "button",
        .toolbarButton: "button",
        .switch: "toggle",
        .toggle: "toggle",
        .checkBox: "toggle",
        .radioButton: "radio",
        .textField: "field",
        .secureTextField: "field",
        .textView: "field",
        .searchField: "field",
        .comboBox: "field",
        .popUpButton: "popup",
        .menuButton: "popup",
        .tab: "tab",
        .link: "link",
        .image: "image",
        .icon: "image",
        .slider: "slider",
        .stepper: "stepper",
        .progressIndicator: "progress",
        .activityIndicator: "progress",
    ]
}

extension XCUIElement.ElementType {
    /// The type's name, as XCUITest's headers spell it after
    /// `XCUIElementType`.
    var name: String {
        switch self {
        case .any: "Any"
        case .other: "Other"
        case .application: "Application"
        case .group: "Group"
        case .window: "Window"
        case .sheet: "Sheet"
        case .drawer: "Drawer"
        case .alert: "Alert"
        case .dialog: "Dialog"
        case .button: "Button"
        case .radioButton: "RadioButton"
        case .radioGroup: "RadioGroup"
        case .checkBox: "CheckBox"
        case .disclosureTriangle: "DisclosureTriangle"
        case .popUpButton: "PopUpButton"
        case .comboBox: "ComboBox"
        case .menuButton: "MenuButton"
        case .toolbarButton: "ToolbarButton"
        case .popover: "Popover"
        case .keyboard: "Keyboard"
        case .key: "Key"
        case .navigationBar: "NavigationBar"
        case .tabBar: "TabBar"
        case .tabGroup: "TabGroup"
        case .toolbar: "Toolbar"
        case .statusBar: "StatusBar"
        case .table: "Table"
        case .tableRow: "TableRow"
        case .tableColumn: "TableColumn"
        case .outline: "Outline"
        case .outlineRow: "OutlineRow"
        case .browser: "Browser"
        case .collectionView: "CollectionView"
        case .slider: "Slider"
        case .pageIndicator: "PageIndicator"
        case .progressIndicator: "ProgressIndicator"
        case .activityIndicator: "ActivityIndicator"
        case .segmentedControl: "SegmentedControl"
        case .picker: "Picker"
        case .pickerWheel: "PickerWheel"
        case .switch: "Switch"
        case .toggle: "Toggle"
        case .link: "Link"
        case .image: "Image"
        case .icon: "Icon"
        case .searchField: "SearchField"
        case .scrollView: "ScrollView"
        case .scrollBar: "ScrollBar"
        case .staticText: "StaticText"
        case .textField: "TextField"
        case .secureTextField: "SecureTextField"
        case .datePicker: "DatePicker"
        case .textView: "TextView"
        case .menu: "Menu"
        case .menuItem: "MenuItem"
        case .menuBar: "MenuBar"
        case .menuBarItem: "MenuBarItem"
        case .map: "Map"
        case .webView: "WebView"
        case .incrementArrow: "IncrementArrow"
        case .decrementArrow: "DecrementArrow"
        case .timeline: "Timeline"
        case .ratingIndicator: "RatingIndicator"
        case .valueIndicator: "ValueIndicator"
        case .splitGroup: "SplitGroup"
        case .splitter: "Splitter"
        case .relevanceIndicator: "RelevanceIndicator"
        case .colorWell: "ColorWell"
        case .helpTag: "HelpTag"
        case .matte: "Matte"
        case .dockItem: "DockItem"
        case .ruler: "Ruler"
        case .rulerMarker: "RulerMarker"
        case .grid: "Grid"
        case .levelIndicator: "LevelIndicator"
        case .cell: "Cell"
        case .layoutArea: "LayoutArea"
        case .layoutItem: "LayoutItem"
        case .handle: "Handle"
        case .stepper: "Stepper"
        case .tab: "Tab"
        case .touchBar: "TouchBar"
        case .statusItem: "StatusItem"
        @unknown default: "\(rawValue)"
        }
    }
}
