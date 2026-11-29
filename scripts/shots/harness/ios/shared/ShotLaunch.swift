/// What the UI test and the shots host app say to each other. The UI test
/// launches the host with the checker's `BUILDS_SHOTS_*` variables, and the
/// host answers each launch with a mark: an accessibility element of a
/// window of its own, which no alert or sheet of the scene hides, and which
/// the element list leaves out.
enum ShotLaunch {
    /// The variable that names the scene a launch shows. A launch without
    /// it lists the scenes the request selects instead.
    static let scene = "BUILDS_SHOTS_SCENE"

    /// The prefix of the variables the UI test passes on to the host.
    static let variablePrefix = "BUILDS_SHOTS_"

    /// The mark's identifier once the host shows the scene settled, or has
    /// listed the scenes. The mark's frame is the scene's frame on the
    /// screen, and a listing's mark gives the selected scenes' ids in its
    /// label, one a line. A scene's mark gives in its value the label of
    /// the element the UI test taps before it takes the shot
    /// (`ShotScene.taps`), and no value when the scene taps none.
    static let ready = "builds.shots.ready"

    /// The identifier of a second mark of a scene that taps, which the host
    /// shows at the scene's frame once the tap has changed the scene's
    /// window and the scene has settled again.
    static let opened = "builds.shots.opened"

    /// The mark's identifier when the host could not show the scene or list
    /// the scenes. Its label says why.
    static let failed = "builds.shots.failed"

    /// The identifier of the window that shows the scene, the one window of
    /// the host whose elements the element list holds. The system's windows,
    /// such as the keyboard's, and the mark's are left out.
    static let screen = "builds.shots.screen"
}
