# Open archive action and extraction notification failure inventory

This inventory was written before any test or production code for the change.
Section B9 and the cold start items in G were revised before the cold start
change, which is the second pass. Its tests were written before the code.
Two settings are covered. `archiveOpenAction` (`extract` by default, or `browse`)
decides what a single archive opened without a command does: the quick extract
window, or the main window in Browse. `extractNotify` (off by default) sends one
system notification when a quick extraction succeeds.

Files: `src-tauri/src/settings_store.rs` (parser, pure read helper),
`src-tauri/src/launch/open_routing.rs` (`should_use_extract_window`,
`resolve_open_mode`, `route_open_request`, `emit_open_paths`,
`handle_second_start`, `emit_open_urls`), `src-tauri/src/launch/tests.rs`, `src/settings-model.ts`,
`src/settings.ts`, `src/index.html`, `src/notifications.ts` (new shared helper,
moved from `src/updater.ts`), `src/updater.ts` (import only),
`src/extract-window/run-core.ts`, `src-tauri/capabilities/extract.json`,
`src/incoming-paths.ts` (not changed), `e2e/specs/stable-open-action.spec.js`.

## A: reading the setting (backend)

1. `settings.json` is missing. The value is `extract`. Rust unit test (pure
   helper with `Ok(None)`).
2. The file cannot be read (permission, not UTF-8, over the 512 KiB bound). The
   read error gives `extract`. Rust unit test (`Err`).
3. The file is malformed JSON. `extract`. Rust unit test. The save path
   quarantines such a file, so the next read is also `extract`.
4. The top-level JSON value is not an object. `extract`. Rust unit test.
5. The value is not one of the two strings: `"Browse"`, `""`, `null`, a number,
   a list. `extract`. Rust unit test.
6. The settings lock is poisoned. `extract`. Code reading, same arm as
   `quick_extract_warm_prefs`.
7. A change in Settings must count for the next open without a restart. The
   value is read from disk on every open, with no cache. E2E: save, then hand
   off; Vitest checks the saved payload.
8. The key is not in `USER_SETTING_KEYS`, so it would be kept as an extra and
   not normalized. Vitest `splitSettingsPayload` test.

## B: the routing decision (`should_use_extract_window`)

1. One archive, empty mode, `browse`: not the extract window. Rust unit test.
2. One archive, empty mode, `extract` (default): the extract window, as before.
   Existing tests, kept with the new argument.
3. One archive, `extract-explicit` (context menu, Finder service, `--extract`),
   `browse`: still the extract window. Rust unit test.
4. Compress mode under `browse`: not the extract window. Rust unit test.
5. Two or more archives, empty mode, `browse`: not the extract window, and
   `resolve_open_mode` still returns `extract`, so the main window gets the
   same extract batch as before. Rust unit test.
6. One non-archive file, empty mode, `browse`: empty mode, same as before.
   Rust unit test.
7. One compound archive (`.tar.gz`) under `browse`: Browse. Rust unit test.
8. One split volume (`.001`) under `browse`: Browse. Uses the existing name
   rule, no disk probe in the unit test. Uncertain, not covered by a test.
9. Cold start with one archive and no flag (Windows and Linux double-click
   with Zinnia closed; macOS when argv carries the file): `setup()` reads the
   setting with `settings_store::open_archive_action(app.handle())` and passes it
   to `resolve_cli_context_with_handoffs`. Browse gives the empty mode, so no
   quick extract window is created, `EXTRACT_ONLY_LAUNCH` stays false, the main
   window is shown, and `get_initial_paths` / `get_initial_mode` hand the file
   to the frontend, which browses it as a queued open does. Rust unit tests in
   `launch/tests.rs` and `open_routing.rs` (cold start argument shapes).
   Setup branch order: code reading.
9a. `collect_cli_context()` runs in `main()` before the app exists and uses
   `extract` as a placeholder. Setup overwrites `InitialPaths` and
   `InitialMode` with its own resolution before any command or window reads
   them, so the placeholder decides nothing. Code reading.
9b. A cold start with no settings file, an unreadable file, or a Browse value
   that is not exactly `browse`: `extract`. Rust unit tests (section A).
9c. The settings file is read at setup, before any window exists. It is the
   same file the running app reads, because both go through `settings_path`.
   There is no portable or E2E override. Code reading.
10. macOS `RunEvent::Opened` (Finder double-click) goes through `emit_open_urls`
    and must read the setting too. Code reading; no macOS E2E.
11. Windows double-click arrives as argv through `handle_second_start` (running)
    or setup (cold). Running app: code reading. Cold start: see B9.

## C: running, warm and hidden states (queue to the main window)

1. Running app, main window hidden: the browse open is queued with empty mode
   and `show_main_window` shows main. Code reading (`route_open_request`
   queue arm). Uncertain, not reachable in E2E.
2. Quick extract keep-warm state (no windows, `EXTRACT_ONLY_LAUNCH` set): the
   browse open clears the warm state, queues the file, and `show_main_window`
   creates main. Code reading. Uncertain.
3. A quick extract window is open and a browse open arrives: the extract window
   stays, main is shown with the queued file. Code reading.
4. An operation is running: the frontend waits and shows the toast "Files will
   be added when the current operation finishes." Existing incoming-path tests;
   no new code path.
5. The pending queue is full (100 entries or 4096 paths): `open-paths-dropped`
   toast, as before. Existing test.
6. The macOS cold-start fallback main window (`MAC_FALLBACK_MAIN_PENDING`) is
   set when a browse open is queued. Before this change only the extract arm
   cleared it, so a later quick-extract open could treat the real workspace as
   a disposable fallback and destroy it. The queue arm now clears the flag,
   because the main window now holds the user's queued file. Code reading.
7. Queue dedup: the same path sent twice is queued once. Existing test.
8. An empty-mode queue entry is not merged with an `extract` entry. A browse
   file and an extract batch stay separate. Existing behavior, code reading.

## D: settings window

1. No key stored: the select shows `Extract it`. Vitest.
2. Stored `browse`: the select shows `Show its contents`. Vitest and E2E.
3. Saved value survives save, reload and reopen. E2E
   `stable-open-action.spec.js`.
4. Reset to defaults deletes the file and relaunches. The value comes back as
   `extract` (Rust reset test covers the file; Vitest covers the defaults).
5. Closing with unsaved edits and choosing Discard keeps the saved value.
   Existing dirty-snapshot logic (reads the modal through `readSettingsModal`);
   no new test.
6. Notification checkbox on, permission not yet granted: the permission is
   requested once. Vitest `notifications.test.ts`.
7. Notification checkbox on, permission granted: no request. Vitest.
8. Notification checkbox on, the user refuses: the checkbox goes back to off,
   and the text "Notifications are blocked in the system settings" is shown.
   Vitest.
9. The permission request throws (plugin missing or failed): handled as a
   refusal (checkbox off, same text). Vitest.
10. Notification checkbox off: never asks. Vitest.
11. Permission refused: the box is unchecked, so `readSettingsModal` reports
    `extractNotify: false`. Vitest refusal test.
12. The notification text is shown only after a refusal. It is hidden when
    Settings opens again and when a grant comes back. Vitest refusal and grant
    tests.

## E: extract window notification

1. `extractNotify` is false: no permission check, no send. Vitest.
2. Enabled and permission granted, success: one notification, title
   "Extraction complete", body "Extracted to FOLDER" with the folder name only.
   Vitest.
3. Enabled, success with warnings (`warning_code`): body "Finished with
   warnings. Check the extracted files." Vitest.
4. Enabled, success with skipped items (`describeRunNotices` lines): same
   warnings body. Vitest.
5. Failure (non-zero exit, password failure, backend error): no notification.
   Vitest.
6. Cancel (button, close, password prompt cancelled): no notification. Vitest.
7. The permission is not granted: no send, and `requestPermission` is never
   called from the extract window. Vitest.
8. The permission check rejects: the extraction result is unchanged, debug log
   only. Vitest.
9. `sendNotification` throws or rejects: the result is unchanged and the window
   closes as before. Vitest.
10. The permission check never settles: the auto-close waits at most one second
    for the notification. Vitest with fake timers.
11. Auto-close "Immediately": the notification is handed off before the close,
    and a rejected send still closes the window. Vitest.
12. The destination is a drive or filesystem root with no folder name: body
    uses "the selected folder" rather than an empty name. Code reading only, no
    test.
13. A retried extraction after a failure: only the successful attempt reaches
    a success branch, so one notification. Code reading only, no test.
14. Notification server missing on Linux: the plugin rejects, same as E9. No
    platform test; covered by E9.

## F: capabilities and scope

1. `extract.json` grants `notification:allow-is-permission-granted` and
   `notification:allow-notify` only. Vitest `tauri-capabilities.test.ts`.
2. `extract.json` does not grant `notification:allow-request-permission`. Vitest.
3. `default.json` keeps its notification grants. Existing Vitest.
4. The extract window never imports `requestPermission`. Vitest.
5. The Rust open-routing change adds no new command, so the generated command
   list and handler stay aligned. Existing Vitest test.

## G: not covered

1. Finder double-click and Explorer double-click in a real OS session. The E2E
   build passes no argv to the app and does not install the single-instance
   plugin, so the E2E hand-off uses the frontend entry point that the queued
   browse ends in (`window.__ZINNIA_E2E__.applyIncomingPaths` with empty mode).
   The Rust decision is covered by unit tests only.
2. The quick extract window route with the default setting in E2E. The window
   is started by the Rust route with argv, which the E2E runner does not give
   scenario specs. `extract-window.spec.js` covers the window itself.
2a. A cold start with the Browse setting in E2E. Launch arguments come only from
   `scripts/test-e2e.js` (`runWdio`), which is outside the allowed files and
   gives scenario specs no argv. Covered by Rust unit tests only.
3. The notification pop-up on a real desktop. The E2E cannot read OS
   notifications; the Vitest mocks cover the calls.
