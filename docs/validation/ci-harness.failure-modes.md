# CI harness failure inventory

This inventory was written before changing production code. It covers the
Windows ARM64 archive sidecar DLL (H1 to H5), the `rust-check` matrix
cancellation (H6), the maximized window spec on bare Xvfb (H7 to H9), and the
missing macOS privacy usage strings (H10 to H12). Files: `scripts/prepare-7z.js`,
`.github/workflows/ci.yml`, `e2e/specs/audit-lifecycle.spec.js`,
`src-tauri/Info.plist`.

Test labels below are the Vitest titles in `src/tests/7z-provenance.test.ts`
(describe "prepare-7z host sidecar DLL") and `src/tests/macos-compatibility.test.ts`
(test "requires macOS 15+ and a numeric bundle build version"). The provenance
cases run the real script in a scratch root with a copy of `assets/`, with
`process.platform` and `process.arch` spoofed by a `--import` preload.
"Review" means the item is checked by reading the diff and by the CI run,
because no unit test can reach it.

## H1: `test:archives` on Windows ARM64 cannot open the 7z sidecar

Context: `prepare-7z.js` copied only `7z-aarch64-pc-windows-msvc.exe` into
`src-tauri/binaries`. The full-runtime `7z.dll` stayed in `assets/win/arm64`,
so `npm run test:archives` failed with "Cannot open the file as archive" for
`.7z` archives.

1. On a Windows arm64 host, `src-tauri/binaries/7z.dll` exists after
   `prepare:7z` and its bytes equal `assets/win/arm64/7z.dll`. Covered by
   "copies the verified arm64 DLL beside the Windows arm64 sidecar".
2. On a Windows x64 host, the DLL is the `assets/win/x64/7z.dll` file. Covered
   by "copies the verified x64 DLL for a Windows x64 host".
3. The DLL lands in the same directory as the sidecar. The Vitest cases check
   the sibling `7z-aarch64-pc-windows-msvc.exe` exists. Whether `test:archives`
   then opens the `.7z` files is checked only by the Windows ARM64 CI run.

## H2: the DLL copy skips the checksum check

Context: the DLL is verified by the `checksumOnlySources` loop against
`assets/7z-checksums.json`. A copy added after the loop, or a copy from another
source, would move an unverified file into the sidecar directory.

1. A DLL whose bytes differ from the tracked checksum makes the script exit
   non-zero and writes no `7z.dll`. Covered by "refuses to copy a DLL whose
   bytes differ from the tracked checksum".
2. A missing DLL source makes the script exit non-zero and writes no `7z.dll`.
   Covered by "fails without copying when the host DLL source is missing".
3. The copy source is chosen from the host arch only. A x64 host never copies
   the arm64 DLL. Covered by the x64 case, which also checks the bytes differ
   from the arm64 DLL.

## H3: non-Windows hosts gain a DLL

Context: the change must not alter macOS or Linux output.

1. On a spoofed Linux host, `src-tauri/binaries` has no `7z.dll`, and the script
   exits zero with no stderr. Covered by "does not add a DLL to a non-Windows
   sidecar directory". A darwin spoof is not used because the script runs
   `codesign` on darwin, which a Linux CI runner does not have.
2. The darwin and Linux sidecar copies are unchanged in code. The `win32` branch
   is the only new code. Review only.

## H4: the prune or list logic rejects the DLL

Context: the script does not prune `src-tauri/binaries` today. If a later
change lists allowed names, `7z.dll` must stay allowed on Windows only.

1. The script accepts an existing `7z.dll` in the output directory on a rerun.
   Review only: the script overwrites the file with `copyFileSync`.
2. A stale `7z.dll` left over from a Windows run does not appear on a
   non-Windows run as an error. Review only: nothing in the script reads the
   directory.

## H5: `build.rs` and the script disagree on the DLL

Context: `src-tauri/build.rs` already copies the same DLL on Windows targets with
its own checksum check. Both copies must come from the same source.

1. Both copies use `win/<arch>/7z.dll` with the tracked checksum. Review only.

## H6: one matrix leg cancels the other `rust-check` legs

Context: the default `fail-fast: true` cancels the other OS legs when one fails.
A Windows ARM64 archive failure hid the state of the macOS, Linux ARM64 and
Windows x64 legs.

1. `rust-check` sets `fail-fast: false`, so each OS leg reports its own result.
   Review and the CI run.
2. No other job, and no required check name, changes. Review only: the diff
   touches only the `rust-check` strategy block.

## H7: the maximized window spec fails on bare Xvfb

Context: bare Xvfb has no window manager, so `plugin:window|maximize` never
produces a maximized window. The spec must skip only in that environment.

1. On Linux with `ZINNIA_E2E_XVFB=1`, the `it` body calls `this.skip()` before
   any await. Review and the CI run. The callback is a `function`, not an
   arrow, so `this` is the mocha context.
2. The skip writes an evidence record named `audit-lifecycle-window-size` with
   `scenario: "skipped-xvfb-no-window-manager"`, so the skip is visible in the
   run output. Review and the CI run.

## H8: the skip hides a real failure

Context: a skip on macOS, on Windows, or on Linux with a real display would
hide a broken maximize path.

1. The skip condition requires `process.platform === "linux"` and
   `ZINNIA_E2E_XVFB === "1"`. Review only.
2. Linux with a real display (no `ZINNIA_E2E_XVFB`) still runs the full test.
   Review only.

## H9: `ZINNIA_E2E_XVFB` never reaches the spec

Context: `scripts/test-e2e.js` sets `ZINNIA_E2E_XVFB=1` only in the environment
of the `xvfb-run` re-exec. If the WebdriverIO process did not inherit it, the
skip would never fire and the test would fail under Xvfb.

1. The re-exec sets `ZINNIA_E2E_XVFB=1` in `env` for the `xvfb-run` child
   (`scripts/test-e2e.js` around `reexecUnderXvfb`). The child runs the suite
   with `env: process.env` (around the runner spawn). Review only.

## H10: a missing usage string makes macOS privacy access fail

Context: macOS refuses or crashes on the first access to protected folders when
the matching `NS*UsageDescription` key is absent from `Info.plist`.

1. `Info.plist` contains `NSDownloadsFolderUsageDescription`,
   `NSDesktopFolderUsageDescription`, `NSDocumentsFolderUsageDescription`,
   `NSRemovableVolumesUsageDescription`, and `NSNetworkVolumesUsageDescription`,
   each with a non-empty string. Covered by the key loop in test "requires
   macOS 15+ and a numeric bundle build version".
2. The existing `CFBundleShortVersionString`, the split-volume type, and the
   NSServices entries are unchanged. Covered by the existing
   `macos-compatibility.test.ts` plist assertions.

## H11: malformed plist XML

Context: a stray character or an unclosed tag stops the app bundle from
building.

1. `plutil -lint src-tauri/Info.plist` passes. Checked by the run command.
2. The new strings contain no `<`, `>`, or `&` that would need escaping.
   Review only.

## H12: user-facing text contains an em dash or fails style

Context: the repository rejects the em dash character in text, and Prettier
guards the touched scripts and workflow.

1. The new privacy strings and the comment in the spec contain no em dash.
   Review only.
2. The touched files pass `npx prettier --check`. Checked by the run command.

## H13: a manual run of single E2E suites counts as a full check

Context: a work branch can start `ci.yml` by hand with a list of E2E suites. Only
those suites run, for example on Windows. Everything else is skipped.

1. The run turns `ci-gate` green, and a release accepts the commit. Every job that
   `ci-gate` requires is skipped, and it accepts only `success`. The release
   scripts also accept only runs of a push. Covered by "a manual run of single
   E2E suites never passes the gate" in `scripts/archive-io-workflow.test.mjs`,
   and checked by the first manual run.
2. The run cancels the full run of the same commit. The list of suites is part of
   the concurrency group. Covered by the same test.
3. A push or a pull request skips jobs, because it has no list of suites. An empty
   list must run every job. Covered by the same test, and checked by any full run.
4. The list is run as shell code. It reaches the runner as an environment variable.
   Covered by the same test.
5. A misspelled suite name passes without a test. `test-e2e.js --only` refuses
   unknown names.
6. The run stops before the first suite, because the first PowerShell on a cold
   Windows 11 ARM runner takes longer than the limit of the process listing or of the
   launcher that waits for it. Measured on five runners: 5 to 22 s for the first listing
   and 0.6 s for later ones. Checked by any run of single suites on `windows-11-arm`.

## H14: Windows processes that are older than the benchmark count as its children

Context: after the benchmark, the runner looks for processes that it left running. Windows
gives the number (PID) of an ended process to a new one. `csrss.exe` and `winlogon.exe` keep
the number of their ended parent for as long as the session lasts. On `windows-11-arm`, a
helper of the benchmark got this number, and a run without any failure ended with "process
tree did not stop". The cases are in `scripts/e2e-runner-reliability.test.mjs`.

1. A process is older than every known process with the number of its parent. It is no child of
   them and must not count.
2. A child that started later is still running. It must count, also when an older process has
   the same parent number.
3. One of the two times is missing or cannot be read. The process must count.
4. The number was used twice during the run, and the process is a child of the first one. It must
   count.
5. The children of an old system process that does not count. They must not count either.
6. The same mistake while the benchmark runs. The capture is then marked as incomplete, which
   also ends in a failure.

## H15: the manual comparison compares nothing

Context: `archive-io-benchmark.yml` checks out the candidate and gets `main` as the name of the
baseline. In this checkout only the branch of the candidate has a local name. The others are
known as `origin/<name>`. All reports of a run said "baseline unavailable", and the run was
green. The cases are in `scripts/archive-io-workflow.test.mjs`.

1. The baseline is a branch that exists only on the server. It must be found.
2. The baseline is a local branch, a tag or a commit. It must be found as before, and a local
   name goes before the one on the server.
3. The name does not exist. The baseline is unavailable, as before.
4. The branch moves while the benchmark runs. The commit in the report is still the one that was
   checked out.

## H16: the app of the benchmark does not start

Context: the test app looks for updates on this computer, at an address with `http`. The updater
allows that in a debug build, which the E2E suites use. The benchmark makes a release build, and
there the updater refuses the address, so the app ends at its start. The case is in
`scripts/archive-io-workflow.test.mjs`. The benchmark job of a full CI run shows it as well.

1. The test app has an update address with `http`, but its settings do not allow that. The release
   build cannot start.
2. The app that users get allows `http` for updates. Someone in the same network could then hide
   an update from them. Its addresses must use `https`, and it must not allow anything else.
