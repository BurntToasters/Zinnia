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
- **Recovery after an external volume changes its device number:** recovery
  identifies a destination by device and inode on Unix, or volume serial and
  file index on Windows. A drive that returns with a different number is treated
  as a different object, so recovery needs a stable volume identity to resume
  instead of asking the user to accept.
- **Replace on Windows FAT and exFAT:** Replace has not been run on a real
  Windows FAT or exFAT volume. A packaged-volume test should cover backup
  creation, verified restore and cleanup there.
- **Verification races after publish:** a same-user process or sync client can
  change a published target between the final identity read and backup or
  sidecar cleanup. Held handles or a post-cleanup verification would narrow the
  gap and report a changed target instead of assuming success.
- **10 MiB stderr cap:** a long 7-Zip failure can fill the 10 MiB stderr bound,
  and the truncation hides the line that explains it. Streaming a bounded tail,
  or raising the bound with a clear truncation notice, would keep the reason.
- **Persistent I/O recovery:** a transient I/O error during recovery is a hard
  failure that blocks archive jobs until it clears. A bounded retry with a
  resumable recovery state would avoid a restart on a temporary disconnect.
- **UI polish:** completion cards, banners and settings rows have accumulated
  one-off spacing and wording. A shared pass over spacing, focus rings and short
  labels would reduce the drift and the per-screen fixes.
- **Link loops refuse the archive:** a symbolic link that points to itself makes
  the whole archive fail. It should be skipped with a notice, like a link that
  points outside the destination.
- **Tray icon in the Flatpak:** the package has no indicator library, so keeping
  quick extract ready does nothing there. Bundling the library would enable it.
- **Silent uninstall on Windows:** two messages in the installer script have no
  silent answer, so a silent uninstall can wait for a click.
- **Cancelled uninstall on Windows:** the Windows 11 menu is unregistered before
  the uninstall is certain. A cancelled uninstall leaves it off until the next
  install or repair.
- **Unregister errors on Windows:** a failed package query while the menu is
  removed counts as success, so a leftover package is not reported.
- **Old menu entry from 0.5.x on Windows:** the duplicate `ZinniaOpen` entry of
  those versions is no longer cleaned up.
- **Settings file that cannot be read:** Replace and save refuses when the
  settings file is a link, too large or not UTF-8. The user must delete the file
  by hand.
- **Start with a first job:** the main window can wait for the first job before
  start finishes.
- **Stale cancel message:** quick extract keeps "Could not cancel safely" on
  screen after the job ends.
- **Password after Test:** "Test, then extract" asks for the same password twice.
