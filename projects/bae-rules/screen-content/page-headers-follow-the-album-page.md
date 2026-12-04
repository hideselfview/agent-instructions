---
paths:
  - design/**
  - bae-macos/**
  - BaeKit/**
  - bae-android/**
  - bae-bridge/loc/catalog.toml
blocking: true
design: true
---

## Page headers follow the album page

A page about one thing (an album, a playlist) lays out its header as the album
page does, as the person decided for the playlist page. On a phone (Android and
iOS) every such page's header stacks, as the person decided for the album page
and the playlist page:

- The picture is centred over the text, 240 points wide.
- Under it, centred, come the name, then the owner or artist on a line of their
  own (the album page puts the artist and the year on one line), then the facts
  (a track count and length, a year).
- The primary action (Play) spans the page under the text. Every other action
  (Shuffle, Edit, Delete, Rate) is in the options menu, the bar's More menu on
  iOS and the ⋮ in the top bar at the right on Android, where Android apps put a
  page's menu.

The Mac heads keep the picture beside the text:

- The picture sits beside a column of text, as tall as that column.
- The column holds the name, then the owner or artist on a line of their own,
  then the facts, then the actions.
- The primary action (Play) sits left-aligned under the text, with the options
  button (⋯) beside it. Every other action is in the options menu.

Every header:

- The header says nothing the person can tell already: a playlist someone else
  shared doesn't say who sees it, since the person sees it only because it is
  shared.
