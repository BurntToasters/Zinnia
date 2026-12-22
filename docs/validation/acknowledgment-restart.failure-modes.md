# Acknowledgment restart failure inventory

This inventory was written before the permanent GUI crash-restart E2E
regression. It covers the real GUI flow and the E2E harness that proves it.

Context: an interrupted Create over an existing archive moves the original
archive volume to a `.zinnia-archive-<32hex>.backup-0` sibling and records its
identity in both the active recovery journal and the pending-stage registry.
When the active journal becomes unreadable, accepting the marker clears the
journal without being able to identify or unregister the transaction's stage.
The next launch runs startup orphan cleanup with only the pending registry
record available. The rule this regression checks: accepting an unreadable
journal must clear only the marker, and the following startup orphan sweep must
preserve the pending record, the transaction stage, and the original archive
backup bytes because a pending record proves identity, never transaction
disposition.

## Failure cases

1. A-F1: The unreadable journal is not reported as acknowledgeable in the real
   GUI. Startup recovery must return a non-null failure with the serialized kind
   this build uses for an acknowledgeable parse failure (`RecoveryKind::Ambiguous`
   in `src-tauri/src/process/recovery.rs`, serialized as `ambiguous`),
   `canAcknowledge: true`, and the "Could not parse recovery journal" message.
   The banner must be visible with the Accept button shown and the same message.
2. A-F2: The fixture corrupts the wrong file, a file outside the isolated
   temporary profile, or more than the active journal (for example the pending
   registry, backup, stage, or destination). It must resolve the known
   `active-transaction.json` path for the profile, check the destination and
   journal with `lstat` before resolving real paths, require the journal to be a
   regular single-link file before overwriting it, and verify that only that
   journal's bytes changed; case files and the pending registry must be
   byte-identical before and after corruption.
3. A-F3: The fixture does not prove the backup holds the original archive from
   the pre-crash manifest. It must read the recorded pre-state manifest, find
   the original archive output entry, verify its size and SHA-256, and match
   them against the regular non-link backup derived from the journal's generated
   `.zinnia-archive-<32hex>` stage inside the isolated case/work tree.
   The journal must be a valid in-progress Create-over-existing transaction with
   matching destination and stage placement before it is made unparseable.
4. A-F4: Accept changes or removes user or transaction files. Clicking Accept
   (after answering the GUI confirmation) must remove only the journal marker,
   report that the unreadable journal was accepted and cleared, hide the Accept
   button, and leave the backup path and original bytes, the transaction stage,
   the case tree, and the pending-stage registry unchanged.
5. A-F5: The third launch in the same profile deletes the original backup
   during startup orphan cleanup. Because acknowledgment left the unreadable
   journal's pending record in place, the orphan sweep must preserve the
   backup-bearing record, the transaction stage, and the original backup path
   and SHA-256, and must complete before the startup recovery status resolves
   null.
6. A-F6: The third launch runs on a new profile, skips startup status, or
   reuses the acknowledgment launch. The runner must launch the same profile a
   third time through the existing recovery scenario runner and recovery spec,
   mark the launch phase, wait for `get_startup_recovery_status` after the app
   shell exists, and write distinct evidence showing no marker and the preserved
   backup path and hash.
7. A-F7: Suite accounting treats the new case as a two-launch pair, or
   hardcodes counts. `expectedRecoverySuiteCount` must derive the three-launch
   exception from the plan case, and `e2e/recovery-plan.json` must declare the
   matching total (109: two base suites, 22 existing cases at two suites, the new
   case at three suites, and 60 scenario specs). No other case changes shape.
8. A-F8: `--only`, keep-going, and retry accounting drift. Selecting the new
   case by id must run its crash, recovery, and orphan-sweep launches on one
   profile; selecting crash injection only must skip recovery and fixture
   changes; a failed crash launch under keep-going must record both the recovery
   and orphan-sweep suites as not run; a failed recovery launch must record the
   orphan-sweep suite as not run; a failed orphan-sweep launch must be recorded
   as a failed recovery-spec suite. Startup-only crash retries keep the existing
   three-attempt fresh-profile rule and are not recorded as suites until the
   final attempt.
9. A-F9: Evidence cannot be verified after the run. Each phase must write its
   own evidence record: the crash record, the verified fixture corruption, the
   acknowledgeable startup observation, the accepted marker result, and the
   orphan-sweep restart result. Records must carry the startup failure kind,
   marker presence/hash, pre-manifest and backup hashes, backup paths, stage
   identity/placement checks, pending registry state, and preserved manifests.
10. A-F10: The regression masks unrelated recovery behavior. Existing crash
    cases, readable/older/newer acknowledgment flows, extract conflicts, and
    unconditional rollback cases must keep their current expectations;
    production code stays unchanged.

## Planned checks (written before the E2E change)

- `e2e/recovery-plan.json`: add `create-unreadable-acknowledged` (Create,
  existing output, mid-promotion crash, journal corruption fixture, orphan-sweep
  restart) and set `suiteCount` to 109 via the derived plan count.
- `e2e/helpers/recovery-harness.js`: derive the per-case launch count for
  `expectedRecoverySuiteCount`, and add a fixture that verifies the in-progress
  journal, transaction stage, pre-manifest original hash, and pending record,
  then corrupts only the known journal inside the temporary profile.
- `scripts/test-e2e.js`: apply the fixture between the crash and recovery
  launches, run the third recovery-spec launch on the same profile after
  recovery, preserve `--only` and keep-going suite/not-run accounting, and keep
  the existing crash startup retry rule.
- `e2e/specs/crash-recovery.spec.js`: handle the unreadable-acknowledged
  recovery launch, assert the expected serialized kind and banner action, click
  Accept and verify only the marker is gone while the backup bytes remain; then
  handle the orphan-sweep restart launch and verify the startup status, absent
  marker, preserved backup path/hash, stage, and pending record with evidence.
- Central validation: full `npm run test:e2e` and the CI strict suite-count
  verifier, plus `--only` runs for the new case and keep-going accounting tests.
