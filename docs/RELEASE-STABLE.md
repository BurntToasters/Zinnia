# Stable release runbook

This runbook covers the final transition from an accepted beta to its stable
release. In commands below, replace `X.Y.Z` with the stable version and `N`
with the accepted beta number. Do not use it to bypass a failed candidate or
`main` gate. Run these commands from the canonical repository. Uncommitted
files do not block quality-gate proof recording or release scripts, and dirty
working trees remain intentionally eligible. The proof binds the tested
working tree through `sourceSha256`, which covers tracked files and untracked
non-ignored files, including additions, edits, and tracked deletions, while
excluding generated Tauri schema paths and the proof and session files
themselves. It also checks the commit, lockfiles, environment, and completion
time; any later edit to a covered path invalidates the proof. Flatpak source
export continues to use `git archive HEAD`, so only committed `HEAD` is
exported and local edits and untracked files are excluded from that bundle.
The legacy `--require-clean-proof` flag requires proof recording, without a
clean-working-tree requirement.

## 1. One-time beta-tag enforcement

The `main` branch requires the `ci-gate` status check (strict; administrators
are exempt). The `beta` branch has no branch protection, so it is mutable and
may be deleted and recreated. Pull request review,
hosted CI, and promotion policy checks are mandatory release-process gates that
operators must verify; GitHub does not enforce them through branch rules. With
a GitHub CLI account that has repository administration permission, you can
install the beta-tag ruleset. It is optional for now: neither
`release:preflight` nor the `release-policy` check requires it.

```sh
npm run repo:protect-beta-tags
```

First land the trusted `.github/workflows/release-policy.yml` and
`scripts/release-promotion-policy.mjs` on `main` through a separately reviewed
policy bootstrap. The workflow runs from the PR base, so adding it only to a
candidate branch cannot enforce that candidate; requiring its check before it
exists on `main` would block every PR. After bootstrap, operators must verify
the hosted `ci-gate` and `release-policy` checks before merging a promotion PR.
`ci-gate` aggregates CI proof; `release-policy` reads PR commits as Git data
from base-owned code and never executes PR code. CI remains limited to tests,
audits, validation, and unsigned compile smoke; release building, signing, and
publishing stay on manually operated release VMs.

`release-policy.yml` grants only `contents: read`, `pull-requests: read`,
`actions: read`, and `checks: write`. Before checkout it creates a
`release-policy` check run with `GITHUB_TOKEN` on the event's exact PR head
SHA. It checks out only the base SHA and reads the candidate as Git data. Before
success, it reads the current PR label history and actor permission, requires
the latest event for the exact accepted-beta label to be an application by a
currently verified repository maintainer or admin, verifies the matching tag
has a published non-draft prerelease, and requires the latest trusted GitHub
Actions push run of `.github/workflows/ci.yml` on `refs/heads/beta` for that
exact beta SHA to have succeeded. Its `ci-gate` must belong to that run's check
suite and use the GitHub Actions app. It repeats the PR, label, release, and CI
reads and rejects changes between the two snapshots, then resolves the beta tag
again immediately before completing the same check as success or failure.
Missing API evidence or a missing/failed policy check blocks promotion. The
beta-tag ruleset is not checked for now.

For a public repository, verify the repository or organization Actions event
policy explicitly permits this restricted `pull_request_target` workflow;
GitHub's default public-repository policy will block that event when enforced.
Because `beta` has no branch protection and `main` requires only the `ci-gate`
status check, operators must require the appropriate PR reviews and checks
before merging. `release:preflight` no longer
checks hosted CI status. Operators must confirm a successful hosted push
`ci-gate` on the exact `main` (stable) or `beta` (beta) HEAD before releasing,
including when a direct push bypasses the normal review flow.

The command creates an active repository ruleset named `Immutable beta release
tags`. It targets only `refs/tags/v*-beta.*`, blocks updates and deletions, and
has no bypass actors. It still permits creating a new beta tag. This ruleset
protects tags only; it does not protect either branch, so `beta` remains
deletable and recreatable. The ruleset is optional for now; without it, beta
tags can be moved or deleted, so do not rewrite a published beta tag.

## 2. Freeze and prove the stable candidate

The only stable candidate source branch is `next-X.Y.Z`, promoted directly to
`main`; promotion CI enforces this source/target pairing. Operators must review
the PR and verify all required checks because branch rules do not enforce them.
The published `beta` branch is not an intermediate merge target and does not
need to contain post-beta test-only fixes.

The production source must remain the accepted beta source users tested.
Review every post-beta difference and prove that any accepted difference is
limited to tests or documentation and cannot enter release binaries. No
production, packaging, updater, installer, build, or release-toolchain path may
change without another beta. Any such change requires a fresh beta, repeated
beta smoke testing, and a full new burn-in period before stable promotion. Only
the owner can approve an exception, for one release, and only when it is recorded
in `docs/RELEASE-EXCEPTIONS.md` with the gate that replaces the burn-in. Then
run the complete gate, including E2E:

```sh
git fetch --tags origin
git rev-parse --verify "refs/tags/vX.Y.Z-beta.N^{commit}"
git switch next-X.Y.Z
git pull --ff-only origin next-X.Y.Z
git diff --name-status vX.Y.Z-beta.N..HEAD
git diff --check vX.Y.Z-beta.N..HEAD
npm ci --ignore-scripts
npm run workspace:bootstrap
npm run test:all -- --require-clean-proof
```

Confirm that the displayed beta-tag commit is the exact published beta source
users tested. Use this tag as the comparison baseline; do not substitute the
mutable `origin/beta` branch tip.

After beta smoke testing and burn-in, a maintainer must create and apply one
acceptance label for the exact beta tag, with its peeled commit SHA recorded in
the label description. Do this only for the beta actually accepted for stable:

```sh
TAG_SHA=$(git rev-parse "refs/tags/vX.Y.Z-beta.N^{commit}")
gh label create "accepted-beta:vX.Y.Z-beta.N" --color 0E8A16 --description "sha=$TAG_SHA"
gh pr edit PR_NUMBER --add-label "accepted-beta:vX.Y.Z-beta.N"
```

Do not begin promotion until burn-in is complete on the exact published
accepted beta SHA and the latest trusted push run of
`.github/workflows/ci.yml` on `refs/heads/beta` for that same SHA has a green
`ci-gate`. Keep the tag immutable after acceptance, whether or not the optional
ruleset is installed. The trusted policy requires exactly one `accepted-beta:`
label on the promotion PR, an exact branch/version/tag
match, the tag at the SHA in that label description, a published non-draft beta
prerelease for that tag, and a successful trusted hosted `ci-gate` on that exact
beta SHA from the successful push run of `.github/workflows/ci.yml` on
`refs/heads/beta`, with `ci-gate` bound to that run's check suite and GitHub
Actions app. It reads the PR issue-event history to identify who applied the
current label and checks that account's current repository role is maintainer
or admin; it repeats the evidence reads, resolves the tag once more, then
publishes success. It also requires no changes from the accepted beta tree
except added or modified
documentation and test files on a strict allowlist. A merge commit ancestry
relationship is not required; comparison is between the two trees. A
production, packaging, dependency, workflow, or release-tooling change requires
another published and accepted beta. The base-owned policy re-resolves the
remote tag before it reports success; it does not require the optional beta-tag
ruleset. The acceptance label does not replace the independent required PR
approval. Verify the label and SHA in the PR's audit trail before merge.

Do not run `release:preflight` on `next-X.Y.Z`; it deliberately accepts only an
actual release branch (`beta` for beta versions and `main` for stable versions).
Open the promotion pull request from `next-X.Y.Z` directly to `main`. The
trusted `release-policy` check and every required CI check and GitHub Actions
proof job must be green on the exact promotion PR head before merge. A missing,
stale or failed `ci-gate` or `release-policy`, incomplete burn-in, or evidence
from a different SHA blocks promotion, and no stable bypass exists. Do not treat
a platform-local release build as a replacement for cross-platform CI. If the
production-tree comparison above finds a runtime change, stop: that runtime
must be beta-tested before stable promotion. Require all six platform-specific `archive-io-promotion-*`
release-scale benchmark artifacts for that exact PR head. Each artifact must
identify the PR head as candidate and the commit resolved from
`vX.Y.Z-beta.N` as baseline. Review every platform report against that accepted
beta baseline and record an explicit disposition in the PR for every target
miss and measured regression. Benchmark timings remain report-only, so a green
check alone does not resolve those findings.

If the accepted beta still needs to be published, use the normal beta release
flow first and complete beta smoke testing before the stable version change.

## 3. Promote the tested source to main

Merge the exact accepted `next-X.Y.Z` pull-request head into `main` through the
normal GitHub review flow after an operator verifies the required reviews and
checks. Do not merge it through `beta` first. Require the post-merge `main` CI
run to pass, then start a short-lived stable-metadata branch from that pushed
`main` tip:

```sh
git switch main
git pull --ff-only origin main
git switch -c release/X.Y.Z
```

Change only the release metadata needed for stable `X.Y.Z`. Edit `package.json`
`version` to `X.Y.Z`, then synchronize that value without performing dependency
updates:

```sh
npm run sync-version
node scripts/update-metainfo.js
```

Edit `CHANGELOG.md` so the current section is the final stable `X.Y.Z` entry and
remove beta-only release wording. Review the resulting diff carefully, then
commit it and merge the stable-metadata branch to `main` through the normal
pull-request flow after verifying every required review and check. Require
every pull-request and post-merge `main` CI job to pass. CI accepts
`release/*` to `main` only when the base version is the
same beta series, the head removes only the beta suffix, the diff is the exact
synchronized metadata set, and every machine-readable file matches its
version-only transformation. Additions, deletions, renames, dependency changes,
and build-policy changes fail closed.

## 4. Prove the stable source

On the exact pushed stable commit, run the complete quality gate and strict
license collection:

```sh
npm ci --ignore-scripts
npm run workspace:bootstrap
npm run test:all -- --require-clean-proof
npm run licenses:cargo:strict
npm run release:preflight
```

The strict Cargo license step may fetch the exact immutable VCS revisions
recorded by crates.io when a published crate omitted a workspace-root license.
It accepts only HTTPS repositories and exact recorded commit hashes. If the
exact source revision also contains no license text, only an explicit
package-version-scoped source-omission review may satisfy the gate; generic
SPDX templates and moving-branch content are never accepted.

Also confirm:

- `git status --short` is empty apart from generated Tauri schema paths that the
  release tooling explicitly permits.
- `npm audit --omit=dev --audit-level=high` passes.
- `npm run audit:dev-reviewed` passes (fails only if an advisory is production-reachable).
- `cargo audit` reports no unignored vulnerability.
- The stable version is `X.Y.Z` everywhere and contains no `-beta.N` suffix.

## 5. Build and sign on isolated platform VMs

Use clean, isolated release VMs. The normal entry points run release preflight,
prepare locked dependencies, regenerate notices and sidecars, and create or
reuse the commit-bound draft:

```sh
# Windows release VM
npm run release:win

# macOS release VM
npm run release:mac

# Linux x64 release VM
npm run release:linux
```

Do not run `release:linux:arm64`. Linux ARM64 is wired for a possible future
addition, but it is not supported, built, or planned. Do not use beta recovery
overrides for a stable release.

Each platform release command finishes with `release:finalize`, which runs
`release:mirror` and then resets and cleans the git worktree (`git fetch
origin`, `git reset --hard @{u}`, and `git clean -fd`) after mirroring. That
discards uncommitted tracked edits and removes untracked files and directories
after the mirror completes. Preserve uncommitted work elsewhere before
starting, or run `npm run release:mirror` directly: it is non-destructive to
the git worktree and does not reset or clean it, though it still removes
build-only entries under `release/` while mirroring. The dirty-worktree
allowance in this runbook does not protect uncommitted files from
`release:finalize`.

The platform release commands and `release:prepare` temporarily skip unpackaged
GUI E2E on signing VMs. All remaining checks still run, and the quality-gate
proof and release session explicitly record `e2e: "skipped"`. See
[Windows GUI E2E](../CONTRIBUTING.md#windows-gui-e2e) for the startup failure and
desktop-session limitation. Resume and continuation commands still verify the
existing release session.

The separate complete-gate commands above, `workspace:prepare`, normal
`test:all`, and hosted CI still run GUI E2E. Keep any verifiable
`coverage/e2e/result.json` and suite logs with the release evidence, and check
the commit recorded there equals the stable `main` HEAD. CI also uploads
`e2e-proof-*` artifacts for its Windows and macOS jobs. A release proof marked
`e2e: "skipped"` does not establish GUI verification. Neither local nor hosted
E2E proof substitutes for packaged-artifact QA below.

## 6. Packaged-artifact QA

Before publishing, execute the packaged operating-system integration matrix in
[`QA-CONTEXT-MENUS.md`](QA-CONTEXT-MENUS.md) against the signed artifacts.
Include updater behavior, Windows shell registration, macOS Finder integration
and notarization, and Linux MIME/desktop integration where applicable.

Fix and rebuild any failing artifact. Do not publish a draft that has not
passed this matrix.

### Manual target checks for X.Y.Z

These checks need real Windows, Linux or macOS machines and cannot run on the
build host. Record the OS version, the Zinnia build and the result for each
item with the release sign-off. Each item lists what to do and the pass
condition.

1. **A-05 OneDrive Known Folder Move (Windows 11).** Enable Known Folder Move
   for Desktop and Documents. Compress files from Desktop and Documents, and
   extract into both folders. Repeat with the files set to "Always keep on
   this device" and then to online-only. Repeat from the Explorer right-click
   menu. Pass: every operation completes, and the files keep their on-device
   or online-only state. If compress or extract rejects a placeholder as a
   reparse point, allow the cloud reparse tags explicitly instead of all
   reparse tags, then rerun this item.
2. **A-03 list-file quoting (Windows).** Compress and extract names with a
   leading space (` lead.txt`), a trailing space (`report `) and wrapped in
   double quotes, in a folder whose path contains spaces. Use Power, Basic and
   selective extract. Pass: each member has exactly the name it was created
   with, and no other member is selected or skipped.
3. **B-03 slow-media preflight (USB stick or network share).** Create a tar of
   several GB on the USB stick or network share, then list, test and extract it
   from Power. Pass: no operation fails with a timeout, and Cancel stops the
   child process within a few seconds.
4. **B-04 safe-copy progress (exFAT and ext4).** Put an archive on an exFAT or
   ext4 volume, where clone and hard links are not available, and compress or
   extract it so the safe copy runs. Watch the progress line in Power and the
   quick-extract window. Pass: the line shows "Preparing a safe copy of the
   archive..." while the copy runs, the bar moves, the normal label returns
   when the copy finishes, and Cancel still works.
5. **C-09 exit-1 output (Windows and Linux).** Compress a folder that contains
   a file the user cannot read. Extract a ZIP with data after its end. Pass:
   the compress run creates the archive without the unreadable file, the result
   says "Archive incomplete" and names the file that was left out, and the raw
   7-Zip text is in the activity log only. The ZIP extracts with a warning and publishes
   its files. Record the exit code and the 7-Zip text, because macOS could not
   produce a real exit-1 extraction.
6. **B-11 macOS text fields.** Type `--` and quotes in the path, archive name,
   extra arguments and password fields, including after Show. Pass: the text is
   unchanged, with no smart dashes, autocorrect or auto-capitalization, in both
   Basic and Power.
7. **C-20 title-bar maximize (Windows and Linux).** In Power, resize the window,
   double-click the title bar to maximize, then restore it, close it and reopen
   it. Pass: double-click toggles maximize, the restored size matches the size
   before maximize, and Basic stays locked (not resizable or maximizable).
8. **B-17 right-click paste (Windows and Linux).** Right-click inside the path,
   archive name, password and extra-arguments fields. Then right-click on a
   non-editable area. Pass: the native menu with Copy and Paste appears in the
   editable fields and does not appear elsewhere.
9. **Windows Default Apps page (Windows 10 and 11).** In Zinnia, open Settings
   → OS integration and click **Open Default Apps**. Then open Windows Settings
   → Apps → Default apps by hand. Pass: the button opens the Default apps page,
   and Zinnia is listed there with the archive types it supports.
10. **Explorer verbs on the real classes (Windows).** Install the signed NSIS
    build on a machine where Win11 package registration failed, so the classic
    verbs are used. Run `reg query "HKCU\Software\Classes\zip\shell\open"`,
    `reg query "HKCU\Software\Classes\SystemFileAssociations\.zip\shell\ZinniaExtract"`
    and `reg query "HKCU\Software\Classes\*\shell\ZinniaCompress"`. Pass: the
    Open with Zinnia verb is under the bare extension class, the Extract and
    Compress verbs are under the keys named here, and no key that starts with
    `run.rosie.zinnia` is used by a verb.
11. **Uninstall leaves no Zinnia keys (Windows).** Uninstall Zinnia, then run
    `reg query HKCU\Software\Classes /s /f run.rosie.zinnia` and
    `reg query HKCU\Software\Zinnia\Capabilities`. Pass: the first query finds
    no key or value named `run.rosie.zinnia*`, the second query fails because the
    key is gone, and `RegisteredApplications` no longer lists Zinnia.
12. **Default app detection on a non-English Windows.** Use a Windows display
    language other than English. In Default Apps, choose Zinnia for `.zip`. Open
    Zinnia's OS integration tab. Pass: the `.zip` row shows Zinnia as the default,
    and the status is not "Choose in Default Apps".
13. **Compress a Documents folder with junctions (Windows).** Compress a standard
    Documents folder that holds its own junctions, such as My Music. Pass: the
    compress completes, the result says how many linked folders were skipped and
    names them, the listed archive has no entries below those junctions, and the
    other files in Documents are present.
14. **Corrected member names (Windows).** Create a ZIP that holds a folder named
    `Acme Inc.` and a file named `aux.c`. Extract it in Power. Pass: the
    extraction completes, both names are written with names Windows accepts, no
    member is written outside the destination, and the result reports no refusal.
    Record the corrected names that 7-Zip produced.
15. **Symbolic link archive as a standard user (Windows and macOS).** Create a
    TAR with a normal file, a link inside the archive, an absolute link and a
    link that points to `../../../../etc/hosts`. Extract it while signed in as a
    standard user. Pass: the normal file and the link inside extract, the two
    outside links are skipped, the notice names them, nothing is written outside
    the destination, and no administrator prompt appears.
16. **Update does not open the file again (all platforms).**
    Double-click an archive so that Zinnia starts with it. Install an update
    from the Zinnia updater and let the app relaunch. Pass: after the relaunch
    no archive is opened, and no extraction or compress starts.
17. **Replace with a file open in another program (Windows).** Extract into a
    folder that holds same-name files, with one of them open in another program
    that locks it. Choose Replace and confirm. Pass: the extraction fails with a
    message that names the locked file, every old file is back with its original
    content, and no `.zinnia-replaced-` or `.zinnia-publish-` name is left.
18. **Replace succeeds (Windows).** Repeat item 17 with no locked file. Pass:
    the new copies replace the old files, the result reports the replaced files,
    and no hidden `.zinnia-` name is left in the folder.
19. **Double-click with the Browse setting.** Set "When I open an archive" to
    "Show its contents", then double-click a ZIP. Pass: the main window opens in
    Browse with the listing, and no extraction starts. Set the value back to
    "Extract it" and double-click again. Pass: the quick extract window opens.
20. **Notification after quick extraction.** Turn on "Notify when extraction
    finishes" and extract an archive in the quick extract window. Pass: a system
    notification appears after the extraction succeeds. With notifications
    blocked in the system settings, the setting shows that they are blocked.
21. **macOS folder access prompt on a clean user.** Sign in to a new macOS user
    account, then compress a file from Documents. Pass: the system prompt reads
    "Zinnia needs access to your Documents folder to open and create archives
    there."
22. **Make Zinnia default on a clean Mac.** On a Mac account that has never used
    Zinnia, click **Make Zinnia default** in OS integration. Pass: the status lists
    Zinnia for the supported types, or names each type that still needs attention,
    and Finder's Get Info shows Zinnia as the Open with app for `.zip`, `.7z` and
    `.zst`.
23. **Packaged Windows ARM64 opens a 7z file.** Install the ARM64 build on a
    Windows ARM64 device and double-click a `.7z` file. Pass: Zinnia opens the
    archive, and the archive extracts without an error.
24. **Zstandard association on all three systems.** Double-click a `.zst` file on
    macOS, Windows and Linux. Pass: Zinnia opens it on each system, and the
    archive type appears in the OS default-app list.
25. **Three archives opened at once from Finder and Explorer.** Select three
    archives in one folder and choose Extract with Zinnia on all of them. Pass:
    each archive extracts into its own folder beside the archives without a
    click, and no batch starts twice.
26. **Per-user association defaults across clean install, update and
    uninstall (Windows).** On a clean profile, note whether
    `HKCU\Software\Classes\.zip`, `.7z` and `.tzst` exist, their default value,
    and any `<ext>_backup` value. Install Zinnia, choose it for the three types,
    update through the in-app updater, then uninstall. Repeat the same reads
    after the update and after the uninstall. Pass: when another app owned a
    type before the install, its default is back after the uninstall and no
    `<ext>_backup` value remains; when no app owned it, the default is absent
    after the uninstall and no `<ext>_backup` value remains. After the
    uninstall, no default names Zinnia's removed class. This check reads only
    `HKCU\Software\Classes`; do not use UserChoice or the Default Apps picker
    as evidence.
27. **Uninstall when a script policy blocks PowerShell (Windows).** On a fresh
    VM snapshot, set the Group Policy "Turn on Script Execution" to "Allow only
    signed scripts" and confirm `MachinePolicy` is `AllSigned`. On an install
    with no Win11 sparse packages, uninstall. Pass: the details show a warning
    that the unregister script failed, the inline probe finds no package, and
    the uninstall finishes. Restore the VM snapshot, set the same policy, then
    install with the packages registered and uninstall. Pass: the uninstall
    stops with the "could not unregister" prompt and leaves the packages
    registered. If PowerShell cannot run the probe at all, the uninstall must
    also stop instead of deleting the shell directory.
28. **Extraction to a drive root (Windows).** Extract a link-free `.7z` and a
    link-free `.tar.gz` into `E:\`. Pass: both succeed, the payload appears
    directly under `E:\`, and no `.zinnia-` stage or journal remains. Extract a
    TAR with a symbolic link and a TAR with only a hard link into `E:\`. Pass:
    both are refused with "This archive contains links and cannot be extracted
    into the top folder of a drive. Choose a folder on the drive.", no payload
    is published, and no `.zinnia-` stage is left. That text is unchanged for
    real drive roots. An ordinary folder staged inside itself gets this refusal
    instead: "This archive contains links and cannot be extracted directly into
    this folder. Choose or create a subfolder."
29. **Reset and restart after opening an archive (Windows and Linux).** Open a
    ZIP so Zinnia starts with it, then use Reset and restart. On Linux also
    install an update that restarts Zinnia. Pass: the restarted app shows no
    inputs and starts no extraction or compress.
30. **Second archive during a long quick extraction (Windows and macOS).** Start
    a large quick extraction, then open a second archive. Pass: the status says
    "Waiting for the current extraction to finish…", the second archive starts
    after the first finishes, and neither "Bundled 7-Zip runtime check failed"
    nor "Another archive operation is already running." appears.

## 7. Verify the draft before publishing

After all required platform assets and signatures are present:

```sh
npm run release:verify:draft
```

This must pass against the complete stable draft. Resolve duplicate drafts,
missing signatures, incorrect manifest URLs, or a wrong target commit instead
of overriding the verifier.

## 8. Publish, then verify the live feed

Publish only through the guarded command, which reruns draft verification
before changing the GitHub release state:

```sh
npm run release:publish
npm run release:verify:published
```

The second command must prove the live updater feed and signatures for `X.Y.Z`.
Verify GitHub shows `vX.Y.Z` as the latest non-prerelease release and that the
tag resolves to the exact stable `main` commit.

For a beta version, `release:publish` promotes the beta feed only after the
release is public. It reruns draft verification, flips the release, anonymously
downloads the published tag's updater manifests and every artifact they
advertise (checking the updater signatures), and only then swaps the complete
`latest-*-beta-*.json` set onto the latest stable release under the existing
lock. Signing uploads the beta manifests to the draft and never promotes the
live feed. If promotion fails after the release is public, do not republish.
The feed transaction restores the previous feed when it can, but a failed
rollback, lock release, or cleanup can leave the live feed partially changed or
blocked. Fix the cause, inspect the latest stable release, then retry only the
feed with `npm run release:sync-beta-manifests`. Remove a stale
`zinnia-beta-manifest-sync-lock` asset only when no signer is active.

## 9. Post-release checks

Install or update to `X.Y.Z` through each supported distribution path and perform
a short smoke test of compress, extract, browse, updater, and platform shell
integration. The `main` branch requires the `ci-gate` status check, and the
`beta` branch remains unprotected.
The `beta` branch may be deleted and recreated; immutable beta release tags
are protected only when the optional tag ruleset is installed.

If any publish-time verification fails, stop distribution work and repair the
release metadata or assets. Do not create a second same-version stable release.
