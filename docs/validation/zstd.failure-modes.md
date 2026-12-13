# Zstandard archive failure inventory

This inventory was written before changing production code or tests. It covers
the change that opens, browses, tests and extracts Zstandard archives: `.zst`
(one file), `.tar.zst` and `.tzst` (compressed TAR). Zinnia never creates them.
Create refusal is part of the first piece. OS integration (file associations,
Finder, Explorer, NSIS, desktop files, default-app targets) is the second piece:
its inventory is the last section of this file, and it was written before its
code and tests.

Files: `src-tauri/src/archive_detect.rs` (signature, family, validation),
`src-tauri/src/process/staging/slt.rs` (unknown-size listing, stream suffixes),
`src-tauri/src/process/commands/run.rs` and `src-tauri/src/process/staging/plan.rs`
(compound TAR streams), `src-tauri/src/launch/open_path.rs` and
`open_routing.rs` (folder names, routing), `src-tauri/src/validation.rs`
(create refusal), `src-tauri/src/process/archive_snapshot/volumes.rs` (split
base names), `src/archive/args.ts` and `src/archive/mutations.ts` (create
refusal, convert names), `src/extract-path.ts`, `src/utils.ts`,
`src/basic/wire.ts`, `e2e/specs/stable-zstd.spec.js`.

Facts from the bundled 7-Zip 26.06 sidecar (macOS arm64) and the system
`zstd` 1.6.0 that the design rests on:

- The handler is `zstd`, with extensions `zst tzst (.tar)` and magic
  `28 B5 2F FD`. It decodes and does not create.
- `l -slt -ba` on `hello.zst` prints one record with no `Path` line and empty
  values: `Size = ` and `Packed Size = `. The sizes are not known until the
  stream is decoded. `l -slt` without `-ba` prints a header block with
  `Path = hello.zst`, which the preflight never reads because it uses `-ba`.
- `x hello.zst` writes `hello`. `x hello.tar.zst` and `x hello.tzst` write
  `hello.tar`, so the two-step compound TAR path used for `.tar.xz` applies.
- A truncated `.tar.zst` (first 20 bytes) makes `t` exit 2 with
  `Unexpected end of data`.
- Two concatenated zstd frames extract as the concatenation of both payloads
  (46 bytes for two 23-byte frames). 7-Zip does not reject multi-frame input.
- A zstd stream that starts with a skippable frame (`50 2A 4D 18`) tests and
  lists cleanly (`skip-frames:1`).
- Plain text named `.zst` fails `t` with `Cannot open as archive`, exit 2.
- A gzip body named `.zst` opens as `[gzip]` with an `Open WARNING` and exits
  0. The app must reject it before 7-Zip runs.
- A single split chunk of a zstd stream (`a.zst.001`) fails `t` with exit 2.
- An empty `.zst` fails `t` with exit 2.

## Failure modes

Each row gives the way the change can fail, the required result, the guard in
the code, and where it is tested. "Unit" means a Rust or Vitest case; "E2E"
means `e2e/specs/stable-zstd.spec.js`.

| # | Failure mode | Required result | Guard | Test |
|---|---|---|---|---|
| 1 | Unknown size: `Size = ` is empty, so the parser reads it as a declared 0 bytes | One member is accepted. `declared_size_untrusted` is set and the recursive quota scan stays on. Declared bytes are not used as proof of 0 bytes. | `finish_pathless` marks the summary untrusted; `quota.rs` runs recursive scans for untrusted summaries | Unit: `process/tests.rs` zstd listing |
| 2 | Decompression bomb with unknown size: a few KB expand to many GB | Extraction stops at the quota or free-space reserve and publishes nothing | Runtime monitors (`monitor_extract_quota_with_manifest`), the pre-promotion scan | Unit: untrusted summary; the runtime stop is not reproduced in E2E (disk and time cost) |
| 3 | A `.zst` that is really another format (gzip, zip, plain text) | Rejected before extraction with a header mismatch message | `validate_archive_path` family `zstd` requires the zstd or skippable signature | Unit: `archive_detect.rs` |
| 4 | Truncated frame in `.tar.zst` | Extraction fails, nothing is published, no `.zinnia-` entry is left | 7-Zip exit 2 maps to an extraction failure; stage cleanup | E2E |
| 5 | Skippable frame first (`50..5F 2A 4D 18`) | Accepted: 7-Zip reads it | `detect_archive_signature` accepts both frame kinds | Unit: `archive_detect.rs` |
| 6 | Several concatenated frames | Extracted as the concatenation of the frames, as 7-Zip does | None needed; 7-Zip decodes all frames | Documented only |
| 7 | `.tzst` holds no TAR (zstd of plain text) | Two-step extraction refuses: the outer stream does not yield one `.tar` | `find_single_compound_tar` in `run.rs` | Shared path with `.tar.xz`; not separately tested |
| 8 | Split names: `a.tar.zst.001`, `a.zst.001` | Routed as a split set to the first volume. `.zst` is a known base suffix, so the base is accepted | `KNOWN_ARCHIVE_SUFFIXES` in `volumes.rs`, `looks_like_archive_extension` in `open_routing.rs`, `numeric_volume_base` in `open_path.rs` | Unit: `launch/tests.rs` and `open_path.rs` tests |
| 9 | Uppercase suffixes: `ARCHIVE.TAR.ZST`, `X.TZST` | Treated like lowercase in routing, folder names and compound checks | Lowercasing in `looks_like_archive_extension`, `strip_known_archive_suffix` (ASCII case-insensitive), `is_compound_tar_operation` | Unit: `launch/tests.rs`, `open_path.rs`, `process/tests.rs` |
| 10 | Create refusal: an output named `x.zst`, `x.tzst` or `x.tar.zst` written as another format under that name | Refused in the UI and in the backend, with a message that names the zstd types | `validateArchiveOutputExtension` in `args.ts`; `validate_run_7z_args` in `validation.rs` | E2E (Power compress), Vitest, Unit |
| 11 | Output folder names: `a.tar.zst`, `a.tzst`, `a.zst` | All give `a` | `SUFFIXES` in `open_path.rs` and `KNOWN_ARCHIVE_SUFFIXES` in `extract-path.ts` (longest first) | Unit (Rust and Vitest), and the checker |
| 12 | Single `.zst` has no stored member name | Extracts as the stem (`hello`) and the payload hash matches | 7-Zip names the output from the archive name; the pathless record is accepted by item 1, and `slt.rs` treats `.zst` and `.tzst` as stream suffixes | E2E (`stable-zstd`, Basic `hello.zst`); `scripts/test-archives.js` for the sidecar |
| 13 | Gzip body under a `.zst` name exits 0 with a warning | Refused by item 3 before the warning matters | Item 3 | Unit |
| 14 | Empty `.zst` | Refused: no signature | Item 3 | Unit |
| 15 | Compound TAR list drift between Rust, TypeScript and Finder Sync | The checker fails | `scripts/check-archive-formats.mjs` against `archive-formats.json` | `npm run check:archive-formats` |
| 16 | Finder Sync routes zstd names differently from xz | Same result as xz: see OS integration rows 26 and 27 | `finderSyncArchiveExtensions` and `compoundTarSuffixes` layers | Checker |
| 17 | Fixtures generated on a host without `zstd` | Generator keeps the committed fixtures and prints one line; it fails only if a fixture is missing | `scripts/generate-test-archives.js` | `npm run test:archives` |
| 18 | Committed fixtures altered by line-ending normalization | Byte-exact fixtures | `.gitattributes` binary rules for `zips/*.zst` and `zips/*.tzst` | Repository attribute check |

## Not covered in this piece

- A real decompression bomb run through the UI (item 2) is covered by the
  untrusted-summary unit test and the existing quota monitor, not reproduced.
- Split zstd archives (item 8) are routed and named, but no split fixture is
  committed. The bundled 7-Zip cannot create zstd and no split sample exists.
- Changing the real default app on a Mac or a Windows desktop session is not
  reproduced. The table below covers the lists that the checker and the unit
  tests can see.

## OS integration (second piece)

Written before the code and tests for this section. The registrations mirror
`.xz`, `.txz` and `.tar.xz` on each platform: `.zst` and `.tzst` are registered
as single-stream and compressed-TAR files, extract-only. `.tar.zst` stays
unregistered, as `.tar.xz` does. Zinnia does not add zstd to any format select.

| # | Failure mode | Required result | Guard | Test |
|---|---|---|---|---|
| 19 | Windows: `.zst` or `.tzst` already belongs to another app | Zinnia adds only what `.xz` gets: the open verb on the bare class, its Default Apps FileAssociations entry, and the classic Extract verbs. No hook writes `UserChoice` or an extension default key | `ZINNIA_REGISTER_PROGID_OPEN` and the classic macros, the same as `xz` | Vitest: `windows-context-menu-policy.test.ts` |
| 20 | Windows ProgId named `run.rosie.zinnia.zst` instead of the bare class | The class is `zst` and `tzst`, as Tauri names `xz` and `txz`. The orphan `run.rosie.zinnia.zst` key is deleted on install and uninstall | Bare class names in the NSIS lists | Vitest: ProgId and orphan tests |
| 21 | Uninstall leaves the classic Extract verb or the Default Apps entry for `.zst` or `.tzst` | The unregister list names both types. Default Apps is removed with the other types | `ZINNIA_UNREGISTER_CLASSIC_EXTRACT_VERBS` and `ZINNIA_UNREGISTER_DEFAULT_APPS` | Vitest: unregister list test |
| 22 | Classic Extract fallback (Win11 packages unavailable) omits zstd | The fallback writes `ZinniaExtract` for `.zst` and `.tzst` | `ZINNIA_POSTINSTALL_CLASSIC_EXTRACT_FALLBACK` | Vitest and checker |
| 23 | Win11 Extract menu has no `.zst` or `.tzst` item, or two items share a Verb Id | One `desktop5:ItemType` per type, each with its own Verb Id (`ZinniaExtractZst`, `ZinniaExtractTzst`) | `ExtractAppxManifest.xml.template` | Vitest and checker |
| 24 | Explorer shell DLL does not treat `.zst` or `.tzst` as archives | `kExts` in `dllmain.cpp` lists both | `LooksLikeArchiveExtension` | Vitest source guard and checker |
| 25 | `.tar.zst` is registered as an OS association | Not registered: compound names have no class, as `.tar.xz` | Tauri lists use short forms only | Checker (`fileAssociation` is false for `tar-zst`) |
| 26 | Finder Sync misses `.zst` or routes it differently from `.xz` | `zst` is in the Set. `.tzst` and `.tar.zst` are in the `isArchiveURL` suffix list | `FinderSync.swift` lists | Vitest source guard and checker |
| 27 | The Finder compound list drifts from the backend after the layer merge | One `compoundTarSuffixes` layer covers the backend lists and the Finder list on macOS, so a missing suffix in either one fails | `scripts/check-archive-formats.mjs`, location `finder-sync-compound` | Checker |
| 28 | Linux: a MIME type in `MimeType=` has no glob in shared-mime-info, so the desktop entry claims nothing | `application/zstd` and `application/x-zstd-compressed-tar` are the names shared-mime-info uses for these types. Not checked on this host | MIME values in the desktop file, template and metainfo | Checker (`linuxMimeTypes`) |
| 29 | Flatpak validator misses a `.tzst` MIME mismatch | `tzst` maps to `application/x-zstd-compressed-tar` | `compoundMimeByExt` in `scripts/validate-flatpak-dry-run.js` | `npm run validate:flatpak` if it runs on this host |
| 30 | Default-app targets: the list stays at 10 and the UI counts stale, or the fixed-size array fails to compile | `ARCHIVE_DEFAULT_TARGETS` has 12 entries with `zst` and `tzst`. The status counts read the list length | `[ArchiveDefaultTarget; N]` in `mod.rs` | Rust: `platform/mod.rs` tests |
| 31 | macOS: a clean Mac declares no UTI for zstd (only a third-party app such as Keka does), so `UTType` gives a dynamic type that does not conform to `public.archive`, and the default-app change may not stick | Info.plist imports `com.facebook.zstandard-archive` and `com.facebook.zstandard-tar-archive` (`UTImportedTypeDeclarations`), both conforming to `public.data` and `public.archive`. The target also checks the handler after the call and reports "Not changed" rather than success | `UTImportedTypeDeclarations` in `src-tauri/Info.plist`; `set_target` in `macos_defaults.rs` (unchanged) | Vitest: `macos-compatibility.test.ts` (plist, darwin only); default-app change not reproduced here |
| 32 | Linux and Windows: a `.zst` default change reports success for a type that did not change | Results are per type, and the success message needs every type to be default | `default_archiver_result` and the UI check in `os-integration.ts` | Documented; the count comes from the result list |
| 33 | "Supported formats" text says ZIP to RAR and omits zstd | Both sentences add `ZST/TZST` after `XZ/TXZ` | `src/index.html` | Vitest: `os-integration.test.ts` |
| 34 | The e2e text pin fails after the sentence changes | The pinned sentence matches `index.html` | `e2e/specs/stable-copy-a11y.spec.js` | E2E: `stable-copy-a11y` |
| 35 | A zstd entry in a format select lets the app create `.zst` | No select changes. `createOutput` stays false for `zst`, `tzst` and `tar-zst` | `OUTPUT_SUFFIXES` in `args.ts` | Checker (`createOutput`) |
| 36 | Finder Services "Extract with Zinnia" does not receive `.zst`, `.tzst` or `.rar` files on a clean Mac, because their UTIs are not declared by macOS | `NSSendFileTypes` lists `com.facebook.zstandard-archive`, `com.facebook.zstandard-tar-archive` and `com.rarlab.rar-archive`, each imported in `UTImportedTypeDeclarations` and conforming to `public.archive` | `src-tauri/Info.plist` | Vitest: `macos-compatibility.test.ts` (plist, darwin only) |
| 37 | Windows uninstall leaves the bare `zst` open verb if Tauri's unassociate does not cover the new entries | Tauri removes the entries that `fileAssociations` names. The hook comment relies on that | Tauri NSIS unassociate | Not reproducible here (no Windows host) |
| 38 | RAR has the same gap as zstd: no macOS UTI, so Services and the default-app target can miss `.rar` | `com.rarlab.rar-archive` is imported (extension `rar`, MIME `application/vnd.rar` and `application/x-rar-compressed`, conforms to `public.data` and `public.archive`) | `UTImportedTypeDeclarations` in `src-tauri/Info.plist` | Vitest: `macos-compatibility.test.ts` (plist, darwin only) |
| 39 | Zinnia claims a type it does not own, for example by exporting `com.rarlab.rar-archive` | Imports only: no `UTExportedTypeDeclarations` entry for these identifiers | `UTImportedTypeDeclarations` in `src-tauri/Info.plist` | Vitest: `macos-compatibility.test.ts` (no export for these identifiers) |

The macOS lookup (CoreTypes.bundle, checked on this host): macOS itself declares `7z` (`org.7-zip.7-zip-archive`), `xz` (`org.tukaani.xz-archive`), `txz` (`org.tukaani.tar-xz-archive`), `tbz2` (`public.tar-bzip2-archive`), `gz`, `bz2`, `tar` and `zip`. It declares no `zst`, `tzst` or `rar`. `org.tukaani.tar-xz-archive` conforms to `public.archive` directly, and `public.tar-bzip2-archive` through `public.bzip2-archive`, so neither needs an entry in `NSSendFileTypes`.
