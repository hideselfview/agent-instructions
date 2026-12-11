---
paths:
  - bae-*/src/**/*.rs
  - '**/*.sql'
blocking: false
---

## Interfaces compose domains

bae's crates are of five kinds: domain, interface, composition root, shared
crate and build tool (`projects/bae.md`, Crates and apps, which defines each,
and spec/bae.md §11.1, which names each crate's kind). This rule says what a
domain and an interface may use. What a domain is, and how its code is split, is
`rules/modules-and-calls/organize-code-by-domain.md`, and this rule adds nothing
to it.

### An interface

An interface serves one kind of caller: the apps through the generated bridge,
agents through MCP, Subsonic clients through Subsonic's REST API, or fetching
receivers through the cast session's server. Flag each change in an interface's
code that does one of these:

- It writes a table. An interface changes the library's data only through a
  domain's writes and operations.
- It reads through a fragment over a table, or a `read!` over a table. An
  interface's reads spread fragments of its own, and each of those fragments is
  written over domains' fragments and selects only the columns its callers use.
- It calls another interface's code, such as MCP's tools calling the apps'
  library service, or the cast session's server running Subsonic's router. Two
  interfaces that need the same work call the domain that does it, or a shared
  crate.
- It adds to a domain a read, fragment or method that only this interface calls.
  A read that only one interface calls is that interface's read, and goes in
  that interface's crate.

### A domain

A domain's fragment states every public fact of the thing it reads, derived
facts included (a release's shown year, its track count and length, its cover's
version), and its name says what the rows are. Flag each change that does one of
these:

- A domain's fragment names a caller, such as `ServedRelease`, or exists for one
  interface's need, whatever its name says. That fragment is the interface's
  fragment and goes in the interface's crate.
- A domain's fragment computes an aggregate (GROUP BY with an aggregate,
  DISTINCT or a window function) in its own SELECT. SQLite computes every column
  of such a fragment, even when a read selects fewer. The domain writes the
  aggregate as a per-row subquery, or as a fragment of its own that a read joins
  only when it needs the aggregate.
- A domain's code or fragment uses an interface: it calls an interface's code,
  spreads an interface's fragment, or depends on an interface's crate.

```rust
// Bad, in bae-records: the fragment exists for Subsonic, and counts with
// GROUP BY, so every read that spreads it computes the count.
coven::fragment!(
    ServedRelease { song_count: i64 },
    r#"
    SELECT release.id AS release_id, release.album_id, count(track.id) AS song_count
    FROM releases AS release
    JOIN tracks AS track ON track.release_id = release.id
    GROUP BY release.id
"#
);

// Good, in bae-records: the release's facts, with the count as a per-row
// subquery and a name that says what the rows are.
coven::fragment!(
    ReleaseFacts { track_count: i64 },
    r#"
    SELECT release.id AS release_id, release.album_id,
           (SELECT COUNT(*) FROM tracks AS counted
            WHERE counted.release_id = release.id) AS track_count
    FROM releases AS release
"#
);

// Good, in bae-subsonic: Subsonic's fragment over the domain's fragment,
// selecting the columns Subsonic's answer carries.
coven::fragment!(
    SubsonicAlbum { song_count: i64 },
    r#"
    SELECT facts.release_id, facts.track_count AS song_count
    FROM @bae_records::releases::ReleaseFacts AS facts
"#
);
```

### Starting an interface

Only the composition root starts an interface: bae-app-base, whose bootstrap
starts casting, and bae-app-desktop, which builds and runs the MCP and Subsonic
servers. bae-bridge, the apps' interface, opens and closes a library through one
of them. Flag a change outside the composition root that builds or starts an
interface's server or service.
