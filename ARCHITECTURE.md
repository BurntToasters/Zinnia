# Architecture

Zinnia is a [Tauri 2](https://tauri.app) app: a vanilla TypeScript + HTML + CSS
frontend driving a Rust backend that shells out to a bundled 7-Zip sidecar.

```
frontend (src/, TS)  ──invoke()──▶  Rust commands (src-tauri/src/)  ──sidecar──▶  7z
        ▲                                   │
        └────────── events ────────────────┘   (7z-progress, 7z-progress-structured, …)
```

## Backend (`src-tauri/src/`)

`main.rs` is glue only (state registration, builder, command registry). Logic is
split into focused modules:

| Module                    | Responsibility                                                                                                |
| ------------------------- | ------------------------------------------------------------------------------------------------------------- |
| `validation.rs`           | Allow-list validation of 7z args (`validation/{switches,members,zip_policy}.rs`): the security boundary       |
| `process/`                | Process lifecycle: journal/recovery/staging/commit, `run_7z`/`probe_7z`/`cancel_7z`, 7z version attestation   |
| `progress.rs`             | Parse 7z stdout into structured `{percent, filesDone, currentFile}`                                           |
| `archive_detect.rs`       | Magic-byte / TAR detection, extension-vs-header validation                                                    |
| `settings_store.rs`       | Atomic settings load/save (carries `_setupWizardVersion` over; keeps an unreadable file under another name)   |
| `logging.rs`              | Rolling local diagnostics log                                                                                 |
| `launch/`                 | CLI/file-association routing, extract windows, pending-path queues, quick-extract warm-idle / tray            |
| `platform/`               | Platform/OS-integration queries, defaults commands, xdg-mime / macOS UTI                                      |
| `output.rs`               | Byte-bounded, UTF-8-safe output buffering                                                                     |
| `window_fx.rs`            | Basic-mode native glass (macOS vibrancy, Windows Mica/Acrylic); Linux stays opaque                            |
| `path_safety.rs`          | Symlink / reparse rejection; Unix `O_NOFOLLOW` opens for promote                                              |
| `fs_secure.rs`            | Private stage dirs, nofollow opens, durable sync, waiting for open files; platform helpers in `fs_secure/`    |
| `tempdir.rs`              | Managed temp directories under one app-owned base; stale-dir sweeps; removal refused outside that base        |
| `app_menu.rs`             | Native macOS menu bar; queues menu actions until the main window can receive them                             |
| `macos_services.rs`       | macOS Finder Services provider (Extract / Compress with Zinnia); reads paths from the pasteboard (macOS only) |
| `finder_sync_requests.rs` | macOS: drains requests the sandboxed Finder Sync extension writes to the App Group container (macOS only)     |

`run_7z` validates args, owns one sidecar operation globally, emits throttled
raw (`7z-progress`) plus structured (`7z-progress-structured`) progress events,
and keeps the operation locked until termination is confirmed. Extraction runs
in a contained staging directory and promotes only validated, successful output.
Create and update operations write to a sibling staging basename and atomically
promote the completed archive (including every split volume), so a failed or
cancelled operation never edits the destination archive in place.

Cancellation is a lifecycle state, not just a kill signal: the operation slot
remains busy until the child has exited and staging has been promoted or rolled
back. The extract-only window asks the backend to cancel and waits for that
cleanup before it can be destroyed.

Large listings and merges are bounded in three places. The extraction
member-safety check (`process/staging/slt.rs`, `SltManifestParser`) parses
`7z l -slt` output chunk by chunk instead of buffering it. Browse and Convert
listings pass through `ListingLineFilter` (`output.rs`), which drops nine fields
the frontend never reads before the 64 MiB output cap applies. Extraction into
an existing folder (`process/commit/extract_merge.rs`) journals direct renames
in batches of up to `MOVE_IDENTITY_BATCH_RECORDS` (256): one identity-log fsync
and one journal update per batch, with each rename still checked. The move-plan
and identity-log sidecars are capped at 512 MiB and 1 GiB (`process/journal.rs`),
and recovery accepts an unjournaled tail of up to one batch.

New files and folders are written to the drive before the commit marker, because
recovery then deletes the old ones. Windows does that only through a handle that may
write (`fs_secure/windows_flush.rs`). There and on macOS each file is handed over to
the drive, and one flush of the whole drive at the end makes it save them. On Linux a
flush of a FAT32 folder leaves renamed files empty on the disk, so there the whole file
system is flushed (`write_renamed_files` in `fs_secure/unix.rs`).

Windows refuses to rename or delete a file that another program has open, and to
rename every folder above it. `fs_secure/in_use.rs` waits for such files. Each step of
a job has its own time for all of them together: 10 s to publish, 5 s to put files
back, and 1 s to clean up, because the next job tries that again. A single file of
Zinnia itself, such as the journal or the settings, gets 3 s. When the time is up, the
error names the open file.

### Run notices

A run that succeeds can still report something the user should see. The backend
sends these in `RunResult.notices`. Each notice is a `RunNotice` with a `kind`, a
`count`, up to five example names, and, for `existing-skipped` only, the number
of items that were published. The frontend maps each known kind to plain words in
`src/utils.ts` and ignores kinds it does not know, so a new kind needs no wire
change.

| Kind                     | Sent when                                                                   |
| ------------------------ | --------------------------------------------------------------------------- |
| `unsafe-links-skipped`   | Extraction skipped links that point outside the extract folder              |
| `linked-folders-skipped` | Compress left out Windows junctions inside an input folder                  |
| `inputs-skipped`         | Compress left out items it could not read; the archive is marked incomplete |
| `existing-skipped`       | Skip left existing items in place                                           |
| `existing-replaced`      | Replace moved existing files aside and published the new copies             |
| `replaced-backup-kept`   | An old copy from Replace could not be deleted after the commit              |

### Window glass and Basic chrome

- Main window is configured with `transparent: true` and `macOSPrivateApi` so
  Basic can use OS vibrancy. `syncWorkspaceWindowFx` (frontend) +
  `set_workspace_window_fx` (Rust) enable glass only in Basic when
  `basicWindowEffects` is on and the platform supports it.
- Power mode, Linux, and effects-off paint an opaque CSS shell
  (`data-window-fx="opaque"`) and clear native effects so the desktop does not
  bleed through.
- Basic folds Basic/Power, Support, and Settings into the custom titlebar;
  Power keeps its separate header row.

### Quick-extract warm idle

After a quick-extract window closes, optional warm-idle keeps the process
resident (tray + idle timer; macOS Dock accessory policy) so the next file open
is faster. Generation counters and main-thread re-checks prevent idle quit from
racing a newly opened extract window.

### Native windows on macOS

Tauri tells macOS windows apart by the address of the native window, and the
message that one was destroyed comes late. `launch/window_address.rs` keeps each
native window until then, so a new window cannot get the address of an old one
and be removed in its place. It can go when Tauri does the same itself
(tauri-apps/tauri#16717).

### Quick-extract destination recovery

After a failed quick extraction, `Choose another folder` opens the native folder
picker through `choose_extract_destination` (`launch/extract_window.rs`). The
command rejects any caller whose window label is not `extract-*` before the
dialog opens. Only the extract-window capability (`src-tauri/capabilities/extract.json`)
grants `allow-choose-extract-destination`; the main window's default capability
does not. The chosen folder receives the archive's destination folder name, as
the first destination did, and the retry runs there.

## Frontend (`src/`)

No framework. State is a single mutable object in `state.ts`; modules
communicate via direct calls and a few custom DOM events.

### Module layout

| Path                       | Responsibility                                                                                                                                 |
| -------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| `archive/`                 | 7z arg building, ops; Browse in `browse-view.ts`; selective extract in `browse-ui.ts`, `selective-run.ts`, `selective-tree-ui.ts`              |
| `basic/`                   | Basic workspace UI, Basic↔Power sync, recent archives, progress chrome                                                                         |
| `ui/`                      | Shared Power/Basic chrome: hooks, logging, workspace mode, status/progress, inputs                                                             |
| `power-events/`            | Main-window DOM wiring split by concern (`session`, `settings`, `presets`, …); `power-events.ts` re-exports `wireEvents`                       |
| `extract-window/`          | Extract progress window logic; `extract-window.ts` is the thin entry                                                                           |
| `main.ts`                  | Thin entry; boot orchestration lives in `app-init.ts`                                                                                          |
| `power-helpers.ts`         | Shared Power helpers (password toggles, editable-target, reset-for-first-run)                                                                  |
| `power-shortcuts.ts`       | Keyboard shortcuts modal                                                                                                                       |
| `power-logs.ts`            | Diagnostics log export / open / clear                                                                                                          |
| `browse-folders.ts`        | Folders, search and order of a listing for Browse. Basic and Power always show the same place                                                  |
| `selective-extract.ts`     | Pure tree/selection model for the picker                                                                                                       |
| `os-integration.ts`        | Settings → OS Integration tab                                                                                                                  |
| `notifications.ts`         | System notifications. `notify` asks for permission first; `notifyIfGranted` sends only when permission already exists (new in 0.7.0)           |
| `app-menu.ts`              | Runs the native menu actions (Settings, Open Archive…, Shortcuts, Licenses, Support, Check for updates) with the same modal guards as the keys |
| `files.ts`                 | File and folder pickers, including `openArchiveFromPicker` for Open Archive…                                                                   |
| `incoming-paths.ts`        | Paths from the OS (Finder, Explorer, command line). Fills the inputs, or starts one batch when every path is an archive in one folder          |
| `extract-policy.ts`        | The "If a file already exists" choice (Keep both, Skip, Replace) and the one overwrite switch each choice sends to 7-Zip                       |
| `extract-destination.ts`   | Destination checks and the confirmations for existing folders, single batches and Replace                                                      |
| `shortcuts.ts`             | Shortcut list. `Mod` is shown as Cmd on macOS and Ctrl elsewhere                                                                               |
| `power-events/keyboard.ts` | Global keys, including Cmd+O on macOS and Ctrl+O elsewhere                                                                                     |
| `styles/`                  | `main-mid.css` and `basic-chrome.css` are `@import` aggregators over split part files                                                          |

### Backend layout

| Path        | Responsibility                                                         |
| ----------- | ---------------------------------------------------------------------- |
| `process/`  | Journal, recovery, staging, commit/promote, `run_7z` / cancel / probe  |
| `platform/` | OS integration status, defaults commands, xdg-mime / macOS UTI helpers |
| `launch/`   | Open-path routing, extract window lifecycle, pending paths             |

Archive open routing (`launch/open_routing.rs`) decides from the file name and
the archive signature. A path opens as an archive only when its name is a known
archive name and the backend accepts it, so a `.docx`, `.xlsx`, `.jar` or
`.epub` goes to Compress. A lone archive with no command follows the
`archiveOpenAction` setting: `extract` (default) opens the quick extract window,
and `browse` opens the main window in Browse. Several archives handed off by the
OS in extract mode are started as batches; each archive goes to its own folder.

Within `process/`, large modules are split at stable seams (behavior unchanged):

| Root file / dir           | Submodules                                                                    |
| ------------------------- | ----------------------------------------------------------------------------- |
| `commands.rs`             | `commands/{argv,run,spawn}.rs`                                                |
| `commit/mod.rs`           | `{publish,archive_promote,staged_tree,extract_merge}.rs`                      |
| `commit/extract_merge.rs` | `extract_merge/{identity_log,move_plan,publish_records,replaced,rollback}.rs` |
| `journal.rs`              | `journal/{identity,cleanup_journal,pending}.rs`                               |
| `archive_snapshot.rs`     | `archive_snapshot/{copy,identity,motw,volumes}.rs`                            |
| `staging.rs`              | `staging/{slt,plan}.rs`                                                       |

Compress input preflight (`compress_preflight.rs`) runs inside the backend; there is no
`probe_compress_inputs` IPC command.

Public Tauri command paths stay `process::run_7z`, `platform::…`, `launch::…` via
re-exports from each crate module root.

- **Two workspaces**: Basic (guided, `basic/`) and Power (3-panel, `ui/`),
  toggled and persisted in settings.
- **Two windows**: the main window (`index.html` → `main.ts`) and a dedicated
  extract progress window (`extract.html` → `extract-window.ts`).
- `archive/` builds 7z arg lists and runs operations; `selective-extract.ts`
  holds the pure tree/selection model for the picker.
- `error-hints.ts` maps 7z failures to recovery hints; `toast.ts` shows
  non-blocking success/info notifications; blocking dialogs are reserved for
  errors needing acknowledgment.
- `settings-model.ts` validates persisted settings (including custom presets).

## Testing

- Frontend: Vitest + jsdom. Shared DOM fixture and Tauri mocks in
  `src/tests/setup-dom.ts`.
- Backend: `cargo test`; unit tests live beside each module.
- Sidecar integration: `src-tauri/tests/sidecar_roundtrip.rs` exercises create,
  list, test, extract, and encrypted-archive failure against bundled 7-Zip.
- CI runs tests and checks on Linux, Windows, and macOS; Clippy and dependency
  audits run as separate security gates. CI also validates updater fixtures and
  optionally fetches published `latest-*.json` manifests (read-only). Release
  binaries are built only by the intentionally destructive platform release
  scripts on isolated build VMs; never by CI.

### Archive extension allowlists

Supported formats are declared once in `archive-formats.json` at the repo root.
Each format lists its extensions, MIME type, magic-byte family, and which
layers include it on which platform. The manifest has 17 formats and 18 layers.
Its checker, `npm run check:archive-formats`, reads 33 source lists in TypeScript,
Rust, C++ (Win11 shell), Swift (Finder Sync), NSIS, the Tauri configs, and the
Linux desktop/metainfo files, on three platforms. Each list has a different
meaning (recognize, route, strip a folder suffix, create, register an OS
association). `npm run check:archive-formats` (part of `npm run lint`) parses every
copy and fails on any drift from the manifest. Intentional differences between
layers are recorded in the manifest's `asymmetries` array.

`.rar` is recognized and routed on every platform: the bundled `7zz` (macOS,
Linux) and `7z.exe` + `7z.dll` (Windows) both extract RAR. Zinnia never creates
RAR archives.

Base `src-tauri/tauri.conf.json` `bundle.fileAssociations` lists the same twelve
extensions as `tauri.windows.conf.json`, `tauri.macos.conf.json`, and
`tauri.linux.conf.json`: `.7z`, `.zip`, `.tar`, `.gz`, `.tgz`, `.bz2`, `.tbz2`,
`.xz`, `.txz`, `.zst`, `.tzst` and `.rar`. Compound `.tar.*` names are not
registered, and `.001` split volumes have no file association.

When adding a format, add it to `archive-formats.json` first, then run the
checker and update each copy it names.

### Removed or fail-closed legacy surfaces

- Settings save no longer writes or restores a `json.bak` sidecar; atomic rename
  replaces the file in place.
- Cleanup journals whose `format_version` is missing or below 1 are refused
  fail-closed (the on-disk journal is preserved). The app shows a recovery
  banner; finishing recovery on 0.6.2 or acknowledging the banner clears the
  marker.
- Cleanup journal format 2 is written only by an extraction that uses Replace.
  Format 1 is written by everything else. Format 3 marks an extraction that was
  undone, so that only its hidden files are left to delete. A reader refuses any
  journal whose format is higher than it knows, so a journal from a newer Zinnia is
  never guessed at.
- Format-version 1 cleanup journals must carry explicit `archive_phase`,
  `extract_phase`, and (for extractions) `extract_stage_placement`. Recovery
  refuses journals that omit those fields instead of inferring legacy heuristics.
- Child-process termination waits (7-Zip exit, pipe drain, password stdin
  transport) run on blocking pool threads via `spawn_blocking`, not on the async
  runtime worker that serves Tauri commands.
- The pending-stage registry (`pending-stages.json`) only accepts
  identity-bearing records; legacy plain path strings are ignored. It also takes over
  the journal of a finished or undone job whose files cannot be deleted yet
  (`process/recovery/settled.rs`), so such a job never blocks a start or another job.

Critical coverage gates in `scripts/test-all.js` cover `archive/`, `basic/`,
`power-helpers.ts`, `power-shortcuts.ts`, and other high-risk modules.
