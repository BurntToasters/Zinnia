# Failure modes: dependency update for 0.8.0

Written before the update. Covers Tauri 2.12 to 2.13, the dialog plugin 2.9,
`window-vibrancy` 0.8, the WebDriver plugins 2.0 and the manual CI start.

The new code runs in CI first, never first on a workstation
(`docs/DEPENDENCY_UPDATES.md`).

## Shipped app

1. Two copies of a native library end up in the lock file, for example
   `window-vibrancy` 0.6 for Zinnia and 0.8 for Tauri. macOS then has two
   Objective-C classes with one name. Check: `cargo tree -d` has no
   `window-vibrancy`, and `check:tauri-alignment` accepts only one `tauri`,
   `tauri-runtime` and `tauri-runtime-wry`.
2. The JavaScript API and the Rust core come from different version lines, so a
   call has another shape than the other side expects. Check:
   `check:tauri-alignment`.
3. The alignment check rejects a correct set. Tauri 2.13.1 needs
   `tauri-runtime-wry` 2.14, which the old check called misaligned.
4. Windows 10 reports an error for Mica that older versions of the effect
   library hid. Zinnia then has to fall back to Acrylic and, without that, to an
   opaque background. It must never keep a transparent window. Check:
   `apply_basic_window_fx` paints an opaque background on every error.
5. A Tauri item that Zinnia uses is deprecated or gone. Check: clippy with
   `-D warnings` on all three systems.
6. Linux: two GTK bindings of different versions are linked, because the dialog
   plugin and Tauri need different ones. Check: the build, and `cargo tree -d`.
7. The vendored updater does not build or behaves differently with Tauri 2.13.
   Check: its own tests, and the update check suites.
8. The new Windows installer template no longer calls Zinnia's hooks, or calls
   them in another order. Check: `smoke-build` on Windows, and the install,
   update and uninstall steps in `docs/QA-CONTEXT-MENUS.md`.

## Test tools

9. A WebDriver plugin reaches a release build. Check: `e2e-policy.test.ts`.
10. The plugin no longer opens its port, or ignores the one that the runner
    reserved. Check: any E2E suite.
11. The new driver sends more events than the old one: pointer events before a
    click, `change` when focus leaves a field, Tab that moves focus. A suite then
    passes or fails for another reason than before. Check: compare every new
    failure with the app by hand before a suite is changed.
12. A suite that the old driver let pass by returning `null` for a failed script
    now fails. That is a real defect of the suite, so fix the suite.

## Supply chain and CI

13. A version younger than 72 hours is selected. Check: both safe update scripts
    refuse it.
14. The known D-Bus advisory (RUSTSEC-2026-0724) hides a new one. Check:
    `cargo audit` lists only the entries that the release notes name. It is not
    added to the ignore list without the owner's approval.
15. A manual CI run counts as proof for a pull request that needs more. Check:
    the promotion benchmark still runs only for a `next-*` pull request to `main`,
    and the final gate still asks for it there.
16. A manual run cancels a run for `main` or `beta`. Check: the concurrency group
    contains the branch and the commit.
17. The build writes other permission schemas than the committed ones, so a later
    build leaves the tree changed. Check: the schema step in `e2e-runner-windows`.
18. A new crate version has no license text, and the notices are incomplete. Check:
    `licenses:cargo:strict`.
19. Two packages bring a command with the same name, and npm links the other one. With
    WebdriverIO 10, `dotenv` 18 hid the command of `dotenv-cli`, and every build, signing
    and publishing step of a release stopped at once. CI never runs these steps. Found when
    a CI runner built the AppImage in the way of the release script. Check: "every release
    command gets the values of .env" in `scripts/run-release.test.js` runs the start of
    these commands with npm.
