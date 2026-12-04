/// How long a wait goes on for something it knows is coming before it calls
/// the hang a failure: the one limit of every `Wait`.
///
/// Every wait it bounds ends on its own event, as soon as the event comes,
/// so it paces nothing and sits far above what any step takes on a loaded
/// machine.
enum HangGuard {
    static let duration: Duration = .seconds(45)

    /// How long one scene's settle may take in all, over its waits, each of
    /// which has `duration`: a settle that starts a wait again each time the
    /// scene's state flips ends here.
    static let sceneDuration: Duration = .seconds(90)

    /// When a wait that starts now ends: after `duration`, or at `deadline`
    /// when that comes first.
    static func end(by deadline: ContinuousClock.Instant?)
        -> ContinuousClock.Instant
    {
        let own = ContinuousClock.now.advanced(by: duration)
        guard let deadline else { return own }
        return min(own, deadline)
    }
}
