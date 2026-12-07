import XCTest

/// Every key of an element but `placeholder` is written, null when the tree
/// has no answer.
private enum ElementKey: String, CodingKey {
    case role, native, label, value, placeholder, bounds, enabled, selected,
        focused
    case parent
}

/// What a shot holds, as VoiceOver reaches it in the app's accessibility
/// tree that XCUITest reads: each element's role, words, value and box,
/// written beside the shot's PNG as `<board>@ios.json` for the shot check to
/// compare with the board, in the shape the checker reads on every platform:
/// points from the shot's top-left, `scale` PNG pixels per point, elements
/// in the tree's order, no guesses for what the tree lacks. XCUITest gives
/// no text style.
///
/// The list holds the window that shows the scene (`ShotLaunch.screen`),
/// never the system's windows, such as the keyboard's. XCUITest lists every
/// view the app draws, those the app hides from VoiceOver among them, with
/// nothing to tell them apart, so the list holds a node only when the host
/// app says VoiceOver reaches its frame (`ShotLaunch.ready(_:)`), or when it
/// holds such a node, as a group or a scroll view does. An element that
/// VoiceOver reaches as one, such as a button or a text, ends its branch:
/// XCUITest lists the glyphs and texts a control draws inside it, which
/// VoiceOver never reaches. An alert, a sheet or a menu the scene shows
/// hides the screen under it from the tree, as it does from VoiceOver, so
/// the list then holds what the alert, sheet or menu shows and nothing of
/// the screen.
struct ShotElementList: Encodable {
    let board: String
    let platform = "ios"
    let size: Size
    let scale: Int
    let elements: [Element]
    /// The boxes the system fills with a translucent material, which the
    /// host app names (`ShotMaterial`).
    let materials: [Bounds]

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

    /// The list of the elements of the app's tree `host`, the snapshot of
    /// the shots host app, inside `frame` (`elements`).
    static func read(
        board: String,
        host: XCUIElementSnapshot,
        frame: CGRect,
        marked: ShotLaunch.Frames,
        scale: Int
    ) throws -> Self {
        Self(
            board: board,
            size: Size(width: frame.width, height: frame.height),
            scale: scale,
            elements: try elements(
                board: board,
                host: host,
                frame: frame,
                reached: marked.reached
            ),
            materials: marked.materials.map {
                Bounds(
                    x: $0.minX - frame.minX,
                    y: $0.minY - frame.minY,
                    width: $0.width,
                    height: $0.height
                )
            }
        )
    }

    /// The elements of the app's tree `host`, the snapshot of the shots
    /// host app, that the scene's window shows inside `frame`, the scene's
    /// frame on the screen, boxed in points from its top-left, which is the
    /// shot's top-left, of those VoiceOver reaches, whose frames on the
    /// screen are `reached`. A tree with no window of the scene fails.
    static func elements(
        board: String,
        host: XCUIElementSnapshot,
        frame: CGRect,
        reached: [CGRect]
    ) throws -> [Element] {
        guard
            let window = host.children.first(where: {
                $0.identifier == ShotLaunch.screen
            })
        else {
            throw ShotError.noScreenWindow(board)
        }
        var elements: [Element] = []
        try add(
            window,
            holder: nil,
            in: frame,
            origin: frame.origin,
            reached: reached,
            to: &elements
        )
        return elements
    }

    /// The element that holds a node: its index in the list and the
    /// platform's own type of its node.
    struct Holder {
        let index: Int
        let type: XCUIElement.ElementType
    }

    /// Adds `node` and the nodes it holds to `elements`, as children of
    /// `holder`, which is nil for the window. A node whose box lies wholly
    /// outside `area`, the shot's frame cut down by the scroll area that
    /// holds the node and cut by the bars over it (`uncovered`), is a row
    /// scrolled out of view, clipped or under a bar, and goes
    /// with what it holds. A node that VoiceOver reaches as one element is
    /// added without what it holds. A node but the window whose frame is
    /// none of `reached`, the frames of what VoiceOver reaches, and that
    /// holds no node the list keeps, is left out: VoiceOver skips it.
    private static func add(
        _ node: XCUIElementSnapshot,
        holder: Holder?,
        in area: CGRect,
        origin: CGPoint,
        reached: [CGRect],
        to elements: inout [Element]
    ) throws {
        let box = node.frame
        let overlaps =
            box.maxX > area.minX && box.minX < area.maxX
            && box.maxY > area.minY && box.minY < area.maxY
        guard overlaps, !isScrollIndicator(node) else { return }
        // An element a person sees as one piece, one that VoiceOver reaches
        // or that holds no node, and that fits in `area` is shown only when
        // at least half of its height is, as the boards count it, so a
        // sliver of a row at a bar's edge is no row on either side. A
        // taller element can never show whole, so any part of it shows. A
        // text's lines clip one by one, so any part of a text shows. A
        // container VoiceOver does not reach is no such piece: its box may
        // span the screen though what it holds is small, as a menu's
        // collection view does, so it goes on to its children, and each
        // child takes this rule on its own.
        let isReached = reached.contains { same($0, box) }
        if node.elementType != .staticText, box.height <= area.height,
            isReached || node.children.isEmpty,
            area.intersection(box).height < box.height / 2
        {
            return
        }
        let passed =
            scrollAreas.contains(node.elementType)
            ? area.intersection(box) : area
        let element = try Element(node: node, holder: holder, origin: origin)
        let held = Holder(index: elements.count, type: node.elementType)
        elements.append(element)
        if element.role == "other" {
            for child in node.children {
                try add(
                    child,
                    holder: held,
                    in: scrollAreas.contains(child.elementType)
                        ? uncovered(passed, of: child, among: node.children)
                        : passed,
                    origin: origin,
                    reached: reached,
                    to: &elements
                )
            }
        }
        let holdsKept = elements.count > held.index + 1
        if holder != nil, !isReached, !holdsKept { elements.removeLast() }
    }

    /// The part of `area` that the scroll view `scroll` shows to a person.
    /// A sibling of the scroll view that lies over its lower half, is at
    /// least three quarters as wide and is no scroll indicator is a bar
    /// that hides the box behind it, as a mini player hides the rows
    /// scrolled under it. The bottom edge moves up to the bar's top edge,
    /// which is where the boards clip the rows: a board's tree leaves out
    /// the rows behind the bar, so the list does. The scroll view's box
    /// already starts below a bar at the top of the screen, so no bar moves
    /// the top edge.
    private static func uncovered(
        _ area: CGRect,
        of scroll: XCUIElementSnapshot,
        among siblings: [XCUIElementSnapshot]
    ) -> CGRect {
        let box = scroll.frame
        var bottom = area.maxY
        for sibling in siblings
        where !scrollAreas.contains(sibling.elementType)
            && !isScrollIndicator(sibling)
            && sibling.frame.width >= box.width * 0.75
            && sibling.frame.minY >= box.midY && sibling.frame.minY < bottom
            && sibling.frame.height < box.height
        {
            bottom = sibling.frame.minY
        }
        return CGRect(
            x: area.minX,
            y: area.minY,
            width: area.width,
            height: max(0, bottom - area.minY)
        )
    }

    /// Whether `a` and `b` are one frame: each edge within half a point,
    /// as the host app's accessibility frame and XCUITest's round it.
    private static func same(_ a: CGRect, _ b: CGRect) -> Bool {
        abs(a.minX - b.minX) <= 0.5 && abs(a.minY - b.minY) <= 0.5
            && abs(a.maxX - b.maxX) <= 0.5 && abs(a.maxY - b.maxY) <= 0.5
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
    /// platform's own type and that of its `holder`, its words and value as
    /// the tree gives them.
    init(
        node: XCUIElementSnapshot,
        holder: ShotElementList.Holder?,
        origin: CGPoint
    ) throws {
        let role = Self.role(of: node.elementType, in: holder?.type)
        try self.init(
            role: role,
            native: node.elementType.name,
            label: node.label.isEmpty ? nil : node.label,
            value: role == "text" || role == "radio" || role == "stepper"
                ? nil
                : try Self.valueText(
                    node.value,
                    of: node.elementType,
                    role: role
                ),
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
            parent: holder?.index
        )
    }

    /// The value of an element of `role` whose node is of the platform's
    /// type `type`. A toggle's value 1 or 0 is written `"on"` or `"off"`,
    /// and any other toggle value fails. A progress bar's value, which
    /// XCUITest gives as a percent such as `"45%"`, is written as the
    /// boards give it, a whole percent with no sign, and any other bar
    /// value fails. A spinner has no value: XCUITest gives it 1 while it
    /// spins, which VoiceOver reads as no amount and the boards never
    /// state. Any other role's value is written as the tree gives it, a
    /// secure field's bullets among them.
    private static func valueText(
        _ value: Any?,
        of type: XCUIElement.ElementType,
        role: String
    ) throws -> String? {
        guard let value else { return nil }
        let text = "\(value)"
        switch (role, text) {
        case ("toggle", "1"): return "on"
        case ("toggle", "0"): return "off"
        case ("toggle", _): throw ShotError.toggleValue(text)
        case ("progress", _) where type == .progressIndicator:
            return try percent(text)
        case ("progress", _) where type == .activityIndicator: return nil
        default: return text.isEmpty ? nil : text
        }
    }

    /// A progress bar's value `text`, such as `"45%"`, as a whole percent
    /// with no sign; a value of another form fails.
    private static func percent(_ text: String) throws -> String {
        guard text.hasSuffix("%"), let amount = Double(text.dropLast())
        else { throw ShotError.progressValue(text) }
        return "\(Int(amount.rounded()))"
    }

    /// The element role of the platform's element type `type` inside an
    /// element of type `holder`. iOS has no radio role: XCUITest lists each
    /// choice of a segmented control as a button, selected while chosen,
    /// which is the radio of a group that Mac and Android list.
    private static func role(
        of type: XCUIElement.ElementType,
        in holder: XCUIElement.ElementType?
    ) -> String {
        if type == .button && holder == .segmentedControl { return "radio" }
        return roles[type] ?? "other"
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
