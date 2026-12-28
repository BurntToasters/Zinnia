# 0.7.0 stable final audit failure inventory

Failure cases recorded before the code changes that follow the final 0.7.0
audit of beta 6.

## Test harness on Windows

H1. The journal records a stage under a verbatim long path
(`\\?\C:\Users\runneradmin\...`), while the temp root is a short path
(`C:\Users\RUNNER~1\...`). A lexical containment check rejects a valid stage, so
the runner stops and every later suite is skipped.
H2. A looser comparison accepts a stage outside the isolated profile, and a
fixture then renames or deletes something it does not own.
H3. Resolving the stage path follows a link that the check must reject. The link
check must run on the recorded path before it is resolved.
H4. A path that does not exist yet falls back to a lexical form and never
matches a resolved one.
H5. A process that has just been stopped still holds its working folder, so the
folder delete fails with EPERM and a passing test is reported as failed.
H6. On every platform, teardown asks the app to exit 50 ms later. When the app is
slow to answer, it exits first, the request loses its connection, and a passing
suite is reported as failed. The full run then stops.
H7. Ignoring that lost connection everywhere hides an app that crashed at the end
of a suite. Only the exit request itself may lose it. The check before it must
still fail.

## Extraction recovery with a file Zinnia never published

R1. Zinnia stops while merging into an existing folder. Before the next start a
file appears at a name the job had not reached. Recovery refuses, offers no
Accept, and blocks every extract and compress job.
R2. The same with Replace, where the user edits an original that the job had not
moved aside yet.
R3. The relaxed rule deletes or renames the user's file.
R4. The relaxed rule hides a real loss: a publish temp with content is present,
or a backup exists without a publish identity while something has the final name.
The message must name both files.
R5. Records after the unreached one are not rolled back, so files that Zinnia
did publish stay in the destination.
R6. The stage or the journal is left behind after a recovery that succeeded.

## Archive create recovery with a file Zinnia never published

C1. Zinnia stops while writing a new archive. The user creates an archive with
the same name before the next start. Recovery refuses and blocks every job.
C2. The archive name appears during the run, the promotion refuses to overwrite
it, and the cleanup then fails on the same file.
C3. The relaxed rule leaves a half-published archive in place while its original
is still waiting in a backup. The message must name the backup.
C4. The relaxed rule deletes the user's archive.

## AppleDouble sidecars

S1. Retracting `report.txt` deletes the user's own `._report.txt` on a volume
where the system does not create such files.
S2. On macOS FAT and exFAT volumes the sidecar that the system created for a
published file is left behind and blocks the removal of an empty folder.
S3. The volume check itself fails. The sidecar must then be kept, not deleted.
S4. Sidecars of Zinnia's own quarantine names are left behind.

## Basic workspace

B1. Basic returns to its Extract or Compress view while the mode is still the
last Power tab. Extract then shows a running job that does not exist, and Cancel
does nothing.
B2. Restoring the mode writes the working context to disk on every switch.
B3. Restoring the mode clears a Browse listing that Power still shows.
B4. Home has no mode, so returning to Home must not change it.
B5. The mode changes while a job runs and the wrong Cancel control is shown.

## Convert

V1. Cancel stays disabled while the archive is recompressed, because the extract
phase disabled it for its final step.
V2. Cancel is enabled again after a cancel request and a second request is sent.
V3. Cancel during recompression leaves a partial destination archive.

## Large extractions

L1. One output line per member fills the 10 MiB cap. The run is then treated as
incomplete: skipped links roll back the extraction, and warnings are lost.
L2. The filter drops a warning, an error or the summary.
L3. A member line is split between two chunks, and half of it is kept or the
next line is dropped.
L4. Progress text is glued before the member line with `\r` or backspaces, so
the line is not recognised.
L5. A member name that contains a warning text is kept and read as a report.
L6. Progress updates lose the current file name because they read filtered text.
L7. The filter changes the output of commands other than extract.
L8. A line without a newline grows without a limit.

## Linux packages

P1. The release still builds DEB or RPM, or the signing step fails because they
are missing.
P2. An installed DEB or RPM copy of 0.6.6 finds no entry for its package, falls
back to the generic Linux entry, downloads the AppImage and fails to install it
on every start.
P3. An AppImage copy of 0.6.6 finds no entry after the generic one is removed.
P4. The live feed check rejects today's feed, which still has the DEB and RPM
entries, so CI fails until the stable release is published.
P5. A later beta feed is refused because the DEB and RPM manifests are missing.
P6. The desktop template that AppImage shares with DEB is removed.

## Linux default app

D1. Zinnia sets a desktop file name that is not installed, so the default does
not change and the result says it failed.
D2. An AppImage without desktop integration has no desktop file. The action must
be unavailable and say where to change the setting.
D3. A default that the desktop set to `Zinnia.desktop` is shown as another app.
D4. Another application's file with a similar name is accepted as Zinnia.
D5. `XDG_DATA_HOME` or `XDG_DATA_DIRS` is unset, empty or relative.

## Flatpak tray

F1. Keep-warm builds a tray icon, the indicator library is missing, and the
loader panics and ends the app.
F2. Without a tray the app stays resident with no way to open or quit it.

## Benchmark baseline for a stable version on `next-*`

v0.7.0 goes from `next-0.7.0` to `main` with its stable version already set. The
promotion benchmark accepted only a beta version, so its job, and with it
`ci-gate`, failed.

T1. A stable version finds no beta tag. The job must fail, not skip the
comparison or compare with something else.
T2. Tags are sorted as text, so beta 9 wins over beta 10.
T3. A tag of another version or another form is chosen, such as
`v0.7.1-beta.1`, `v10.7.0-beta.1`, `v0.7.0-beta.6-test` or `v0.7.0`.
T4. A beta version is compared with a newer beta instead of its own tag.
T5. A version that is neither stable nor beta, such as `0.7.0-rc.1`, is accepted.

## Structural check of staging inside the destination

Beta 6 changed how `run.rs` refuses links when the stage is inside the
destination. The refusal is intact, but `bench/archive-io/structural-check.mjs`
still looked for the old form and failed. The hosted run did not show it,
because an earlier step failed and this step was skipped. The check must accept
the new form and still fail in each of these cases.

G1. The link refusal is removed or never true.
G2. A missing manifest is accepted as proof that there are no links.
G3. A refusal only reports a message and does not stop the job.
G4. The stage is no longer recognized as inside the destination.
G5. The stage moves inside the destination for an archive with links.
G6. The stage moves inside the destination before the refusal runs.

## Coverage

| Area             | Proof                                                                                                                                                       |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| H1 to H4         | Every crash case on the hosted Windows jobs. The checks cannot run on macOS.                                                                                |
| H5               | `scripts/e2e-runner-reliability.test.mjs` on Windows.                                                                                                       |
| H6, H7           | `e2e/wdio.conf.js` runs in every suite, so the full E2E run covers it.                                                                                      |
| R1, R3, R5, R6   | Crash case `extract-mid-batch-user-file`.                                                                                                                   |
| R2               | Crash case `extract-replace-mid-batch-user-edit`.                                                                                                           |
| R4               | Rust tests `recovery_replace_missing_identity_with_present_target_is_a_conflict` and `recovery_replace_missing_pair_with_foreign_temp_restores_the_old_file`. |
| C1, C4           | Crash cases `create-after-journal-user-archive` and `create-before-promote-user-archive`.                                                                   |
| C3               | Existing Rust test `archive_journal_rollback_preserves_published_volume_without_identity`, unchanged.                                                       |
| S1               | Crash case `extract-mid-promotion-user-sidecar`.                                                                                                            |
| S2, S3           | Review. macOS reports `exfat` for a mounted exFAT image, which the check expects.                                                                           |
| B1               | `specs/stable-final-app.spec.js`, Basic Extract and Compress after another Power tab.                                                                       |
| V1, V3           | `specs/stable-final-app.spec.js`, cancel while recompressing.                                                                                               |
| L1, L3, L4       | `specs/stable-final-app.spec.js`, 110,000 members whose lines exceed the cap, plus one escaping link.                                                       |
| P1, P2, P5       | `scripts/e2e-release-dry-run.mjs`: complete draft without DEB or RPM, and Linux feeds that hold only the AppImage entry.                                    |
| P3               | The published 0.6.6 and beta 6 AppImages carry the AppImage marker, so they ask for that entry. Confirm the update on a VM.                                 |
| P4               | `npm run validate:updater:live` against the current feed.                                                                                                   |
| D1 to D5, F1, F2 | Compile and lint on Linux in CI. The behavior needs the packaged checks in `docs/QA-CONTEXT-MENUS.md`.                                                      |
| T1 to T5         | `scripts/archive-io-workflow.test.mjs`, baseline test, and a run of the resolver against the real tags.                                                     |
| G1 to G6         | One deliberate break per case in a copy of the sources. The check failed each time and passes on the real sources.                                          |

C2 is covered by the same rule as C1: the destination check runs before an
identity is recorded. A file that appears after that check and before the
publish still stops the recovery, because the recorded identity does not match.
The user is asked, and every file stays.
