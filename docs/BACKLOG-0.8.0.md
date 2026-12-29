# Backlog for 0.8.0

Work that was left out of 0.7.0, with the reason for each item. The list does
not set an order or a release.

- **More formats:** ISO, CAB, LZMA, `.Z`, CPIO, JAR and WIM, plus a `.001`
  file association. Users ask for them, and each format needs entries in every
  list in `archive-formats.json` and new tests.
- **Translation table and one glossary:** the UI strings are spread across
  files. One table and one glossary make translation and term checks possible.
- **Compound TAR extraction without a temporary `.tar`:** extracting `.tar.gz`
  and similar names first unpacks a temporary `.tar`, which costs time and disk
  space.
- **Creating compound TAR archives:** `.tar.gz` and the similar names cannot be
  created today. Users must create a `.tar` first and compress that file.
- **`tauri-plugin-updater` 2.14.x:** the vendored crate is a local patch of
  2.10.1. A newer base version needs the patch re-applied and tested.
- **Own Windows ProgIds with migration:** the Open verbs use bare extension
  classes that other apps share. Own ProgIds would avoid that, but existing
  installs need a migration.
- **Platform order of dialog buttons:** dialogs use one button order on every
  platform, while platform guidelines differ.
- **Override for the ratio limit and a stall-based preflight timeout:** a valid
  large archive can hit the expansion ratio limit, and the preflight timeout is
  set by archive size, not by progress.
- **Drop listener earlier at start:** the drop listener is attached late during
  start. Attaching it earlier avoids drops that land during startup.
- **Replace hidden Basic markup:** some Basic elements are hidden markup. Visible
  controls, or removing the unused elements, would be cleaner.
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
- **Browse for several archives opened at once (Windows):** selecting several
  archives in Explorer and choosing Browse shows only the first in the main
  window. A queue or tabs would keep each listing and let the user move between
  them.
- **Verification races after publish:** a same-user process or sync client can
  change a published target between the final identity read and backup or
  sidecar cleanup. Held handles or a post-cleanup verification would narrow the
  gap and report a changed target instead of assuming success.
- **10 MiB stderr cap:** a long 7-Zip failure can fill the 10 MiB stderr bound,
  and the truncation hides the line that explains it. Streaming a bounded tail,
  or raising the bound with a clear truncation notice, would keep the reason.
- **UI polish:** completion cards, banners and settings rows have accumulated
  one-off spacing and wording. A shared pass over spacing, focus rings and short
  labels would reduce the drift and the per-screen fixes.
- **The level leaves the dictionary large:** in Power, "1 - Fastest" still uses a
  dictionary of 256 MB and a word size of 64. For an app of 12 MB, that took 0.51 s
  instead of 0.04 s with 7-Zip's own values for this level, and saved 8 %. The
  window of 7-Zip sets both values with the level.
- **Updating an archive reads it about nine times:** each check before and after the
  job hashes the whole archive again. For an archive of 10 GB, that is about 90 GB
  of reading for one small added file. Some checks could compare the size and time
  of a file that is still open.
- **Link loops refuse the archive:** a symbolic link that points to itself makes
  the whole archive fail. It should be skipped with a notice, like a link that
  points outside the destination.
- **Error hints need English system texts:** the page finds the reason of a failure by
  English words such as "Access is denied". On a Windows in another language, some
  hints are missing. The number of the error is the same in every language.
- **Commands use Tauri's fallback channel:** the content policy allows no `ipc:`
  address, so Tauri sends every answer as a script that the page has to run. This
  works, but a list of many thousand files costs more time and memory than needed.
  Allowing the address changes how every command travels, so it needs its own
  measurement and a complete test run.
- **Tray icon in the Flatpak:** the package has no indicator library, so keeping
  quick extract ready does nothing there. Bundling the library would enable it.
