# Linux RPM prerelease bundling

Observed: CLI 2.12.4 builds AppImage and deb successfully, then RPM generation
rejects `0.7.0-beta.1`. Its bundler passes the SemVer string directly to rpm
0.30, which rejects hyphens in Version. CLI 2.12.2 uses rpm 0.16. The upstream
development branch converts SemVer prereleases to RPM versions, but npm's
latest CLI is still 2.12.4 at the time of this fix.

Sources:

- https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.12.4/crates/tauri-bundler/src/bundle/linux/rpm.rs
- https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.12.2/crates/tauri-bundler/Cargo.toml
- https://github.com/tauri-apps/tauri/blob/dev/crates/tauri-bundler/src/bundle/linux/rpm.rs

Failure modes recorded before implementation:

- Beta RPM packaging fails after compilation has succeeded.
- A workaround changes the application or updater version and breaks identity.
- Fixing x64 leaves the wired (not supported) Linux arm64 path broken.
- A dependency update silently restores the affected native Linux bundler.
- A broad rollback removes Windows/macOS CLI fixes unnecessarily.
- The wrapper and older Linux native binding are incompatible.
- A stable version stops bundling or RPM files fail release-name matching.

Containment: pin only the native GNU Linux CLI packages for x64 and the
wired but unsupported arm64 to 2.12.2 using npm overrides. The JS wrapper and other
platform binaries stay on 2.12.4. This also temporarily rolls back intervening
native Linux CLI changes (including its bundled ZIP-library update); remove
these overrides after verifying a released upstream fix. Application runtime
dependencies and version strings are unchanged.

E2E proof: `node scripts/e2e-linux-rpm.mjs` on Linux with Node and Rust available.
It compiles a disposable executable and invokes the actual installed Tauri CLI
to bundle beta and stable RPMs. Artifacts and command output remain under
`coverage/linux-rpm-prerelease/`, with checksums in `result.json`.

## RPM epoch for stable updates

Beta RPM versions are `0.7.0-beta.N`. RPM orders any `0.7.0-beta.N` above
`0.7.0`, so `rpm -U` refuses the stable `0.7.0` package over an installed beta.
`src-tauri/tauri.conf.json` sets `bundle.linux.rpm.epoch` to 1 (the key is
`epoch` under `RpmConfig` in `node_modules/@tauri-apps/cli/config.schema.json`).
RPM compares the epoch before the version string, so every epoch-1 package
sorts above every epoch-0 package.

Correction from the final 0.7.0 audit: `v0.7.0-beta.6` was itself published with
epoch 1. An epoch-1 stable `0.7.0` therefore still sorts below beta 6, and the
epoch does not make that update possible. RPM ended with v0.7.0, so no package
needs it. If RPM ever returns, its epoch must be 2 or higher.

The epoch must never be removed or lowered. Removing it, or setting it back to
0, makes later stable packages sort below installed betas and blocks the
upgrade. Any future RPM version must use epoch 2 or higher.

Failure modes recorded before this change (see
`docs/validation/beta6-platform.failure-modes.md`, L1 to L4): the epoch key is
missing from the shipped config; the epoch is removed or lowered later; the
E2E fixture does not set the epoch, so the proof does not test the shipped
setting; the key name is not in the schema and the bundler ignores it.

Proof: `scripts/e2e-linux-rpm.mjs` sets the same epoch in its fixture and, when
`rpm` is installed, checks that `rpm -qp --qf "%{EPOCH}"` prints 1.
