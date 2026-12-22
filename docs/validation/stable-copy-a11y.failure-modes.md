# Stable copy, accessibility and focus failure inventory

This inventory was written before changing production code. It covers the copy
sweep (C1 to C5), the archive chip names (A1) and the forced-colors focus ring
(F1). Files: `src/index.html`, `src/updater.ts`,
`src/power-events/settings.ts`, `src/quick-actions.ts`,
`src/styles/main-mid-controls.css`, `src-tauri/src/platform/integration_status.rs`.
The matching test fixture in `src/tests/updater.test.ts` is changed before the
production string. The E2E case is `e2e/specs/stable-copy-a11y.spec.js`, appended
to `e2e/recovery-plan.json` as scenario spec 44, so `suiteCount` moves from 63 to 64.

E-numbers refer to the `it` blocks in
`e2e/specs/stable-copy-a11y.spec.js`. "Existing" means a test already in the
repository that this change must keep passing.

## C1: the update notification names a control that is not a status bar

Context: the background notification said "Use the update button in the status
bar to install." The update control is the header indicator
(`#update-ready-indicator`), so the body now says "Use the update button in
Zinnia to install."

1. The string is built once in `autoCheckUpdates`, so a second copy cannot keep
   the old wording. Source review covers the single call site.
2. The Vitest assertion at `src/tests/updater.test.ts:649` compares the whole
   body. It is edited before `src/updater.ts` so the failure is visible first.
3. The version prefix and the sentence stay unchanged. Only the location phrase
   changes, so a leading or trailing space bug shows as an exact mismatch.
4. The notification is not DOM content, so E2E cannot read it. The Vitest case
   covers the exact body and the title.
5. The notification still fires only when a permission grant already exists and
   only when no interactive prompt is shown. This change does not touch those
   branches.

## C2: Settings descriptions and the reset action

Context: the auto-check description said the app downloads updates, while the
setting only schedules a check. The local logging description described session
archive retention, not logs. The reset action used "&" in the button and in the
native dialog's OK label.

1. The auto-check description becomes "Check for updates when the app opens."
   The setting key and switch behavior do not change. Covered by E1.
2. The local logging description becomes "Export or clear logs in the row
   below." The Export and Clear actions sit in the same Diagnostics section, so
   the reference resolves. Covered by E1.
3. The Local logging title is the switch's accessible name
   (`aria-labelledby="title-local-logging"`) and `audit-copy.spec.js` matches
   its wording. The title is not edited. E1 asserts the title and the new
   description together.
4. The reset button label becomes "Reset and restart" in `src/index.html`, and
   the `okLabel` becomes "Reset and restart" in `src/power-events/settings.ts`.
   Both sites must change; a stale `okLabel` makes the button and the dialog
   disagree. E1 covers the button. The dialog label is not DOM content; source
   review covers it.
5. The dialog title "Reset settings" and the cancel label stay, so the
   confirmation flow is unchanged.
6. The other Settings copy in the same sections is not edited, so
   `audit-copy.spec.js` keeps passing.

## C3: plus action labels

Context: "Encrypt + Run" was a button label and also appeared inside the empty
password feedback. "Test + Extract" was a button label. Both read as
abbreviations rather than sentences.

1. The button label becomes "Encrypt and run" and the feedback becomes "Enter a
   password first, then choose Encrypt and run." The feedback names the button
   as it now reads. E2 covers both.
2. The feedback fires only when the selected format supports a password and the
   password field is empty. E2 sets the format to 7z and clears the password
   first, so the empty-password branch is the one under test.
3. A format without password support returns the "does not support password
   protection" message first. E2 avoids that branch by selecting 7z.
4. A non-empty password runs the action. E2 always clears the field, so no
   archive operation starts.
5. The extract quick action label becomes "Test, then extract". E2 reads it from
   the DOM. No script rebuilds that label.
6. The remaining quick action labels keep their wording, so `audit-copy.spec.js`
   assertions for "Extract selected" and the mode tabs still pass.

## C4: dropzone and Extract heading copy

Context: the dropzone title and the Extract tab heading named a file dialog
action, not the action the surface performs.

1. `#basic-dropzone-title` becomes "Drag files or archives here". The separate
   `h2.basic-home__title` at the top of the home view stays "Drop files here",
   because only the dropzone title is in scope. E3 asserts both strings differ.
2. The Extract tab heading `h2.basic-section-title` inside `#basic-extract`
   becomes "Extract an archive". Other "Open an archive" strings, including the
   Basic home link and `src/ui/inputs.ts`, are out of scope and stay. E3 reads
   the heading through `#basic-extract h2.basic-section-title`, so a blanket
   replace in the wrong place fails.
3. The dropzone subtitle "or click to choose" follows the title without a comma
   splice: "Drag files or archives here or click to choose". E3 asserts the
   subtitle is unchanged.
4. No script rewrites either title. E3 reads the live DOM after a workspace
   switch, so a runtime rewrite would show.
5. No TypeScript looks up either heading by its text, so an obsolete string
   match cannot break the workspace switch.

## C5: Windows 11 menu terminology

Context: the settings title and four backend help strings used "Win11", an
abbreviation that is not the product name. One help string also lacked a space
after a closing parenthesis.

1. The settings title becomes "Windows 11 modern menu" in `src/index.html`. The
   row stays hidden off Windows, but its text is still in the DOM. E4 reads it.
2. All four Rust help strings change from "Win11 modern" to "Windows 11
   modern". Missing one branch leaks the old term into one pill state. Source
   review covers all four branches.
3. The registered branch gains the missing space: "app). Confirm Extract/Compress
   launch from the primary menu."
4. Rust identifiers such as `Win11ModernMenuInfo` and the serde field names are
   not renamed, so the frontend contract and tests stay valid.
5. The frontend fallback in `src/os-integration.ts` already says "Windows 11",
   so no frontend fallback edit is needed. The synthetic
   `win11ModernMenuHelp` fixture in `src/tests/os-integration.test.ts` is input
   data; that test asserts the pill state, not the help wording, so it is not
   edited.
6. The settings row and help strings are rendered only on Windows when the
   backend reports the package as available. This harness runs on the host
   platform, so E4 asserts the static title and source review covers the help
   strings. `cargo fmt --check` and the Rust build cover syntax, not wording.

## A1: archive chips announce the action as part of the name

Context: `#basic-extract-archive-info` and `#basic-browse-archive-info` are
`role="button"` cards named from their content. The name was the archive file
name and meta text, with no hint that pressing the card opens an archive
chooser. An `aria-label` was removed in the A11y1 batch and must not return.

1. A `<span class="sr-only">Choose archive</span>` is added inside each card, so
   the content-derived name reads like "archive.7z 2 files Choose archive".
   E5 asserts the span exists in both cards.
2. No `aria-label` is added. E5 asserts both cards have no aria-label, keeping
   the A11y1 decision in `docs/validation/beta2-ui-markup.failure-modes.md`.
3. `src/basic/sync.ts` writes `.textContent` on the name and meta spans only. A
   span placed inside those spans would be erased on every sync. The span is a
   sibling of the details container, so it survives. Source review plus E5.
4. The `.sr-only` class already exists in `src/styles/main-pre.css`, so no style
   is added. A missing class would show the text visually; E5 reads the class
   name and the stylesheet rule is unchanged.
5. The existing `beta2-ui-markup.spec.js` card case asserts the name includes the
   file name, `role="button"` and `tabindex="0"`. Adding a suffix keeps all
   three. E5 reasserts role and tabindex.
6. The visible chip text does not change, because the span is clipped. E5
   asserts the visible name span still starts with the archive name.
7. The real screen-reader utterance is not the same as the DOM text model. E5 is
   a regression guard for markup, not a platform accessibility tree proof.

## F1: forced-colors focus ring for text inputs and selects

Context: in forced colors, the normal focus ring uses `--accent-fg`, a color
that the forced palette replaces, and the desktop focus indicator was lost on
Power text fields and selects. The Basic scope has its own forced-colors block
in `src/styles/basic-glass.css`.

1. The new block must be `@media (forced-colors: active)` and set
   `outline: 2px solid Highlight` on `input:focus-visible` and
   `select:focus-visible`. It is appended after the existing
   `input:focus-visible` rule that sets `outline: none`, so equal specificity is
   resolved by source order. A block placed before that rule is overridden.
2. The block is global, so Power gets the ring. Basic keeps its scoped border
   and outline from `basic-glass.css`; the global outline matches it and does
   not remove the border. `titlebar.css` already carries an identical global
   rule; repeating it in this file keeps the declaration beside the
   `outline: none` it overrides and makes the controls stylesheet
   self-contained.
3. `Highlight` is a system color keyword and is resolved by the forced palette.
   A hard-coded hex would not follow the user's theme.
4. The checkbox has a more specific `:focus-visible` rule that keeps its
   existing offset ring. It is out of scope and unchanged.
5. Forced colors cannot be emulated in this WebDriver harness. E6 walks
   `document.styleSheets`, finds the media rule by its `mediaText`, and asserts
   the selector and the outline declaration. It proves the rule ships, not that
   the browser paints it.
6. A future stylesheet loaded after `main-mid-controls.css` with an equal
   selector and `outline: none` would win. `titlebar.css` already loads after
   this file, but its matching block carries the same `Highlight` outline, so
   it reinforces the rule rather than removing it. E6 requires exactly this
   global selector, so a scoped or missing rule fails.

## Not covered by a new test

- The updater notification body is covered by
  `src/tests/updater.test.ts`, not E2E, because it is a native notification.
- The reset dialog `okLabel` is covered by source review, because the dialog is
  native and the E2E hook records only titles, not labels.
- The Rust help strings are covered by source review on this platform, because
  the Windows 11 row and its help are populated only when the backend reports
  the package as available. E4 asserts the static setting title.
- Forced-colors rendering and real screen-reader output are unverified in the
  harness. E5 checks markup and E6 checks the shipped rule. E6 cannot tell this
  block apart from the identical global rule in `titlebar.css`, so source review
  confirms the block is in `main-mid-controls.css`; the test proves the rule
  ships, not that this file is the only source.
- The archive chip with a loaded archive is not exercised by E5. The span is
  outside the spans that `sync.ts` rewrites, and the existing
  `beta2-ui-markup.spec.js` card case covers the loaded name.

## E2E coverage

`e2e/specs/stable-copy-a11y.spec.js` covers:

1. Settings: auto-check description, local logging title and description, and
   the reset button label.
2. Quick actions: "Encrypt and run", "Test, then extract", and the empty
   password feedback.
3. Basic: the extract heading, the dropzone title and subtitle, and the
   unchanged home title.
4. The Windows 11 modern menu setting title.
5. Both archive chips: the `sr-only` "Choose archive" span, no aria-label, and
   the preserved role and tabindex.
6. The forced-colors rule: the media block, the global input and select
   selector, and the `2px solid Highlight` outline.

Each case writes evidence with `writeEvidence`.
