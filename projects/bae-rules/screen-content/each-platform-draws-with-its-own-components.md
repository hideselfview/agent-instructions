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

## Each platform draws with its own components

- Components come per platform: `Mac…` for macOS, `Android…` for Android, `Ios…`
  for iOS; `StatusChip` serves every platform. Windows and Linux follow macOS.
  Each component's README ends with its counterpart in the code; "none yet"
  means the code needs one.
- On macOS, settings are `MacSection` headings over `MacBox`es of `MacRow`s
  inside a `MacSettingsWindow`. A row that opens something ends in a chevron. A
  Mac list adds to itself with a button under its box (`MacSheetFooter`: "Add
  library…", "Invite…"), as System Settings puts "Add Account…", never with a
  row inside the box.
- On Android, a screen is an `AndroidScreen` of `AndroidSection` labels over
  `AndroidCard`s of `AndroidRow`s; changing a value opens an `AndroidDialog`.
- On iOS, a screen is an `IosScreen` of `IosSection`s over `IosList`s of
  `IosRow`s; a decision opens an `IosAlert`, and a task with fields an
  `IosSheet`.
- A wait with no length shows each platform's own spinner: macOS's spokes
  (`MacSpinner`), Material's ring (`AndroidSpinner`). A spinner is a signal
  people already read as busy and carries nothing of bae's, so it is not made
  the same across platforms.
- An empty list is one sentence in its box: "No shared folders yet".
