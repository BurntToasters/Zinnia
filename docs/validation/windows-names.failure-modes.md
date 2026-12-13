# Windows archive member names failure inventory

This inventory was written before changing production code or tests. It covers
the change that lets an archive with names Windows cannot store as written
extract on Windows with the names 7-Zip corrects. Archives made on macOS and
Linux often hold names such as a trailing dot, a trailing space, a colon, or a
device name like `aux.c`. Before this change the Windows member preflight
refused the whole archive for any of them, and nothing was extracted.

Files: `src-tauri/src/validation/members.rs` (decision, enum, Windows rules),
`src-tauri/src/validation.rs` (re-export, tests), `src-tauri/src/process/staging/slt.rs`
(member and hard-link refusal messages from the listing parser, parser tests),
`src-tauri/src/process/tests.rs` (real sidecar, Windows only),
`e2e/specs/stable-windows-names.spec.js`.

Facts from the code and the bundled 7-Zip 26.06 sidecar (macOS arm64) that the
design rests on:

- The listing parser (`slt.rs`) asks `archive_member_path_safety` for each
  member and hard-link target and maps the result to a message. The bool
  `archive_member_path_is_unsafe` (not safe under the host rules) stays for the
  compress include/exclude payload check (`validation/switches.rs`) and the
  staged tree placeholder lookup (`process/commit/staged_tree.rs`), which are
  W9 and W10.
- `windows_component_name_is_unsafe` is called only by
  `src-tauri/src/launch/open_path.rs` (derived folder names). It is not changed.
- The sidecar lists a tar made with `tar -cf x.tar .` as `Path = .`,
  `Path = ./a.txt` and `Path = ./sub/b.txt`, and extracts it cleanly on macOS.
  7-Zip does not strip the `./` prefix from tar members, so the Windows rule
  sees the `.` component.
- Today's Windows rule refuses every `./` prefix, because `.` ends in a dot.
  So every BSD or GNU tar made with `./` is refused on Windows today. This
  change accepts a plain `.` on Windows (W4), which is a deliberate change.
- Windows-only rules cannot be observed on this Mac. The exact spelling 7-Zip
  uses for a corrected name is not observed here either. The Windows checks
  below assert rules about the created paths, not a spelling.

## Decision and the rules

The decision is one pure function, `member_path_safety_for(path, win32)`, which
returns `Safe`, `Escapes` or `UnsupportedName`. A thin wrapper passes
`cfg!(windows)`. The Windows rules are compiled on every platform and run only
when `win32` is true, so the enum variant is built on every platform and no
cfg-only dead code exists. This differs from a literal `any(windows, test)`
gate, which would leave `UnsupportedName` unconstructed on Linux and fail
`clippy -D warnings`.

Rules, in order:

1. Every platform: a `..` component (either separator) or a leading `/` is
   `Escapes`. An empty path is `Safe`.
2. Windows only: a leading `\` is `Escapes`. A drive-absolute or drive-relative
   path, where the first byte is an ASCII letter and the second is `:`, is
   `Escapes`. `a:b`, `C:evil`, `C:\x` and `c:/x` are refused; `1:2.txt` is not.
3. Windows only: a component that is exactly `.` means "this folder". It is
   skipped, because it cannot escape and 7-Zip drops it. Any other component
   made only of dots and spaces (`...`, `.. `, `. .`, ` `) is `Escapes`. Empty
   components from a trailing separator are ignored.
4. Windows only: a device name 7-Zip does not correct is `UnsupportedName`:
   `CONIN$`, `CONOUT$`, `CLOCK$`, and `COM` or `LPT` followed by a superscript
   digit (`COM¹`, `LPT³`), which Win32 folds to a device name. Trailing spaces
   in the stem are ignored first, because Win32 ignores them, so `CONIN$ .txt`
   and `COM¹ .log` are also `UnsupportedName`. Any other component is `Safe`.
5. Windows only, now accepted: trailing dot or space in a component with other
   characters, `:` in a component, and `CON`, `PRN`, `AUX`, `NUL`, `COM0`-`COM9`,
   `LPT0`-`LPT9` in any case with any extension.

A `..` or `/` escape wins over an `UnsupportedName` anywhere in the same path.

`windows_component_name_is_unsafe` keeps its exact strict result.
`is_win32_reserved_device_name` is unchanged. The fold it uses is moved into
one helper and reused by the new device check, so the strict result is
unchanged.

## Extraction preflight and the private stage

Each path that runs 7-Zip with `x` gets `-sns-` on Windows, from
`apply_backend_link_switches` (`process/commands/argv.rs`). Its callers:

- Plain extract and selective extract: `run.rs` injects the switches into
  `args` (line 741) before the execution args are cloned from it (line 1124).
  Selected members after `--` are literal names and do not change the switch
  set. The preflight runs on the whole archive (`extract_member_list_args`
  copies only `-p` and `-t`), so members that are not selected are checked too.
- Compound `.tar.gz` (and `.tgz`, `.tbz2`, `.txz`), outer step: the outer
  args get the switches (`run.rs` line 506, via `compound_tar_outer_extract_args`),
  the outer listing is checked (line 538), and the outer tree is validated with
  `validate_staged_tree` (line 620). The outer stage holds only the inner tar.
- Compound, inner step: the promoted inner tar becomes `staged_input_archive`,
  `snapshot_args` is rewritten to it, and the member preflight runs on that inner
  listing (run.rs line 1040) before the inner `x` is spawned from the same args
  that carry `-sns-`. The outer listing does not show the inner names, so this
  check is the one that covers them.
- Every `x` with `-o` gets a stage from `prepare_cleanup_plan_inner`
  (`staging/plan.rs`, the `Some("x")` arm). Extraction writes only into that
  stage. `validate_and_sync_staged_tree` runs on it before the merge
  (`process/commit/extract_merge.rs` line 1208).

Both properties hold for all four paths above, so the change adds no extract
path that skips them. If a path is found later that does not inject `-sns-`,
stop and report it.

## W1: a name Windows should correct is refused as an escape

Context: the old Windows rule refused any trailing dot or space and any colon,
and reserved device names, so the whole archive failed.

1. Names with a trailing dot or space, a colon, or a device name 7-Zip corrects
   (`aux.c`, `COM1.txt`) are `Safe`. Covered by
   `member_path_safety_windows_accepts_7zip_corrected_names` (every platform,
   `win32 = true`) and `slt_windows_corrected_member_names_are_accepted`
   (cfg windows).
2. The refusal for an escape keeps its unchanged text. Covered by
   `member_refusal_names_each_refusal` (every platform).
3. POSIX hosts keep device and trailing-dot names literal at the parser.
   Covered by `slt_posix_keeps_device_and_corrected_names_literal`.

## W2: a name is refused as an escape when it cannot escape

Context: `name..bak.txt` and `dots...and..spaces.txt` contain `..` or dots but
are one ordinary name.

1. `name..bak.txt` and `dots...and..spaces.txt` are `Safe` on every platform.
   Covered by `member_path_safety_posix_rules_on_every_host` and
   `member_path_safety_windows_accepts_7zip_corrected_names`.
2. Mixed case `aUx.C`, `con.txt` and `Com0` are `Safe` on Windows. Covered by
   `member_path_safety_windows_accepts_7zip_corrected_names`.

## W3: a path that escapes is accepted on Windows

Context: the drive and rooted rules must stay.

1. `C:\x`, `c:/x`, `C:evil`, `a:b` (ASCII letter, then `:`), and `\\server\share`
   are `Escapes` on Windows. Covered by `member_path_safety_windows_refuses_escapes`.
2. `1:2.txt` is not a drive path (first byte is not a letter) and is `Safe`.
   Covered by `member_path_safety_windows_drive_prefix_needs_an_ascii_letter`.
3. The same strings are literal names on macOS and Linux, as today. Covered by
   `member_path_safety_posix_rules_on_every_host`.
4. Components made only of dots and spaces (`...`, `.. `, `. .`, ` `) are
   `Escapes` on Windows. Covered by `member_path_safety_windows_refuses_escapes`.

## W4: a `./` prefix is refused on Windows

Context: `./name` is refused on Windows today, because the `.` component ends
in a dot. A plain `.` means "this folder" and cannot escape, and 7-Zip drops it.
Refusing it makes every `./` tar fail on Windows.

1. On Windows, a component that is exactly `.` is skipped. `.`, `./a.txt`,
   `./Acme Inc./x`, `a/./b`, `.\a` and `./C:x` are `Safe`. `./C:x`
   is `Safe` because the colon is not at the start of the path. Covered by
   `member_path_safety_windows_accepts_7zip_corrected_names`.
2. `./...`, `./. ` and `./../x` are `Escapes` on Windows. `./CONIN$` is
   `UnsupportedName`. Covered by `member_path_safety_windows_refuses_escapes`
   and `member_path_safety_windows_refuses_unsupported_device_names`.
3. A Windows parser listing with `Path = .` and `Path = ./a.txt` is accepted.
   Covered by `slt_windows_accepts_plain_dot_components` (cfg windows).
4. macOS and Linux keep every `./` path as today. Covered by
   `member_path_safety_posix_rules_on_every_host`,
   `real_7z_lists_dot_slash_members_as_written` (every platform, reads the
   sidecar listing), and the E2E case `dot-slash-tar` (every platform).

## W5: an unsupported device name gets the wrong message or is extracted

Context: 7-Zip is not known to correct `CONIN$`, `CONOUT$`, `CLOCK$` or
superscript `COM`/`LPT` names, so these stay refused with a truthful message.
Win32 ignores trailing spaces in the stem, so the check does too.

1. `CONIN$.dat`, `conout$`, `CLOCK$`, `COM¹.txt`, `LPT³`, `CONIN$ .txt` and
   `COM¹ .log` are `UnsupportedName` on Windows, with the message "Archive
   contains a file name that Windows cannot create safely: {path}". Covered by
   `member_path_safety_windows_refuses_unsupported_device_names` and
   `member_refusal_names_each_refusal`.
2. The same names are `Safe` on macOS and Linux, where they are literal names.
   Covered by `member_path_safety_posix_rules_on_every_host`.
3. A hard-link target with such a name gets the same message. Covered by
   `hard_link_target_refusal_keeps_escape_message`.

## W6: the Windows rules leak into the POSIX preflight

Context: a Linux archive with a colon name must still extract on Linux.

1. The wrapper passes `cfg!(windows)`, so a POSIX host never runs the Windows
   rules. Covered by `archive_member_path_safety_wrapper_follows_the_host` and
   `archive_member_path_is_unsafe_detects_traversal_and_absolutes`, and by the
   E2E POSIX case (`stable-windows-names`, macOS and Linux).

## W7: an alternate data stream is created from a `:` name

Context: a colon name would name a stream on a file of the part before the
colon if it reached NTFS unchanged.

1. `-sns-` is injected on Windows for every `x` (see Extraction preflight), so
   archive-supplied streams are not created. Confirmed by reading
   `apply_backend_link_switches`.
2. The Windows E2E case and the Windows Rust test check that no component
   contains `:`, and that no file or folder named exactly `report` exists.
   Not run here.

## W8: a corrected name is extracted outside the destination

Context: the stage is the only write target and `validate_and_sync_staged_tree`
checks it before the merge. Names are not checked there.

1. Every member is still under the stage, because `..`, `\` and drive paths are
   refused before extraction. Covered by the Windows Rust test
   `real_7z_windows_extracts_corrected_member_names_inside_output` and the
   Windows E2E case (every entry inside the destination, same component count).

## W9: staged-tree placeholder lookup after a skipped link

Context: `refused_member_parts` in `process/commit/staged_tree.rs` uses
`archive_member_path_is_unsafe` to decide whether a skipped link's member can be
looked up. With the relaxed rule, a corrected name does not match the listed
member, so the lookup fails and the run rolls back.

1. This is accepted. `staged_tree.rs` is not edited. The rollback is the
   fail-closed outcome, not an escape. Covered by review only.

## W10: compress include and exclude payloads

Context: `compress_include_exclude_payload_is_unsafe` calls
`archive_member_path_is_unsafe` for `-x!` payloads. `-i!` is refused for `a` and
`u` before that check, so only exclusions are affected.

1. On Windows an exclusion of a relaxed name is now accepted. An exclusion only
   removes entries, so no path escapes. `..`, `\`, and drive payloads stay
   refused. Covered by the existing `validate_run_7z_args_rejects_all_compress_includes`
   (unchanged on every platform).

## W11: hard-link targets

Context: a hard-link target is a member name that 7-Zip resolves inside the stage.

1. Targets use the same decision. Escapes stay refused with "unsafe link
   target". `UnsupportedName` targets get the new message. A relaxed-name target
   is accepted and resolves inside the stage. Covered by
   `hard_link_target_refusal_keeps_escape_message`.
2. Whether 7-Zip on Windows resolves a hard link to a relaxed name is not
   observable here. See Uncertain.

## W12: the change reaches the link scrub or the listing limits

Context: the listing parser stops after the first refusal and keeps the
entry, path-byte and total-byte limits.

1. The limits and the link scrub code are not touched. Covered by the existing
   `streaming_limits_default_to_extract_constants` and the existing link tests.

## E-items: end-to-end cases

Spec: `e2e/specs/stable-windows-names.spec.js`. Each case uses its own archive
and folder names, so two runs in the same second never produce the same log
line or toast.

- E-win-zip-tar (Windows only): a zip and a tar, each with five members: a
  name with a trailing dot in a directory, a name with a trailing space, a
  colon name, a device-stem name in a directory, and `plain.txt`. Extracted in
  Power. The assertions do not pin a spelling. Each payload is found by its
  content hash. For each found path: the component count equals the archive
  name's; no component ends with a dot or a space; no component contains `:`;
  no component's stem is a reserved device name. `plain.txt` is found
  unchanged. Exactly five files exist. No file or folder named exactly
  `report`, `notes.txt` or `aux.c` exists. Every entry is inside the
  destination, and the sandbox outside it is unchanged (tree manifest). The
  observed paths are written to the evidence JSON so CI shows them.
- E-win-dots (Windows only): an archive with a `...` component is refused with
  the "could escape" message. No destination is created and the sandbox is
  unchanged.
- E-dot-slash-tar (every platform): a tar with a `./` directory entry (typeflag
  5), `./a.txt` and `./sub/b.txt` extracts to `a.txt` and `sub/b.txt`.
- E-posix-literal (macOS and Linux only): the same zip and tar extract with the
  literal names, found by content hash.

## Uncertain

- The exact spelling 7-Zip gives a corrected name is not observed here, so no
  test pins one. The Windows E2E case and the Windows Rust test record the
  observed names and check rules only. They are the first real check.
- Windows is not run here. A Windows `cargo check` could not finish because the
  `ring` build script needs MSVC headers that this Mac lacks, so the
  `cfg(windows)` code was reviewed by hand instead.
- `-sns-` behavior and the hard-link resolution for relaxed names are expected,
  not observed.
- Two members that 7-Zip corrects to the same name overwrite each other under
  the overwrite policy. This is the same as any other duplicate name and is not
  changed here.
