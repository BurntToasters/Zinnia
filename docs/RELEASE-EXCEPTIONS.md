# Release exceptions

The runbook in `RELEASE-STABLE.md` is the normal rule. This file records each
time the owner approved a different path, what replaced the normal gate, and
when the exception ends.

## v0.7.1, waiting for the owner's approval

**Rule that is waived:** a stable release is an accepted beta that users have
tested. v0.7.1 has no beta.

**Second rule that is waived:** the stable version is set on a separate
`release/X.Y.Z` branch after the promotion. `next-0.7.1` already carries version
`0.7.1` and its changelog, and goes to `main` in one pull request. There is no
v0.7.1 beta tag, so the promotion benchmark compares it with `v0.7.0`.

**Reason:** v0.7.1 only repairs defects that users of v0.7.0 can hit now, such
as jobs that stay blocked and windows that do not react. The owner decided to
ship these repairs before the first v0.8.0 beta.

**What is allowed after `v0.7.0`:** the changes listed in
`docs/validation/stable-0.7.1.failure-modes.md`, fixes for test failures that
the pull request shows, and their tests and documentation.

**Gate that replaces the burn-in:**

1. Every hosted CI job is green on the exact head of the `next-0.7.1` pull
   request, on Windows x64 and ARM64, macOS and Linux. That includes the full
   E2E run on each platform. Administrators do not bypass `ci-gate`.
2. The CI run of the merge commit on `main` is green before the draft release is
   published.
3. The package matrix in `docs/QA-CONTEXT-MENUS.md` is run on the draft release
   before it is published. It includes starting Zinnia a second time and opening
   a file while the window is minimized.
4. Directly after publication, because a draft is not in the update feed: an
   installed v0.7.0 updates to v0.7.1 on Windows and macOS and as an AppImage.

The `accepted-beta` label and the `release-policy` check would refuse these
changes. They do not apply to this release.

**End:** this exception covers v0.7.1 only. The next stable release follows the
runbook again.

## v0.7.0, approved 2026-12-22

**Rule that is waived:** production changes after the accepted beta need another
beta and a new burn-in.

**Second rule that is waived:** the stable version is set on a separate
`release/X.Y.Z` branch after the promotion. For v0.7.0, `next-0.7.0` already
carries version `0.7.0` and the final changelog, and goes to `main` in one pull
request. The promotion benchmark compares it with the newest v0.7.0 beta tag.

**Reason:** beta 6 was planned as the last beta. The final audit then found
defects that users of a stable release would hit, and the owner decided to fix
them without another beta. DEB and RPM also leave the release in v0.7.0.

**What is allowed after `v0.7.0-beta.6`:** the changes listed in
`docs/validation/stable-final.failure-modes.md`, fixes for test failures that
the pull request shows, and their tests and documentation.

**Gate that replaces the burn-in:**

1. Every hosted CI job is green on the exact head of the `next-0.7.0` pull
   request, on Windows x64 and ARM64, macOS and Linux. That includes the full
   E2E run on each platform. Administrators do not bypass `ci-gate`.
2. The package matrix in `docs/QA-CONTEXT-MENUS.md` is run on the draft release
   before it is published.
3. Directly after publication, because a draft is not in the update feed: an
   AppImage of v0.6.6 updates to v0.7.0, and an installed v0.7.0-beta.6 updates
   on Windows and macOS.

The `accepted-beta` label and the `release-policy` check would refuse these
changes. They do not apply to this release.

**End:** this exception covers v0.7.0 only. The next stable release follows the
runbook again.
