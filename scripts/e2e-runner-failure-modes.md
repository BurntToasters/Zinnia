# E2E runner failure inventory

Failure cases considered before the process-capture changes:

- Changed frontend input, generated sidecar, Cargo environment, binary, commit, or fixture is attributed to the wrong E2E run or leaves a stale binary stamp valid.
- A build input changes during compilation or between final validation and stamp writing, yet the newly built binary is marked fresh.
- A hung command, nonzero archive build, successful command with a detached child, or WebDriver close failure leaves a resistant descendant alive.
- `test:all` stops `test:e2e` before its own timeout and bounded process cleanup can finish.
- The plan gets more suites, and the limit for the whole run, or the one of a CI job, ends a healthy run on a slow computer.
- Windows tree cleanup trusts taskkill success while descendants survive, cannot stop an active leader after an empty process snapshot, or allows PID reuse to target an unrelated process.
- Windows process identity capture finishes after a short-lived leader exits, and cleanup incorrectly turns an otherwise successful command into an intermittent failure.
- A Windows identity query never captures a still-running timed-out leader, so cleanup waits indefinitely instead of respecting its deadline.
- A Windows child or grandchild is first seen after the leader exits, or after its recorded parent PID has been reused, and is adopted or killed without live-parent ownership proof.
- A child seen while its parent is live exits before its own child can be safely observed; a grandchild appears after leader exit; or a child appears during cleanup after the last process snapshot.
- A process inventory read fails, an identity lacks a creation time, or a late process has an unresolved parent, but cleanup still reports the tree stopped.
- A successful E2E run omits durable suite logs, hashes, fixture manifest, binary, source, or commit evidence; a failed run omits its result artifact.
- The E2E result artifact reports a successful run without recording that Windows process cleanup was unproven.
- A missing fixture or suite log prevents even a failed proof from persisting, or backend startup errors are omitted from the artifact.
- A changed npm 12 release is selected by the Flatpak workflow as calendar time advances.
- An unrelated local Tauri app owns port 4445; reservation reports port zero, leaves a probe socket open, or selects an unavailable port.
- Another process takes a released WebDriver port, or the runner releases its reservation before the one-use app launcher consumes it.
- A Linux quality-gate E2E proof is not uploaded after a later step fails.
- Archive benchmark checkout, toolchain, npm, or preparation failure lacks a diagnostic artifact; hard Actions cancellation prevents the always-run diagnostic step.
- A successful Windows command exits before its leader PID and creation time are captured; the runner warns and reports success with cleanup unproven.
- Windows cleanup targets a reused PID, reports verified after an inventory/identity failure, or misses a short-lived parent whose detached grandchild survives.
- A fenced Windows launch starts the real command before the exact wrapper identity is captured, accepts the wrong/duplicate handshake, or waits forever after an identity/handshake failure.
- The Windows launch fence changes command arguments, environment, working directory, stdout/stderr, exit status, or signal forwarding; its temporary launcher/payload is left behind.
- A Windows success artifact has no verified process-cleanup record, CI accepts it, or archive benchmark freshness is stamped after unproven build cleanup.
- A fast Windows command detaches a grandchild; runner claims verified while the grandchild remains and the test profile cannot be removed.

- On Windows, the E2E source digest walks `src-tauri\binaries` because the ignored path uses `/` while `path.join` uses `\`.
- Artifact tests that do not pass a platform inherit the host platform, so Windows hosts fail on fail-closed cleanup policy rather than the evidence under test.
- An artifact that fails for both changed evidence and unproven Windows cleanup reports only the cleanup reason.
- `cargo test` without the `e2e` feature rewrites the tracked `acl-manifests.json` and dirties the working tree.
- Windows-only runner tests never run in CI because `test:e2e-runner` runs only on Linux.
- The archive WDIO timeout test never starts Windows identity capture, so cleanup refuses to kill and the test fails on Windows hosts.

Windows spawn clock skew (`e2e/helpers/archive-benchmark.js`):

- A Windows leader's kernel creation time can be later than the `Date.now()` observation taken when the spawn event fires. The strict `createdAtMs <= spawnObservedAt` check then rejects the row forever, `captureWindowsProcessIdentity` never settles, and cleanup fails closed with "leader identity ... was not captured".
- The fix keeps the strict accept path unchanged and adds a second path bounded to `WINDOWS_SPAWN_CLOCK_SKEW_MS` (2000 ms). It accepts only a creation time at most that far after the observation, with a row parent PID equal to `options.parentPid ?? process.pid`, and only while the leader did not exit during the scan.
- Each child state keeps the last rejected created string, parsed time, spawn observation, delta, and parent PID. `windowsProcessCaptureFailure` appends them to the "leader identity ... was not captured" reason so CI names the observed skew instead of only reporting a missing identity.

Windows Job Object confinement failure cases considered before the change:

- The fenced wrapper exits, or its PID is reused, between identity capture and job assignment, and an unrelated process is assigned to the job.
- The job helper cannot start, cannot compile its native bindings, or cannot assign the wrapper, but the command still starts without confinement.
- Nested jobs are not supported, or the wrapper is already in a job that rejects nesting, and assignment silently fails.
- A descendant uses detached or breakaway creation flags and leaves the job.
- The job helper exits or the runner crashes while the command runs, and the command tree is left alive.
- Job termination returns but processes remain because the kill is pending or denied, yet cleanup reports verified.
- The job helper stops responding during termination, and cleanup waits past its deadline.
- Job confinement replaces snapshot cleanup even when the job was never assigned, so simulated capture failures report verified.
- Disposing a fenced launch leaves its job helper process running.

Windows fenced commands run inside a kernel Job Object. A PowerShell helper creates the job with kill-on-close and no breakaway permission. It assigns the fenced wrapper only after it opens the wrapper by PID and matches the captured creation time, and only then does the wrapper start the real command. Cleanup terminates the job and reports verified only when the job's active process count reaches zero. If the job cannot be assigned, the command does not start. When no job is assigned, cleanup falls back to the PID plus creation-time snapshot path, which stays fail-closed.

## Local spec filter

Failure cases considered before `--only` / `ZINNIA_E2E_ONLY`:

- A filtered run writes `status: "passed"` and is accepted as release or CI proof.
- `npm run test:all` forwards the filter or runs fewer E2E suites while still recording full proof.
- An unknown spec name runs nothing and still exits zero or writes a passing artifact.
- The filter skips build, profile setup, fixture preparation, or teardown that the selected spec still needs.
- Selecting only `crash-recovery` or a recovery phase without the matching crash launch leaves the profile without the expected transaction state.
- Spec files under `e2e/specs/` that are not part of the recovery plan (for example `archive-io-benchmark`) cannot be selected; only names listed in the unknown-spec error are valid.

## 0.7.0 audit follow-up E2E

Failure cases considered before the runner selection fixes and the new specs:

Runner selection (`scripts/test-e2e.js`):

- `--only crash-recovery` or a single case token runs the restart launch without its crash launch. The relaunch finds no transaction state, so the recovery spec would only check an empty profile and can pass vacuously. Each recovery selection must also run its crash launch, and `crash-recovery` must fail if the crash marker or journal is missing.
- `resolveE2eOnlySelection(tokens, root)` reads the repo plan instead of the plan under `root`. A fixture root with a different plan would accept names the root does not list, or reject names it does. The selection must read `root/e2e/recovery-plan.json`.
- `ZINNIA_E2E_PAUSE_AT` inherited from a developer shell pauses every extraction in every spec and turns unrelated runs into timing tests. Each launch must blank it, as it does for `ZINNIA_E2E_CRASH_AT`.
- A pause marker left by an earlier launch satisfies the spec's wait before the pause starts, so Cancel lands after the window and the spec passes without racing. Each cancel-race profile must start with no marker, and the spec must check the marker content equals its point.
- A new spec missing from `scenarioSpecs` or from `suiteCount` is silently skipped on a full run, or fails only at the end. `suiteCount` must match the plan on every full run.
- A new name with no envOverrides runs without `ZINNIA_E2E_PAUSE_AT`, so Cancel never lands inside the pause window. The spec must fail on the marker wait, not pass.

`pending-registry.spec.js`:

- The app ignores a seeded `pending-stages.json` at startup. No corrupt copy appears, so the spec must fail on its wait for the copy, not pass.
- The app preserves the bytes but leaves the unreadable registry in place. The spec must fail on the registry-absent check.
- A second corrupt copy is created by a later read in the same session. The spec must fail on the count check after the extract.
- The preserved copy is re-serialized or truncated. The spec must fail on the SHA-256 comparison with the seeded bytes.
- The copy is written to a different directory than the cache dir the seed used. The spec must fail on its cache-dir glob.
- The leaked stage directory is deleted, or its `staged.txt` changes. The spec must fail on the tree-manifest comparison.
- The normal Power extract after startup is blocked or writes no payload. The spec must fail on the payload wait and the content check.
- The normal extract leaves a new `.zinnia-extract-*` behind. The spec must fail on the exact leftover list, which must contain only the leaked stage.
- A relaunch on the same profile adds a copy. The runner runs one launch per scenario spec, so this is not detected. Only a stability check within the session is run; this limitation is recorded in the spec evidence.
- The spec passes vacuously if the seed helper writes nothing. The app consumes the registry at startup, before any spec hook runs, so the spec cannot check the seed pre-launch. The preserved copy must match the recorded seed digest, which fails if nothing was seeded.

`cancel-race.spec.js` and `cancel-race-compound.spec.js`:

- The pause point is never reached, for example a misnamed point or an archive that skips the member listing. The marker wait must time out and fail the spec.
- The Cancel click lands after the pause ends, so the cancel did not race the operation. The spec must fail when the click is not inside the pause window, as recorded from the marker time.
- The app ignores a cancel issued during the pause and completes. The spec must fail on the `Extraction complete.` toast or on the payload being present.
- The app reports `Cancelled` while a 7-Zip process keeps running. The spec must fail on the 7-Zip process check after cancel. A live 7-Zip process at the pause is recorded only, because the member listing can exit before the pause ends.
- A cancelled run leaves a destination, a `.zinnia-*` stage, or a journal behind. The spec must fail on those absence checks.
- The operation outlives pause plus 15 seconds. The spec must fail on the bounded idle wait and record the timing.
- The UI shows `Cancelled` but the Power button stays disabled. The spec must fail on the idle wait, not accept the status alone.
- A second normal extract after the cancel fails or writes a different payload. The spec must fail on the payload check.
- The compound fixture is missing from `zips/`. The helper must throw before launch rather than run without the fixture.
- The compound case is treated as plain gzip and never reaches `compound-tar-spawned`. The marker wait must fail.

## Keep-going mode (`ZINNIA_E2E_KEEP_GOING=1`)

Hosted CI stopped at the first failed suite, so about a third of the suites never ran. Failure cases considered before the opt-in keep-going mode:

Mode switch:

- A value other than exactly `1` (`true`, `yes`, `0`, empty, ` 1`) turns the mode on, or the mode changes output, `result.json`, or the first-failure stop when it is off.
- A keep-going run where everything passes writes extra fields or different output than a normal run.

What counts as a suite failure:

- A harness error (build error, preflight, missing tool such as a missing `npx`, WebDriver port reservation, handoff or configuration error, fixture or manifest change) is recorded as a failed suite and the run goes on against a broken harness.
- A launch whose process tree cleanup could not be verified is recorded as a suite failure, so the next suite starts while the old app or driver may still be alive.
- A suite that exits non-zero, times out, or finds its WebDriver port claimed by another driver is treated as a harness error and stops the whole run.
- An interrupt or termination (SIGINT, SIGTERM, SIGHUP, exit 130 or 143) is recorded as a suite failure, so the run continues after the operator or the CI runner asked it to stop.

Limits:

- A slow suite on Windows ARM, for example `written-to-disk` at about 24 minutes, is stopped at the one-suite limit of 20 minutes although it still makes progress, so CI is red on every run.
- The limit for one suite and the limit for the whole run are computed from different values, so the whole-run limit does not cover the suite limit it has to contain.
- The whole-run limit is raised for Windows but the suite limit is not, or the other way round, so the two limits disagree on one platform.
- `ZINNIA_E2E_SUITE_TIMEOUT_MS` stops overriding the suite limit, or a value that is not a positive integer is taken as the limit.
- The raised Windows limit pushes the whole-run limit past the 300-minute CI job limit, so a healthy run is ended by the job.

Reason of a failed suite:

- A failed suite is recorded by name only, and its reason (for example "timed out after 1200000ms") is neither printed nor stored, so a timeout looks like an exit failure.
- The reason of a failed suite is missing from the keep-going output, or from `result.json`.
- The reason of one suite is stored with another suite, for example the entry of a later suite or a shared variable.
- The reason is stored for the scenario suites but not for the shared-profile suites (`main`, `extract-window`, `extract-window-encrypted`, `exfat-extract`), or the other way round.
- The reason is stored in the suite entry, but `writeE2eArtifact` rebuilds the suite list without it, so it never reaches `result.json`.
- A reason that spans several lines prints as several lines, so the line that names the suite cannot be found.
- A run where everything passes prints a keep-going line, or writes a reason field into any suite entry.
- An error without a usable message (for example an empty message) breaks the recording, so the remaining suites and `result.json` are lost. The reason must then be `String(error)`.

Skipping and bookkeeping:

- A crash launch fails but its recovery launch still runs, finds no transaction state, and passes vacuously.
- A crash launch fails and its recovery suite is neither run nor reported, so the final list hides it.
- The start after a crash does not stop at its second crash point (`crashAgainAt`), and the whole run ends there, so the crash cases after it never run. It has to count as the failed recovery launch of its own case.
- That start runs without the folders of a test profile, and the app reads and writes the data of the person who runs the tests.
- A failed suite is reported twice (retries, or crash and recovery), or a startup-only crash launch retry is recorded as a failure before its attempts are used up.
- A failed suite skips the per-suite cleanup, so the next suite sees a leftover profile directory, app or driver process, held port, or stage folder.
- A failure in the shared main profile suites (`main`, `extract-window`) leaves app state that the next suite reads.
- Recording a failure aborts the loop or the artifact write, so the remaining suites or `result.json` are lost.

Result:

- The run exits zero, or the summary omits a failed or not-run suite name.
- The suite count check (`suites.length` against `suiteCount`) throws and hides the failed list, or it is relaxed so that a missing suite passes.
- A failed run with a failed suite is written as `passed` or `partial`, or an existing `result.json` field is renamed, removed, or changes meaning.
- A harness error after some failures drops the failed names collected so far.
- CI sets the variable on a step other than the unpackaged GUI E2E step or the quality-gate step that runs E2E, or a longer keep-going run outlives the step or job timeout.

## Session bus of a Linux run without a desktop

On GitHub's Linux runner every suite waited 32 seconds before it began, and only 2 in a container without a portal. The window library `tao` asks the desktop portal for the light or dark theme six times while the app starts, and waits up to 5 seconds for each answer. The runner has a portal but no desktop, so it never answers. A run that makes its own display therefore gets its own session bus without any services. Failure cases considered before that:

- A service of the machine is still started through the new bus, and the app waits as before. A request to the portal has to fail at once.
- The run has a display, and its bus is taken away from it although a desktop is there to answer.
- `dbus-run-session` is not installed, and the run does not start at all. It has to go on with the bus that it has.
- The exit code of the run is lost, so a failed run looks like a good one.
- The bus outlives the run.

## E2E output buffer (`scripts/test-all.js`)

The full gate stopped at E2E with `spawnSync npm ENOBUFS` because `runCommand` inherited Node's 1 MiB `spawnSync` `maxBuffer` while the E2E command pipes 92 suites. Failure cases considered before the bounded buffer:

- E2E output passes 1 MiB, `spawnSync` fails with ENOBUFS, and a gate whose suites passed is reported as an E2E failure.
- The buffer is raised globally, so unrelated commands accept far more output and use more memory per run.
- The E2E buffer is unbounded, or so large that a chatty run can exhaust runner memory.
- The 64 MiB bound is replaced with a retry that discards the first failure, a streamed capture that changes the output tail, or a parser change that hides the failing suite.
- Raising the bound changes the E2E timeout, signal handling, exit status, failure tail, or proof recording.
- A run still exceeding 64 MiB fails silently or as a harness error instead of reporting ENOBUFS for the E2E command.
