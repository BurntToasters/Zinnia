# Copy and keyboard UI failure inventory

This inventory was written before changing production code. It covers the
setup wizard skip buttons (C1), keyboard access to the archive listings (C2),
the main window copy (C3), OS integration copy and feedback (C4), platform
shortcut names (C5), the update announcement (C6), default app feedback (C7),
and the listing overflow hint (C8). Files: `src/setup-wizard.ts`,
`src/index.html`, `src/styles/`, `src/shortcuts.ts`, `src/app-init.ts`,
`src/os-integration.ts`, `src/updater.ts`, `src/archive/browse-ui.ts`.

E-numbers name these `it` blocks (E-items are the new or changed E2E cases):

- E1: `stable-copy-a11y.spec.js`, "uses the updated auto-update, local logging and reset copy in Settings" (changed)
- E2: `stable-copy-a11y.spec.js`, "uses plain copy for update channel, keep-ready, auto close, About, the settings note and shortcut tooltips" (new)
- E3: `stable-copy-a11y.spec.js`, "shows Skip setup on steps 1 to 3 only, first in each actions row, and plain wizard copy" (new)
- E4: `stable-copy-a11y.spec.js`, "gives both archive listings a named region with a tab stop" (new)
- E5: `audit-keyboard.spec.js`, "lets the Basic and Power archive listings take keyboard focus" (new)
- E6: `beta2-fe-large-listing.spec.js`, "appends 1,000 rows per Show 1,000 more click in Power Browse" (hint text changed)

V-items name these Vitest cases (V-items are the new or changed cases):

- V-keys-macos: `shortcuts.test.ts`, "shows only the Command key on macOS"
- V-keys-other: `shortcuts.test.ts`, "shows only the Ctrl key outside macOS"
- V-skip-steps: `setup-wizard.test.ts`, "offers Skip setup on steps 1 to 3 and not on the last step"
- V-skip-order: `setup-wizard.test.ts`, "puts Skip setup first in each actions row so the primary button stays last"
- V-skip-reuse: `setup-wizard.test.ts`, "does not add a second Skip setup button when the wizard is shown again"
- V-flatpak-skip: `setup-wizard.test.ts`, "closes the wizard from Skip setup on the theme step when updates are skipped"
- V-title: `updater.test.ts`, "parks a background update without downloading ..." (title changed)
- V-announce-once: `updater.test.ts`, "announces a version once across launches and keeps the in-app indicator"
- V-announce-new: `updater.test.ts`, "announces a newer version after an older one was announced"
- V-storage-throws: `updater.test.ts`, "still announces and keeps the indicator when localStorage throws"
- V-announce-denied: `updater.test.ts`, "does not remember a version that was not announced, so a later grant announces it once"
- V-fallback-copy: `os-integration.test.ts`, "uses plain fallback help when the backend sends none", "uses plain fallback help for Windows 11 and unpackaged builds", "uses plain fallback help for packaged Linux"
- V-success-macos: `os-integration.test.ts`, "shows a success toast after every format becomes Zinnia on macOS"
- V-setup-done: `os-integration.test.ts`, "marks the wizard button as done after full success and keeps the toast"
- V-partial: `os-integration.test.ts`, "keeps the current feedback after partial success"
- V-windows-no-claim: `os-integration.test.ts`, "does not claim success on Windows, which only opens system settings"

## C1: the setup wizard offers Skip setup on the wrong steps

Context: `SKIPPABLE_STEPS` was `[1, 2, 3, 4]`, so the OS integration step, the
last step, showed Skip setup beside Finish setup. `ensureSkipButton` appended
the button after the primary button, so the primary action was no longer last.

1. Step 4 (OS integration) has no Skip setup button. Covered by E3 and
   V-skip-steps.
2. Steps 1 to 3 each have one Skip setup button. Covered by V-skip-steps and
   E3.
3. Skip setup is the first child of each actions row, before Back and the
   primary button, so the primary button stays last. Covered by E3 and
   V-skip-order.
4. Skip setup on a step closes the wizard and returns no choices. Existing
   `setup-wizard.test.ts` "supports skipping setup from welcome" and E-items in
   `audit-settings.spec.js` "skips the wizard from a later step". Unchanged.
5. Reopening the wizard does not add a second Skip button to a row. Covered by
   V-skip-reuse.
6. Flatpak (`skipUpdates`) skips step 3, which is never shown, so its Skip
   button is never reachable. Skip on the theme step (2) still closes the wizard
   and Back from the OS step goes to step 2. Covered by V-flatpak-skip and the
   existing "skips the updates step and forces autoCheckUpdates off" test.
7. Escape still closes the wizard from any step. Existing behaviour, not
   changed. Covered by the existing audit-settings E-item.
8. The Skip button on step 1 is the first tab stop after the step title. The
   title keeps focus on entry, so Tab order is Skip, Back, Next. Review only;
   the request asked for prepend.

## C2: the archive listings cannot take keyboard focus

Context: `.basic-browse-table-wrap` and `.browse-table-wrap` are scroll boxes
with no tab stop. Keyboard users could not scroll a listing that has no
focusable rows, and screen readers got no name for the region.

1. Both wrappers have `tabindex="0"`, `role="region"` and `aria-label="Archive
contents"` in the markup. Covered by E4.
2. The Basic wrapper takes focus from the keyboard and Tab moves on to the next
   control. Covered by E5 (audit-keyboard).
3. The Power wrapper takes focus from the keyboard the same way. Covered by E5.
4. A focused wrapper shows a visible `:focus-visible` outline using the
   existing `--accent-fg` variable. Review only; CSS is not run by unit tests.
5. Forced-colors mode uses the `Highlight` system colour for the outline.
   Review only.
6. The `Show 1,000 more` button still follows the rows in the Power listing.
   The new tab stop is placed before it, so it does not change its order.
   Covered by E6 (large listing focus) which already checks focus moves to the
   button.
7. The region name is not the archive name, so a screen reader hears "Archive
   contents" for both listings. Review only; the name matches the request.

## C3: main window copy

Context: several strings used jargon or pinned an unclear state ("Auto follows
this build", "Immediately (0s)", "Local logging: ..." as one title, "A fast,
focused 7z GUI", the "Toggle hidden debug mode" logo label, and the
"No selection falls back" hint).

1. Update channel description reads "Auto uses the channel this version came
   from." Covered by E2.
2. Keep-ready description reads "Stay in the background after opening an
   archive so the next one opens faster. Shows a tray icon, then quits when
   idle." Covered by E2.
3. The extract auto-close option label reads "Immediately". Covered by E2.
4. `#title-local-logging` is "Local logging". Its `.setting-desc` is "Writes
   operations, paths and errors to a log file on this device." The switch keeps
   `aria-labelledby="title-local-logging"`. Covered by E1 (updated).
   `e2e/specs/audit-copy.spec.js` still asserts the old title text. That file is
   outside this change and must be updated by its owner. Reported, not edited.
5. The Finder, Services and Windows 11 help texts in the markup match the new
   copy. The OS integration code overwrites them with Rust-provided strings when
   present, so E2E does not assert these texts. Covered by V-fallback-copy for
   the fallback strings.
6. The Open button in the OS section reads "Open system settings" in markup.
   `configureDefaultArchiverActionButton` replaces its label with the backend
   `defaultArchiverActionLabel` once status loads, so the markup label shows only
   before that. Review only.
7. The reset button reads "Restore the system default app". Covered by E1
   (updated).
8. The settings note keeps its first sentence and the Supported formats list
   and loses only the last sentence. Covered by E2 and by the existing
   `npm run check:archive-formats` check.
9. About tagline reads "A fast, focused archive app". Covered by E2.
10. The logo has `aria-label="Zinnia logo"`. The click behaviour and
    `#about-debug-toggle` id do not change. Covered by E2 (label text) and
    review (click path unchanged).
11. The wizard step 3 description and step 4 title and description match the
    request. Covered by E2.
12. The `Extract selected` hint no longer says "falls back". The button is not
    disabled with no selection; `runSelectiveExtractFromModal` asks "Extract all
    files from the archive?" before extracting. The hint says that. Covered by
    E2.

## C4: OS integration copy

Context: `os-integration.ts` fallback strings used "Finder Sync", "Login Items
& Extensions", "packaged build", "sparse package" and "registered MIME types".

1. The Finder right-click fallback reads "Adds Extract and Compress to the
   Finder right-click menu. Turn it on in System Settings." Covered by
   V-fallback-copy.
2. The Finder right-click enable button title reads "Turn on the Finder
   right-click menu". Covered by V-fallback-copy.
3. The Services fallback reads "Adds Extract and Compress with Zinnia to the
   Services menu in Finder." Covered by V-fallback-copy.
4. The Windows 11 fallback reads "Adds Zinnia to the Windows 11 right-click
   menu." Covered by V-fallback-copy.
5. The not-installed help reads "Install Zinnia to open archives with it and
   add right-click menu actions." Covered by V-fallback-copy.
6. The Linux fallback reads "Support varies by desktop environment. If archives
   do not open in Zinnia, set the default app in your file manager." Covered by
   V-fallback-copy.
7. The macOS and Windows help fallbacks are short plain sentences. Covered by
   V-fallback-copy.
8. The reset help for an unpackaged build no longer says "packaged build".
   Covered by V-fallback-copy.
9. Backend-provided help strings still replace the fallbacks. Existing
   `os-integration.test.ts` status tests with `finderSyncHelp` and
   `finderServicesHelp` keep passing. Covered by the existing tests.
10. Behaviour is unchanged: the same invokes run in the same order. Covered by
    the existing "sets Zinnia as the default archiver" and "runs the shared
    default archiver action" tests.

## C5: platform shortcut names

Context: the shortcut list and the Run and Extract tooltips showed "Ctrl/⌘" on
every platform.

1. On macOS the shortcut list shows only "⌘" in the key cells. Covered by
   V-keys-macos.
2. On Windows and Linux the list shows only "Ctrl". Covered by V-keys-other.
3. The key names are computed when the list renders. `state.platformName` is
   set in `app-init.ts` before the user can open Shortcuts, and
   `renderShortcuts` runs on each open. Review only; the order was checked.
4. The Run and Extract tooltips read "(Ctrl+Enter)" in markup and
   "(⌘+Enter)" on macOS after `app-init.ts` sets them. Covered by E2 (checks
   the title for the running platform).
5. `aria-keyshortcuts` is unchanged on both buttons. Covered by review and E2.
6. If platform detection fails, `platformName` is "unknown" and the tooltips
   keep "Ctrl". Review only; the same as today for non-mac platforms.

## C6: the update announcement repeats every launch

Context: `notifyIfAlreadyGranted` ran at every launch for an update that was
already parked, so the same version was announced again each time. The title
was "Zinnia Update Available".

1. The title is "Zinnia update available". Covered by the updated
   `updater.test.ts` "parks a background update" case (V-title).
2. The first background check for a version sends one notification. Covered by
   V-announce-once.
3. A second check for the same version sends no notification, and the in-app
   indicator still appears. Covered by V-announce-once.
4. A newer version is announced even after an older one was announced. Covered
   by V-announce-new.
5. The last announced version is stored under `zinnia.lastAnnouncedUpdate`. A
   storage exception on read is treated as "nothing announced", so the update
   is announced as before. Covered by V-storage-throws.
6. A storage exception on write does not stop the notification or the update
   check. Covered by V-storage-throws.
7. A version is remembered only after the notification was sent. If permission
   is not granted, no version is stored, so a later grant still announces it
   once. Covered by V-announce-denied.
8. The `Zinnia` notice for the install watchdog and the "ready to install" notice
   are not changed. Existing tests keep passing. Review only.

## C7: default app action gives no feedback on success

Context: `setZinniaDefaultArchiver` showed nothing when every format became
Zinnia's default. The wizard button kept its label, so the user could not tell
the change had worked.

1. Full success on macOS or Linux shows the toast "Zinnia is now your default
   archive app." Covered by V-success-macos.
2. Full success on the wizard button `#setup-os-open` sets the label "Zinnia is
   the default" and disables it. The later `configureDefaultArchiverActionButton`
   call in `finally` must not overwrite it. Covered by V-setup-done.
3. Partial success keeps the existing toast from the backend message and keeps
   the button enabled with its status label. Covered by V-partial.
4. Failure keeps the existing error toast and label. The catch branch is
   unchanged. Review only.
5. Windows only opens system settings, so no success toast and no label change.
   Covered by V-windows-no-claim.
6. An empty `results` list is not full success. Review only.
7. The settings button `#open-os-integration-settings` keeps its status label
   after success. Only the wizard button changes. Review only.
8. Reopening the wizard in the same session resets the label from the status.
   Review only; the request did not ask to persist it.

## C8: the listing overflow hint names the wrong control

Context: the hint said "Use selective extraction search", a term that is not in
the UI.

1. The Power listing hint reads "Use Extract selected to search for other
   entries." Covered by E6 (updated).
2. The Basic listing hint still omits the sentence. Covered by the existing
   `beta2-fe-large-listing` Basic cases, if any. Review only.

## Not covered by a new test

- Screen reader output for the new region name. Needs manual testing with a
  screen reader on each platform.
- Forced-colors and dark theme outline contrast. Needs a visual check.
- Exact Tab order from the wizard's skip button after the title. Review only.
- The Windows default app path. It never claims success because it only opens
  system settings, which is checked by V-windows-no-claim.
- Localised copy. The request asked for English strings only.
