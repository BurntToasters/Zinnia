# Open Archive (Cmd+O, Ctrl+O, File menu) failure inventory

This inventory was written before any test or production code for the change.
Cmd+O on macOS and Ctrl+O elsewhere, and the macOS File > Open Archive… menu
item, open the existing archive picker and show the chosen archive in Browse of
the current workspace. A cancelled picker changes nothing. The same checks as the
Browse button apply to every chosen file, including a file that is not an
archive.

Files: `src/files.ts` (`openArchiveFromPicker`, the Power picker and its guard),
`src/basic/wire.ts` (the Basic Browse picker, shared with the Browse card),
`src/power-events/keyboard.ts` (the key), `src/basic/keyboard-events.ts` (not
changed), `src/app-menu.ts` (`menu-open-archive`), `src-tauri/src/app_menu.rs`
(the File submenu and its routing), `src/shortcuts.ts` (the help row),
`src/e2e-hook.ts` (menu dispatch, existing), `src/e2e-dialog.ts` (the picker
queue, existing; not changed).

## F1: the key

1. Cmd+O on macOS opens the picker. E2E "Cmd or Ctrl+O in Basic" and "in Power".
2. Ctrl+O elsewhere opens the picker. Same platform check, E2E with `ctrlKey` on
   non-macOS hosts only; the macOS run checks the wrong-modifier case (F1.4).
3. Ctrl+O on macOS and Cmd+O on other platforms do not open the picker and are
   not prevented. E2E "wrong modifier does nothing".
4. Shift or Alt with the same key does not open the picker and is not prevented.
   E2E "Shift or Alt does nothing".
5. Caps Lock sends `O` (upper case). The key is compared without case. E2E
   "uppercase O still opens".
6. A focused text field does not swallow the key. E2E dispatches on an input.
7. The web view's own open action is always prevented in the main window, even
   while a guard blocks the picker. E2E "blocked by Settings" reads
   `defaultPrevented` from the dispatch result.
8. Auto-repeat while the key is held sends repeated keydowns. The picker guard (F2.6)
   keeps one picker. Vitest double-trigger case.
9. Key during IME composition: the handler does not check composition, so Cmd+O
   while a composition is open opens the picker. Uncertain. No real IME in E2E.

## F2: guards

1. A blocking modal is open (Settings, Shortcuts, Licenses, input, selective,
   preview, convert). Nothing opens. E2E "blocked by Settings".
2. The setup wizard is visible. `isBlockingModalOpen` counts
   `.setup-wizard-overlay`. Vitest.
3. An operation runs (`state.running`). Nothing opens and no picker is shown.
   Vitest.
4. Basic preparation runs (`state.operationPreparing`). Nothing opens. Vitest.
5. Incoming paths are applied (`state.incomingPathsApplying`). Nothing opens.
   Vitest.
6. A picker opened by this function is still open. The second call returns, so
   keyboard and menu together show one picker. Vitest double trigger.
7. A picker opened by another control (Add files, Basic Browse card) holds
   `operationPreparing` or `incomingPathsApplying`, so F2.4 and F2.5 apply.
   Vitest.
8. An OS handoff, or a Power drop, arrives while the picker is open. The lock is
   held during the picker (`acquireIncomingPathLock` for Power, Basic preparation
   for Basic), so the handoff waits. Vitest checks the lock is held while the
   picker is pending.
9. The guard is checked again after the user picks a file. Not needed: the native
   picker is modal and the lock is held. Uncertain, no test.

## F3: the picker

1. Cancel (null): nothing changes. Inputs, mode, view, toasts and the password
   field stay as they were. E2E "cancel changes nothing" in Basic and Power.
2. The picker rejects: the error is logged, a status message appears, and the
   lock or preparation is released. Vitest.
3. Filter: Basic uses its own archive list, Power uses `archiveOpenFilters`, both
   with an All files option. The title is "Open archive". Vitest checks the
   options passed to `open`.
4. Single selection: the dialog is not multi-select. If a queued answer is an
   array, the first path is used. Vitest.
5. A file that is not an archive (All files): it goes to Browse and the Browse
   checks run (backend error), it is not routed to Compress. E2E "non-archive
   goes to Browse".
6. A path that is already the only input: the picker still runs browse. Basic
   browse: E2E covers it in the open path.

## F4: workspace and mode

1. Basic Compress with a file list: the chosen archive replaces the list, it is
   not appended. E2E "Basic replaces the compress list".
2. Power in Extract: switches to Browse after the file is chosen; the previous
   Extract inputs are replaced. E2E "Power switches from Extract".
3. Basic home (no view): switches to Browse only after the file is chosen. E2E
   covers the cancel path (view unchanged).
4. Power browse password field is hidden after the input changes
   (`setBrowsePasswordFieldVisible(false)`), as an Add files replacement does.
   Covered by reading the code; no E2E case.
5. Basic Browse runs through `runBasicBrowseArchive`, so the password sync and
   browse state match the Browse card. Covered by the existing Basic browse
   tests and by the Basic E2E case.

## F5: menu

1. `menu-open-archive` is not routed to the frontend: nothing happens. E2E calls
   `dispatchAppMenuAction("menu-open-archive")` and checks Browse opens.
2. The menu accelerator and the web view both see Cmd+O: only one picker opens,
   because of the guard (F2.6). Vitest double trigger. Whether macOS delivers
   both is uncertain; the guard holds either way.
3. A quick extract window is open and the menu is used: the Rust side opens the
   main window first, like Settings, then delivers the action. Covered by reading
   `open_main_from_extract_warm` with the same arm as `MENU_SETTINGS`. No E2E case
   (quick extract is not the main window). Uncertain.
4. The action arrives before the main window is ready: it is queued in
   `PENDING_MENU_ACTIONS` as the other actions are. Covered by existing routing.
5. The File submenu duplicates Close Window (Cmd+W) with the Window menu: AppKit
   uses the first match. Uncertain, macOS only, checked by hand on a Mac.
6. Labels: "Open Archive…" in title case with the single … character, as the
   native items. Covered by reading.
7. Windows and Linux have no native menu in this app; the keyboard is the only
   route there. Covered by the keyboard E2E on those platforms.

## F6: shortcuts help

1. The row reads ⌘ O on macOS and Ctrl O elsewhere. Vitest `shortcuts.test.ts`.
2. The row is in the "all" workspace, so it shows in Basic and Power. Vitest.

## F7: failure paths

1. The picker throws (`open` rejects): logged as "Could not open the archive
   dialog", status "Could not open the file dialog", lock released. Vitest.
2. A Basic run cannot start while the Basic preparation is open (the picker is
   inside it). Covered by `beginBasicPreparation` returning null. Vitest.
3. The browse fails (corrupt archive, password needed): the Browse card's
   behaviour applies, shown by the existing browse error path. Not new.
4. The lock is released before `browseArchive` runs, so the browse does not wait
   on the lock. Covered by reading the code and by the Vitest lock case.
