# Stable changelog failure modes

Before changing stable changelog synchronization or validation, account for
these failure modes:

1. **The real top Beta callout blocks stable promotion.** The committed
   `CHANGELOG.md` starts with `> [!NOTE]`, then
   `> 🅱️ This is a Beta build.`, then a blank line before `# ⬇️ Downloads`.
   `validate-changelog-version` rejects `This is a Beta build` for stable
   versions.
2. **Synchronization and stable metadata validation disagree.** A sync that
   leaves the Beta callout in place while `validate-changelog-version` rejects
   it makes stable metadata impossible: keeping the callout fails the changelog
   validator, and removing it fails the synchronized-prefix check in
   `check-stable-metadata-pr`.
3. **Over-broad callout removal hides changes or removes unrelated text.** Only
   the exact top Beta callout may be removed for stable versions. Modified
   callouts, extra callout lines, callouts below the top, other alerts such as
   `> [!IMPORTANT]`, macOS notes, and historical Beta warnings must remain
   unchanged.
4. **Beta synchronization changes behavior.** Beta versions must keep the top
   Beta callout. Beta sync must not strip it, rewrite it, or insert a second
   one.
5. **Stable synchronization is not idempotent.** Running sync a second time on
   an already stable changelog must return identical text. It must not remove
   more content, reinsert the placeholder section, or produce a diff.
6. **Callout removal breaks the download table or other links.** The stable
   download table must still rewrite every current release URL to
   `/releases/download/vX.Y.Z/`. The stable validator must still require the
   stable URL and reject prerelease download URLs.
7. **Historical notes are lost or reordered.** Inserting the stable section and
   removing the top callout must leave every historical release heading and
   note unchanged, in the same order.
8. **The validators stop catching unrelated edits.** With the actual header,
   the synchronized stable entry plus release notes must pass both
   `validateChangelogForVersion` and `validateStableMetadataFile`. Retaining
   the Beta callout, placeholder notes, prerelease URLs, edits outside the new
   stable section, and unrelated edits in historical notes or footers must
   still fail the applicable validator.
9. **Strict metadata policy is weakened.** Stable metadata PRs must still
   require the exact synchronized metadata file set with only modified entries,
   rejecting additions, deletions, renames, unrelated files, and dependency or
   build-policy edits.

## Runbook claims tied to this change

10. **The runbook understates release proof coverage.** `sourceSha256` covers
    tracked files plus untracked non-ignored files, including additions and
    tracked deletions, while excluding generated Tauri schema paths and the
    proof/session files. The runbook must not claim proof ignores workspace
    edits.
11. **The runbook conflates proof identity with the Flatpak export.** Flatpak
    source export uses `git archive HEAD`, so local edits and untracked files
    are excluded from that bundle even though `sourceSha256` binds them for
    proof and release sessions.
12. **Operators miss that `release:finalize` is destructive.** Platform release
    commands finish with `release:finalize`, which mirrors assets via
    `release:mirror` and then runs `git reset --hard @{u}` and `git clean -fd`.
    That discards uncommitted tracked edits and removes untracked files and
    directories after mirroring. Leave the intentional dirty-worktree policy
    intact and document `release:mirror` as the mirror-only command that does
    not reset or clean the git workspace.
