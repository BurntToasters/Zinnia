# Security Policy

## Reporting a vulnerability

Report security issues privately via GitHub's **Report a vulnerability** advisory
flow (Security tab) or by email to [code@rosie.run](mailto:code@rosie.run).
Please do not open public issues for undisclosed vulnerabilities. Include
reproduction steps and affected version/platform.

## Threat model

Zinnia is a single-user desktop application. It runs the bundled 7-Zip binary as
a sidecar; it does not run a server or accept network input beyond the signed
update check.

### 7z argument boundary

All 7z invocations go through `validate_run_7z_args`
([`src-tauri/src/validation.rs`](src-tauri/src/validation.rs)), the security
boundary between frontend-supplied arguments and the spawned process:

- Only the commands `a`, `u`, `x`, `l`, `t`, `b` are permitted.
- A mandatory `--` separator divides switches from paths; switches are
  allow-listed by prefix.
- Null bytes and over-length arguments are rejected.
- Positional paths and the `-o` output directory may not contain a `..`
  parent-directory segment (defense-in-depth against path traversal, independent
  of frontend validation).
- Destructive `-sdel` operations are rejected. Users delete source files
  explicitly after verifying the archive.

Arguments are passed to the sidecar as an array, never via a shell string, so
command injection is not possible.

### Output transactions and extraction containment

Zinnia does not let 7-Zip write directly into the final output for mutating
operations:

- Create/update writes to a sibling staging basename. Only a successful process
  promotes the complete output family, including split volumes.
- Extraction writes to a private staging directory. A new destination, or any
  archive that contains links, normally stages beside the destination. When the
  destination is a drive or mounted-volume root and no same-volume parent can
  hold a sibling stage, Zinnia creates the empty stage inside the destination
  during preparation. No payload enters it until the member manifest, including
  the compound inner TAR pass, proves the archive link-free. A missing manifest
  is not proof, and a link-bearing archive is refused before extraction with a
  message to choose a folder on the drive. A link-free archive extracted into an
  existing folder stages in a hidden child of that folder so output inherits its
  ACL; only finished, validated entries are moved into place. Before extraction,
  Zinnia copies the complete input volume family into a private,
  recovery-tracked snapshot. When the folder beside the archive has no room for
  that copy, the snapshot goes to the app cache.
  On macOS, an APFS clone inherits the source archive's BSD user flags. If the
  source is immutable (`uchg`) or append-only (`uappnd`), Zinnia clears only
  those two user flags on the private clone through its no-follow descriptor,
  then sets mode 0600. The user archive keeps its bytes, mode and flags.
  Root-owned system flags are not cleared.
  Member listing and extraction both use that same snapshot, so an ordinary
  source-file replacement cannot change what is extracted after preflight.
  Zinnia lists members (`7z l -slt`) and refuses unsafe `Path =` fields and hard
  link targets that are absolute or escape the folder. A symbolic link whose
  target is absolute or escapes is not refused in the listing; the link rule
  below decides it. Parent-relative symbolic links are resolved against their
  member directory so contained links remain valid.
  ZIP stores a link target in the member data, so its listing shows only a Unix
  `l` mode in `Attributes`; Zinnia flags those members as links (so link-safe
  staging and full scans apply), and their targets are judged by 7-Zip
  `-snld10` and the staged-tree checks below.
  Before promotion, Zinnia
  also snapshots sibling names in the stage parent (new names outside the stage
  fail closed), walks the staged tree, removes absolute and escaping symbolic
  links as described below, refuses any unsafe link that remains, rejects
  Windows reparse points (relative in-tree links used by macOS
  `.app` / `.framework` bundles are allowed), rejects hard links that alias
  inodes outside the stage, rejects unsupported file types, and applies
  entry-count and expanded-size ceilings. Windows existing-destination merges
  use target-local publication for ACL inheritance; Unix published directories
  receive their destination parent's mode.
- Create/update passes `-snl` / `-snh` so symbolic and hard links inside selected
  folders (for example macOS app bundles) are stored as links rather than
  followed. The backend also injects these switches on create/update so they
  cannot be omitted by the webview. Selected compression inputs must still be
  real files or directories, except for relative symlink _members_ under a
  managed convert temp directory. Archive inputs may be filesystem symlinks;
  Zinnia canonicalizes them to a regular-file target before snapshotting.
  Windows junctions inside a compress tree are left out and counted, and the
  result says how many linked folders were skipped. Other reparse points that
  are not symbolic links still fail closed. Windows hides the marker of a cloud
  drive such as OneDrive from Zinnia, so its files count as ordinary files. ZIP,
  7z, and TAR link trees are covered by real bundled-sidecar round-trip tests.
- Caller-supplied `-sns` (NTFS alternate streams) and `-sni` (NT security
  descriptors) remain blocked: packing ADS / ACLs is a known hiding and
  privilege footgun. Windows extraction injects `-sns-` to explicitly disable
  archive-supplied streams.
- On extract, Zinnia injects 7-Zip `-snld10` so macOS `.app` / `.framework`
  nested relative symlinks (`Libraries -> Versions/Current/Libraries`) are
  restored. Default 7-Zip (25.01+) rejects those as "Dangerous link via another
  link". Important: level 10 can also materialize some escaping relative
  symlink targets that default level would ignore, so Zinnia's staged-tree
  validation is mandatory before publish. It accepts contained relative links,
  including intentional dangling links, while skipping absolute and
  OS-resolved escaping symlinks (see the link rule below), plus refusing hard
  links that alias inodes outside the stage root. Never raise to `-snld20`. The
  webview cannot omit or raise `-snld*`.
- Links that point outside the extract folder are skipped, not fatal. An
  absolute target, or a relative target that leaves the folder, counts as
  outside. A run is accepted when 7-Zip exits 2 and every problem it reports is a
  `Dangerous link path was ignored` line for such a link, plus the metadata
  warnings Zinnia allows, and the `Sub items Errors` count equals the number of
  those lines. A run whose listing shows symbolic links, and whose exit code is 0
  (or 1 with only metadata warnings), is accepted the same way. Each refused link
  must match exactly one zero-byte file in the stage. That file and every absolute
  or escaping symbolic link are removed; links that stay inside are kept, and a
  link is never followed. The run is refused when a member lies below a removed
  link, when nothing with content is left, or when a refusal cannot be matched.
  Hard links with an absolute or escaping target, hard links that alias a file
  outside the stage, and special files still refuse the whole archive.
- Extract always passes `-spd`, which turns wildcard matching off for every
  switch. The Finder metadata exclusions therefore use `-xrw!._*` with
  wildcards forced for that one switch, plus the literal `-xr!__MACOSX` and
  `-xr!.DS_Store`. AppleDouble sidecars, `__MACOSX` folders and `.DS_Store`
  files stay out of the output. The accounting predicate uses the same literal,
  case-sensitive rules the tested 7-Zip applies on macOS; on Windows a
  differently cased name may be counted although 7-Zip skips it, which errs
  toward refusal. On macOS, when a compound TAR's outer stage is scanned for
  the inner TAR, a paired `._name` sidecar is ignored only when its real `name`
  sibling exists as a regular file; an orphan remains a candidate.
- On Windows extract, Zinnia preserves the source archive's Mark-of-the-Web in
  its private snapshot and injects 7-Zip `-snz` so `Zone.Identifier` propagates
  onto extracted files (SmartScreen / Office Protected View). A zip downloaded
  in Microsoft Edge should still show MOTW on extracted members. Backend-owned
  `-sns-` prevents archive members from replacing that stream. Zinnia does
  **not** strip MOTW.
- On macOS extract, Zinnia copies the source archive's `com.apple.quarantine`
  value onto every staged file and folder before publication, so Gatekeeper
  still assesses extracted apps. Symbolic links are skipped. If the attribute
  cannot be applied, the extraction is rolled back instead of publishing
  unquarantined output. "Open destination" reveals a folder in Finder instead
  of opening it when its extension is a launchable bundle or package type
  (`.app`, `.pkg`, `.bundle`, and similar), so such a folder is never launched.
  Other dotted folder names (`report.2026`) open normally. On Windows, a folder
  whose path contains a braced GUID (`name.{GUID}`) is refused, because Windows
  would open it as a shell namespace view instead of its contents.
- Rewriting an archive produces a new file, which would shed its download
  marker. Adding files to an existing archive writes the result into the stage;
  the backend copies the original's quarantine value (macOS) or
  `Zone.Identifier` (Windows) onto it before publication and rolls the update
  back if it cannot. Converting copies the source archive's marker onto the
  converted output (every volume of a split output) before reporting success;
  if that copy fails, the conversion is reported as failed and the user is told
  to delete the output before opening it.
- Promotion resolves file/directory conflicts without overwriting unrelated
  destination content. A durable move plan and transaction journal allow an
  interrupted merge or split-archive promotion to be rolled back on restart.
  The only choice that replaces an existing file is Replace. It moves each old
  regular file or link aside to a hidden `.zinnia-replaced-<32 hex>` name,
  replaces only a like-for-like entry, and keeps the old file until the whole
  extraction is committed. Replace records its state in journal format 2. A
  durable commit marker is never rolled back: a committed extraction keeps the
  published bytes and removes only identity-matched backups and sidecars. If an
  uncommitted run fails or stops, startup
  recovery rolls back what it can before the next operation. A record whose
  published target changed, whose staged and published copies are both missing,
  whose folder was moved, deleted or replaced by a link or whose drive is not
  connected, or whose replaced original backup is missing or was changed is kept and
  reported as a conflict instead of being rolled back. Recovery never follows such a
  link. A verified replaced original is restored; when the published target changed,
  the original stays under its hidden name and both paths are named. The publish
  identity is recorded before a name becomes visible. When it is missing and no backup
  exists, Zinnia never wrote that name: a file there belongs to the user, stays as it
  is and does not block recovery. A publish
  temporary gets its content only after its identity is recorded, so without an
  identity only an empty one is removed. A visible file or folder gets a random
  `.zinnia-quarantine-<32 hex>` name right before it is deleted. When Zinnia stops in
  between, the next start deletes it only when its identity and its whole content are
  still the recorded ones; of a folder, a part of the recorded content is enough. An
  interrupted archive job is undone as a whole or not at all: when a file with one of
  its names was changed or added since then, or a file of the archive from before is
  missing, every file stays as it is, and the user is told where the archive from
  before is. Malformed plans, unsafe paths and real I/O errors stop the undo of the
  files that they concern. They can come again at every start, so the user can accept
  these states too, and the banner says where hidden originals are. Accept is not
  offered when the undo did not begin: the journal cannot be read or contradicts
  itself, its folder cannot be saved, or 7-Zip of the interrupted job cannot be stopped.
  The banner names examples, and per-conflict details are logged.
  Accepting clears the recovery marker only and never changes files. If a
  format 2 journal's destination is unreachable, the user is told to reconnect
  the drive and reopen Zinnia before accepting, because originals may be waiting
  under `.zinnia-replaced-` names. A backup that cannot be deleted after a
  committed run is reported once. The next start or extraction tries once more.
  If that fails too, the backup stays under its hidden name, and only the log
  names its path.
- FAT32 and exFAT drives do not have lasting file numbers. Where the system makes them
  up anew, Zinnia compares the creation time (Linux) or only the content (an empty file
  on macOS) instead. A drive that got another device number since the crash is accepted
  only when one of the hidden files of that job, under its random name, is still the
  recorded one.
- The backend rewrites the overwrite switch. Whatever policy the user chose, 7-Zip
  receives `-aou`, and Zinnia makes the skip and replace decisions itself.
- Archives are typed by their content. Before list or test, the backend reads the
  file signature from one open handle and passes the content's own format switch
  to 7-Zip, so a 7z file named `.zip` is not opened as ZIP. Adding files to such
  an archive is refused until the file is renamed.
- Compress can create an archive without the items it could not read. This is
  allowed only for a plain create of 7z, ZIP or TAR. It is refused when 7-Zip's
  report does not have the exact expected structure, and it is never used with
  single-stream formats, update, or `-sse`. The result is reported as incomplete,
  and an existing archive is never replaced by an incomplete one.
  An extraction that leaves an empty stage (exit 0 with no files written) is
  rejected instead of promoted as success, unless the archive's manifest
  declares zero entries.
- Member-path safety: parent traversal (`..` with either separator) and
  leading `/` are rejected on every platform. On Windows, where names can escape
  or collide, rooted and drive paths and components made only of dots and spaces
  are refused. Names that Win32 cannot store are corrected by 7-Zip on extract.
  The device names that 7-Zip does not correct (`CONIN$`, `CONOUT$`, `CLOCK$`, and
  `COM` or `LPT` with a superscript digit) are refused. A Unix host keeps all of
  these as literal names. Derived destination folder names reject the Windows-only
  names and braced GUIDs (`name.{GUID}`, which Windows resolves as shell
  namespaces) on every platform, so an archive created on Linux cannot produce
  a folder that collides with a device, an ADS, or a shell view when opened on
  Windows.
- Archive listing limits: Browse reads a listing of up to 64 MiB, after dropping
  the listing fields Zinnia never shows. Extraction's member-safety check streams
  the `7z l -slt` listing as it arrives and keeps only the facts its checks need,
  so the listing is not held in memory. It refuses an archive that lists more
  than 1,000,000 entries or about 4 GB of listing text. Each streamed line is
  bounded to 256 KiB, and stderr is capped at 10 MiB.
- Extraction output paths containing `*` are refused before anything is staged.
  7-Zip replaces every `*` in an `-o` argument with the archive name, so such a
  path could send writes outside Zinnia's staging folder.
- Cancel/close keeps the global operation slot locked until the child has exited
  and staging cleanup was tried. Zinnia's own files that cannot be deleted at that
  moment are reported, and every later job that changes files tries again first.
  When a failed job had already started to move files, those jobs are refused
  until recovery has worked.
- Extraction growth is limited by both expansion ratio and current free disk
  space. An archive may expand to 1 GiB, or to 1000 times its own size when that
  is more, and never to more than 1 TiB. Zinnia keeps back a reserve of one tenth
  of the free space, from 64 MiB to 512 MiB, for the OS and other applications.
  Free space is polled throughout extraction. Live size scans are skipped only
  for link-free archives whose listed sizes are well under the limits.
  Single-stream formats (gzip, bzip2, xz, zstd) and compressed TAR names are
  always scanned because their listed size comes from data the archive author
  controls. The final pre-publication scan always enforces the ratio limit.

These checks are defense in depth around 7-Zip's own path sanitization. They do
not make untrusted archives harmless: users should still keep Zinnia and its
bundled 7-Zip current and avoid opening extracted executables they do not trust.

### Password handling

Zinnia removes `-pPASSWORD` before spawning 7-Zip and supplies the password to
7-Zip's prompt through a short-lived stdin pipe. Create/update receives a bare
`-p` switch so 7-Zip prompts instead of silently creating an unencrypted
archive; list/test/extract prompt automatically. The pipe is bounded and then
closed so an unexpected prompt cannot leave the sidecar waiting indefinitely.
The password is therefore not present in the spawned process's command line or
ordinary process listings.

Passwords are never written to the activity log, command preview, or persisted
settings (redacted via `sanitizeCommandArgsForPreview` /
`redactSensitiveText`). Passwords containing line breaks are rejected because
the prompt transport is line-oriented.

The main window keeps a password that was accepted for an archive, so it is not
asked for again by the next test or extraction. It is kept in memory only, and
only while the archive stays in the list and its file is unchanged. It is never
used for another file, and no password field shows it.

The password fields are emptied after a job. The password for a new archive stays
in its field until the archive is complete: after a failed or cancelled job, the
next try would otherwise create an archive that is not encrypted.

The password necessarily exists transiently in Zinnia and 7-Zip process memory
and in the OS pipe buffer. A process with sufficient same-user debugging or
memory-inspection access, a crash dump, or a compromised user session may still
recover it. This transport protects against incidental command-line disclosure;
it does not protect secrets from an attacker who can inspect or control the
running user account.

### Vendored 7-Zip binaries

The 7-Zip binaries in `assets/` are committed to the repository and checksummed
in `assets/7z-checksums.json`. Exact official source URLs, downloaded archive
hashes, versions, and extracted members are recorded in
`assets/7z-provenance.json`. Because they are bundled, a 7-Zip CVE fix
requires manually updating the binaries, regenerating checksums, and shipping a
new Zinnia release; there is no OS-level automatic update mechanism.

**Action:** watch the [7-Zip release page](https://www.7-zip.org/history.txt)
and [NVD vendor page](https://nvd.nist.gov/vuln/search/results?form_type=Basic&results_type=overview&query=7-zip&search_type=all)
for new advisories. When a new 7-Zip version addresses a security issue, run
`npm run 7z:update:check` to compare the pinned version with
`https://github.com/ip7z/7zip/releases/latest`, then run `npm run 7z:update`
(or `npm run 7z:update -- --force` after review when refreshing the same
version). The version is read from `assets/7z-provenance.json` at build time
and gates the sidecar banner check, and the updater adds a 7-Zip bullet to the
current `CHANGELOG.md` release section (see `build-setup.md`). Confirm
`assets/7z-provenance.json` records the exact official archive URLs, archive
SHA-256 values, extracted member mapping, and license notice hashes before
cutting a Zinnia release. The updater downloads only the
five official source archives, each from both official hosts (`www.7-zip.org`
and the `ip7z/7zip` GitHub release), and refuses to continue unless both copies
are byte-identical; provenance records both as `url` and `mirrorUrl`. It extracts the seven runtime artifacts, rewrites
checksums/provenance/licenses, removes obsolete assets, and regenerates
prepared sidecars. Prefer an independently installed extractor via
`--trusted-7z <path>` or `ZINNIA_TRUSTED_7Z` outside this repository's
candidate `assets/` and generated `src-tauri/binaries/` roots; when none is
available the updater may use the currently checksum-verified bundled sidecar
only to unpack official Windows self-extracting `.exe` packages. Official
`.tar.xz` sources use the system `tar`. For a fully offline reviewed refresh,
`node scripts/prepare-7z.js --update-checksums --all --version <verified-version> --verify-downloads <download-directory> --trusted-7z <independently-trusted-7z-path>`
still refuses to run when the explicit version, downloaded archives, or
extracted members do not match the reviewed provenance manifest.

#### Windows RAR support

Windows packages full `7z.exe` with its architecture-matched `7z.dll`, enabling
RAR browse, test, conversion, and extraction. The binaries and DLLs are pinned
to official installers in `assets/7z-provenance.json` and verified before
packaging. Extraction forces `-sns-` to reject archive-supplied NTFS alternate
streams, while the private input snapshot preserves the source archive's
`Zone.Identifier` for backend-owned `-snz` propagation. This prevents a RAR5
stream-name collision from replacing Mark-of-the-Web data.

### Translucent Basic window (macOS / Windows)

Basic mode may enable OS-native window glass (`macOSPrivateApi` +
`window-vibrancy`). This is cosmetic only: Power mode and Linux stay opaque,
and effects-off paints a solid background via `set_background_color`. The
webview still runs under the same CSP and command allow-lists; translucency
does not expand filesystem or network reach.

### Flatpak filesystem access

The Flatpak package grants `--filesystem=home`, `--filesystem=xdg-download`,
`--filesystem=/run/media`, `--filesystem=/media`, and `--filesystem=/mnt` because the bundled 7-Zip
sidecar must read/write user-selected archive paths, including common USB and
download locations outside `$HOME`. Document portals alone cannot cover sidecar
I/O today. This expands the sandbox blast radius relative to a portal-only app;
treat untrusted archives with the same caution as on other platforms.

There is intentionally no `--share=network`. Flatpak builds do not use the
in-app GitHub updater (Settings update UI is hidden); refresh via Flathub or a
reinstalled sideload bundle instead.

### Upstream Rust advisory review

`src-tauri/.cargo/audit.toml` can hold a narrow, documented list of advisories
that only an upstream release can fix. The list is empty at the moment. CI fails
for every advisory outside it. Before each stable release, review the list
against the resolved dependency tree and remove an entry as soon as an upgrade
exists. An entry only allows the build. It does not mean that the problem is
solved.

### Test-only plugins

`tauri-plugin-wdio` and `tauri-plugin-wdio-webdriver` are optional dependencies
behind the `e2e` feature in `src-tauri/Cargo.toml`. They are never linked into
release builds. `cargo audit` scans `src-tauri/Cargo.lock`, which lists them, so
these crates get no audit exemption. Before each stable release, confirm `e2e`
is still the only feature that enables them.

The direct `rustix` dependency (`fs` and `std` features, declared in
`src-tauri/Cargo.toml`) backs `fs_secure` and is covered by the same audit.

### TypeScript toolchain pin

`package.json` pins two TypeScript majors: `typescript@^7.0.2`, installed under
the alias `@typescript/native`, and `@typescript/typescript6@^6.0.2`, installed
under the alias `typescript`. The resolved versions are recorded in
`package-lock.json`. Do not let `scripts/npm-safe-update.mjs` move either range
past the lockfile until TypeScript 7 is stable. Treat any TypeScript major bump
as release-blocking and require a full `npm run typecheck` and E2E pass.

### Same-user filesystem race boundary

Zinnia re-checks extraction ancestors immediately before publishing staged
output. A same-user process can still race the final rename or hard_link after
that check. Fully eliminating that residual race requires platform-specific
no-follow directory handles; it is tracked as architectural security debt.
The current staging, canonical-path, symlink/reparse, and post-extraction
validation checks remain mandatory defense in depth. The renames that Replace
uses to move old files aside are subject to the same residual race.

On Unix, promote opens use `O_NOFOLLOW` for the final path component. On
Windows, `open_regular_file_nofollow` opens with `FILE_FLAG_OPEN_REPARSE_POINT`
and rejects reparse tags on the opened handle. Archive publish syncs the
source through that nofollow handle, then uses exclusive path `rename` /
`hard_link` (same residual TOCTOU as above). When neither is available, the
fallback exclusive-create copy re-opens the source with nofollow and copies
from that held handle. Residual same-user TOCTOU remains for the rename /
hard_link path-name lookup itself.

### Open-folder allowlist

The main window may only `open_path` directories that a recent successful
compress/extract promoted. Extract-only windows bind their destination folder at
window spawn (derived from the archive path). They may only extract to that
folder (`-o`) and may only `open_path` that same folder after registering it.
This is defense in depth against a compromised webview writing or opening
arbitrary folders.

The main window `run_7z` destination (`-o`) is not dest-bound the way extract
windows are. After path validation (no `..` segments, absolute paths only),
extract-to-folder uses the same privilege as the signed app. A compromised main
webview can therefore write to any allowlisted-shape destination the user could
already reach. Extract-only windows remain pinned to the folder derived at
window spawn.

## Updater signing key

The Tauri updater installs an update only if its Minisign signature verifies
against the single public key in `src-tauri/tauri.conf.json`
(`plugins.updater.pubkey`). The matching private key exists only on the
maintainer's release VMs. Releases are built and signed there, never in CI.

### Custody

- Keep an offline, encrypted backup of the private key and its password,
  stored separately from the release VMs.
- If the private key is lost, installed copies cannot verify updates signed
  with any new key. Users must reinstall manually. Zinnia has no in-app path to
  trust a replacement key.

### Rotation

Use this procedure to replace the key on a schedule or after exposure.

1. Generate a new keypair on a release VM.
2. Ship a bridge release signed with the old key whose `tauri.conf.json`
   embeds the new public key.
3. Sign all later releases with the new private key only.

### Compromise

If the private key may have been exposed:

1. Rotate immediately using the procedure above.
2. Publish a security advisory naming the affected versions and the required
   action.
3. Pull the release assets signed with the compromised key.

Until the bridge release is installed, anyone holding the compromised key can
sign an update that existing installs will accept. Installs only fetch update
manifests from the GitHub release URLs in `plugins.updater.endpoints`, so an
attacker also needs write access to those releases (or the maintainer's GitHub
account). Check that account's sessions, tokens, and deploy keys as part of the
response. Treat the bridge release as urgent.
