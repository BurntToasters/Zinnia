# Contributing to Zinnia

## Setup

```sh
npm ci --ignore-scripts
node scripts/install-git-hooks.js
npm run tauri:dev  # run the app
```

`.npmrc` sets `ignore-scripts=true`, so `npm install` / `npm ci` will not run
the `prepare` hook. Install git hooks with `node scripts/install-git-hooks.js`.

Prerequisites per platform are in [build-setup.md](build-setup.md).

## Checks

| Command                       | What it does                                                        |
| ----------------------------- | ------------------------------------------------------------------- |
| `npm run typecheck`           | `tsc --noEmit` (strict)                                             |
| `npm run lint`                | ESLint over `src/`, `scripts/`, and `e2e/`                          |
| `npm run format:check`        | Prettier check (use `npm run format` to fix)                        |
| `npm run validate:no-em-dash` | Rejects Unicode em dash (U+2014) in tracked text                    |
| `npm test`                    | Vitest (frontend)                                                   |
| `npm run test:archives`       | Real 7-Zip extract/list/create/add/convert against [`zips/`](zips/) |
| `npm run test:e2e`            | Unpackaged-app WebdriverIO against Basic/Power UI                   |
| `npm run test:rust`           | `cargo test` (backend)                                              |
| `npm run test:all`            | All of the above, the way CI runs them                              |

Rust changes should also pass `cargo clippy --manifest-path src-tauri/Cargo.toml
--all-targets -- -D warnings`.

## Git hooks

`npm ci --ignore-scripts` (or `npm install`) does not install git hooks because
`.npmrc` has `ignore-scripts=true`. Run `node scripts/install-git-hooks.js`,
which points git at the tracked [`.githooks`](.githooks) directory.

- `pre-commit` runs format/lint/typecheck when staged files touch `.ts/.css/.html/.js`.
- `prepare-commit-msg` / `commit-msg` strip `Co-authored-by` trailers that
  include an email, so GitHub does not add extra contributors. To keep a
  human co-author, prefix the email with `!`:

  `Co-authored-by: Name <!you@example.com>`

  The hook removes the `!` and leaves a normal GitHub trailer. Agent
  addresses (`@cursor.com`, Copilot, Claude) cannot be kept this way.

- Enable manually: `git config core.hooksPath .githooks`
- Bypass once: `git commit --no-verify`

## CI and merge expectations

To save hosted Actions minutes, CI runs only for `main` and `beta`. No other
branch triggers CI on its own.

| Workflow | Runs when |
| --- | --- |
| [`ci.yml`](.github/workflows/ci.yml) | Pushes to `main` or `beta`, and pull requests that target `main` or `beta` |
| [`release-policy.yml`](.github/workflows/release-policy.yml) | Pull requests that target `main` |
| [`7z-watch.yml`](.github/workflows/7z-watch.yml) | Weekly on `main` (one 15-minute Linux job), or by hand |
| [`archive-io-benchmark.yml`](.github/workflows/archive-io-benchmark.yml) | By hand only (**Actions > Archive I/O benchmark > Run workflow**) |

Pushing a feature branch (for example `next-0.7.0`) runs nothing. To run CI
for a feature branch, open a pull request into `main` or `beta`. Keep new
workflows on these branches. Do not add `push` triggers for other branches,
`branches: ["**"]`, or new schedules unless the minutes are budgeted. The
archive benchmark uses six runners, including two macOS runners billed at 10x,
so run it only when you need a performance comparison.

`ci.yml` runs on PRs to `main` and `beta`, then runs again on pushes to those
branches to prove the exact post-merge tip. Feature-branch pushes with an open
PR are not run twice. The workflow includes Windows/macOS Rust checks, every
supported platform/CPU compile smoke, and `npm audit`/`cargo audit` security
checks.

The `main` and `beta` branches intentionally have no branch protection. The
`beta` branch may be deleted and recreated. Pull request review and hosted CI
checks remain mandatory release-process requirements, and operators must verify
them before merging; branch rules do not enforce them. The source-bound
`ci-gate` check aggregates every independent proof job. Before releasing,
confirm a successful hosted `ci-gate` for the exact `main` or `beta` commit;
release preflight does not check it.

A repository admin can install the immutable beta release-tag ruleset (optional
for now; release preflight and the release-policy check do not require it) with:

```sh
npm run repo:protect-beta-tags
```

This ruleset protects `v*-beta.*` tags from updates and deletions. It does not
protect `main` or `beta`; a deleted `beta` branch can be recreated while its
published beta tags remain immutable.

## Cutting a stable release

Stable versions (no `-beta.N`) have manual steps that automation cannot prove:
the changelog banner removal, `licenses:cargo:strict`, draft verification, and
the publish/verify ordering. Follow `docs/RELEASE-STABLE.md`.

## Conventions

- Match the surrounding code's style; no framework: vanilla TS + DOM.
- Use ASCII punctuation only in repo text: no Unicode em dash (U+2014). Use `-`, `,`, or `:` instead (see `.cursor/rules/no-em-dash.mdc`).
- Testing order for each change:
  1. Write a failure inventory first, in `docs/validation/<piece>.failure-modes.md`.
     List each way the change could fail or regress, and the test that covers it.
  2. Prefer GUI E2E specs in [`e2e/specs/`](e2e/specs/) as the main proof. Each
     spec should write a repeatable JSON evidence artifact.
  3. Use Vitest or Rust unit tests only where E2E cannot reach the code. Write
     them before the code they test, and never after it. DOM-dependent Vitest
     tests use the jsdom fixture in [`src/tests/setup-dom.ts`](src/tests/setup-dom.ts).
- New 7z switches or commands need E2E coverage and a Rust
  `validate_run_7z_args` check. If E2E cannot reach the validation, follow the
  testing order above.
- Archive format coverage lives in [`zips/`](zips/). Regenerating writable
  fixtures: `npm run prepare:7z && npm run test:archives:generate`. Do not
  overwrite `hello.rar` unless you pass `--write-rar` (7-Zip cannot create RAR).
- GUI E2E is `npm run test:e2e` (also part of `test:all`). It builds a debug
  binary with `--features e2e` and never belongs in release/signed builds.
  The WebDriver capability is inlined in [`src-tauri/tauri.e2e.conf.json`](src-tauri/tauri.e2e.conf.json)
  so production ACL generation never sees `wdio-webdriver`. Linux CI uses xvfb.
  `SKIP_E2E=1` is refused (exit 1). Release commands temporarily use
  `test:all -- --require-clean-proof --skip-e2e`; their proof explicitly records
  `e2e: "skipped"`. Normal `test:all` and CI still require GUI E2E.
  `ZINNIA_E2E_REBUILD=1` forces a rebuild of the
  debug app. Local iteration: `npm run test:e2e -- --only=<spec>` (or
  `ZINNIA_E2E_ONLY`); filtered runs write `status: "partial"` and are not CI
  proof. On macOS, local runs use background mode (the app never takes focus);
  `ZINNIA_E2E_FOREGROUND=1` restores the foreground window.
- After a change to the engine (`process/commit`, `process/recovery`, `process/journal`,
  `process/staging` or `fs_secure`), run `npm run test:crash-everywhere` on a Mac. It
  ends the app before every file operation of a job and checks the next start. See
  [the failure modes](docs/validation/crash-everywhere.failure-modes.md).
- See [ARCHITECTURE.md](ARCHITECTURE.md) for the module map.

### Windows GUI E2E

A Windows release-machine run failed before WebDriver became ready. The app
exited with code 101 during the Tauri setup hook because WebView2 creation
returned `HRESULT(0x80070578): Invalid window handle.` The build succeeded.

An SSH or service session without an interactive desktop is a suspected cause,
not a confirmed diagnosis. Tauri users report the same error over SSH and a
successful launch from the Windows desktop in
[discussion #6008](https://github.com/orgs/tauri-apps/discussions/6008).
Run `npm run test:e2e` from PowerShell inside a logged-in Windows desktop to
verify GUI behavior. Backend startup logs are in `logs/wdio-*.log`;
`coverage/e2e/result.json` records the suite result and verification evidence.

For now, `release:prepare` and all platform release commands skip GUI E2E while
running the remaining checks. Their quality-gate proof and release session
record `e2e: "skipped"`; this is not GUI verification. Resume and continuation
commands still verify the release session. `workspace:prepare`, normal
`test:all`, and hosted CI continue to run GUI E2E. Remove the temporary release
skip after Windows desktop E2E succeeds in the supported release environment.

### Where to put new code

| Change                             | Prefer                                                                                                          |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------- |
| Basic workspace UI / sync          | `src/basic/`                                                                                                    |
| 7z arg building or archive ops     | `src/archive/`                                                                                                  |
| Shared status/progress/mode chrome | `src/ui/`                                                                                                       |
| App boot / Power event wiring      | `src/app-init.ts`, `src/power-events.ts`, `src/power-helpers.ts`, `src/power-shortcuts.ts`, `src/power-logs.ts` |
| Staging, journal, `run_7z`         | `src-tauri/src/process/`                                                                                        |
| OS integration / defaults          | `src-tauri/src/platform/`                                                                                       |
| File-open / extract window routing | `src-tauri/src/launch/`                                                                                         |
