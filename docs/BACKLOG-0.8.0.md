# Backlog for 0.8.0

Work that was left out of 0.7.0, with the reason for each item. The list does
not set an order or a release.

- **More formats:** ISO, CAB, LZMA, `.Z`, CPIO, JAR and WIM, plus a `.001`
  file association. Users ask for them, and each format needs entries in every
  list in `archive-formats.json` and new tests.
- **Translation table and one glossary:** the UI strings are spread across
  files. One table and one glossary make translation and term checks possible.
- **Folder navigation, locale dates and Extract selected in Basic Browse:** Basic
  Browse cannot move between folders of an archive, shows dates in one fixed
  format, and has no Extract selected action.
- **Compound TAR extraction without a temporary `.tar`:** extracting `.tar.gz`
  and similar names first unpacks a temporary `.tar`, which costs time and disk
  space.
- **Creating compound TAR archives:** `.tar.gz` and the similar names cannot be
  created today. Users must create a `.tar` first and compress that file.
- **One verification pass after rename:** publishing a large extraction reads the
  file identities several times. One pass after the rename would be enough and
  would be faster.
- **`tauri-plugin-updater` 2.14.x:** the vendored crate is a local patch of
  2.10.1. A newer base version needs the patch re-applied and tested.
- **Own Windows ProgIds with migration:** the Open verbs use bare extension
  classes that other apps share. Own ProgIds would avoid that, but existing
  installs need a migration.
- **Platform order of dialog buttons:** dialogs use one button order on every
  platform, while platform guidelines differ.
- **Report of skipped Finder metadata:** Finder metadata that Zinnia ignores is
  not reported, so a user cannot see what was left out.
- **Override for the ratio limit and a stall-based preflight timeout:** a valid
  large archive can hit the expansion ratio limit, and the preflight timeout is
  set by archive size, not by progress.
- **Drop listener earlier at start:** the drop listener is attached late during
  start. Attaching it earlier avoids drops that land during startup.
- **Replace hidden Basic markup:** some Basic elements are hidden markup. Visible
  controls, or removing the unused elements, would be cleaner.
- **Removal of DEB and RPM:** announced in v0.7.0-beta.1 for v0.8.0, so the
  packages leave the release matrix.
- **Hint in the UI for a wrong extension:** today the refusal appears only when a
  change is tried. A hint next to the file would say so before that.
- **NFC and NFD name collisions:** Replace already treats names that differ only
  in Unicode form as one file (macOS test). Keep both and Skip are not tested with
  such names, so their behavior is unverified.
- **Retry of kept old copies from Replace beyond two attempts:** a copy that
  cannot be deleted is retried on the next start or extraction, and then kept.
  More retries would leave fewer files behind.
- **Same-user rename race (SECURITY.md):** a same-user process can race the final
  rename after the check. Closing that gap needs no-follow directory handles on
  each platform.
