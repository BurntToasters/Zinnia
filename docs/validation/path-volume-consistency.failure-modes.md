# Path and split-volume consistency failure inventory

Scope: shared Zinnia path joining/normalization and the input archive volume
family resolver. Files: `src/extract-path.ts`,
`src-tauri/src/launch/open_path.rs`,
`src-tauri/src/process/archive_snapshot/volumes.rs`,
`src/tests/utils.test.ts`, and `e2e/specs/split-update.spec.js`.

Replace protections are unchanged: links and non-regular volumes still fail,
case-insensitive ambiguity still fails, genuine numbering gaps still fail, and
the 10,000-volume and sibling-candidate limits stay in force.

## POSIX trailing literal backslash

On POSIX (macOS, Linux) `\` is an ordinary file name character, not a path
separator. Only Windows drive and UNC paths treat both separators specially.

F1. `joinPath` in `src/extract-path.ts` and `join_path` in
`src-tauri/src/launch/open_path.rs` treat any trailing `\` as an already
present separator. A POSIX parent directory whose name ends in a literal
backslash (for example `/tmp/work\`) joins `example.zip` as `/tmp/work\example`
instead of `/tmp/work\/example`. This affects extract destinations, batch
extract destinations, `withArchiveFileName`, and `swapArchiveExtension`.
F2. `normalizeInputPath` strips trailing `[/\\]+` on every path. A POSIX folder
input named `work\` (`/tmp/work\`) loses its last file name character before
compress output derivation, producing `/tmp/work.7z` instead of
`/tmp/work\.7z`. This affects single and shared-name compress output and
`resolveOutputArchiveAutofill`.
F3. Windows drive paths, UNC paths, and mixed `/` and `\` Windows paths must
keep their existing behavior. A Windows parent ending in `/` or `\` still does
not get a doubled separator, a drive root `C:\` stays `C:\`, and Windows
backslash separators remain valid.

## Numbered input archive `.2024` control

A numbered 7-Zip input set (`bundle.7z.001`, `bundle.7z.002`) is discovered
from its contiguous `.001` start. Output discovery (`archive_family`) walks
only the contiguous numbered sequence and ignores `bundle.7z.2024`.

F4. `collect_numbered` in `volumes.rs` scans every later candidate up to
`10,001` after the first missing volume. With `bundle.7z.001`,
`bundle.7z.002`, and an unrelated `bundle.7z.2024`, it finds the `.2024` file
and refuses the valid short set with "numbering gap before ...". Selecting the
same short set for compression also fails because numbering gaps fail closed.
F5. Genuine gaps must still fail closed: `.001` plus `.003` (missing `.002`),
`.002` plus `.003` after a missing `.001`, and a missing `.1000` before
`.1001` once `.001` through `.999` exist.
F6. Four-digit continuation beyond `.999` must keep working: a complete
`.001` through `.999` sequence followed by `.1000` (and contiguous `.1001`,
...) is one family and is not refused as a gap. The overflow check above
10,000 volumes remains.
F7. Conservative disambiguation rule for unrelated 4+ digit suffixes:
numbers are grouped by digit width. The first layer has the format's minimum
zero-padded width (three digits for `.001`, two digits for `.part01` and
`.z01`). A wider layer is considered only after every number in the narrower
layer exists. Thus, while a short numeric set has not reached `.999`, a
four-digit suffix such as `.2024` (or a five-digit suffix) is treated as an
unrelated file, not a later volume or a gap. Once `.999` is present, the
four-digit layer `.1000` through `.9999` is active, so a missing `.1000` with
a later `.1001` is a genuine gap. After `.9999` is complete, `.10000` is the
next layer. A missing `.999` ignores `.1000` because the three-digit layer is
not complete; a missing `.002` ignores `.2024` for the same reason. This is
deliberately conservative: a short set never adopts a wide suffix as evidence
of a gap, while a long set keeps strict gap refusal.
F8. `collect_numbered` constructs up to 10,000 absent candidate paths on every
short family termination. It should inspect the already-built folded sibling
index for potential later canonical candidates in the active width layer, so
the common short-set case constructs only the missing path probe, while
preserving ambiguity errors (case-folded duplicates), non-regular refusals,
the candidate cap (`2 * 10,000 + 2`), and the >10,000 overflow check.

## Split ZIP `.z01` versus legacy RAR `.r00`/`.z01`

Split ZIP first parts use `.z01`, while legacy RAR continuation parts run
`.r00` through `.z99` (including `.z01`). The non-first-part refusal classified
every `r`..`z` extension, including `.z01`, as legacy RAR and told the user to
open `.rar`.

F9. Selecting `archive.z01` from a split ZIP set (`archive.z01`, `archive.z02`,
`archive.zip`) reports "Select the first (.rar) legacy RAR volume" instead of
"Select the final (.zip) split ZIP volume".
F10. Legitimate legacy RAR sets still report the first `.rar` volume:
selecting `archive.r00`, `archive.r01`, or `archive.z01` when the same base has
legacy RAR evidence (`archive.rar` or `archive.r00`) keeps the legacy RAR
message.
F11. Family evidence decides the ambiguous `zNN` spelling: a same-base
case-insensitive `.zip` sibling means split ZIP; otherwise same-base `.rar` or
`.r00` evidence means legacy RAR; with no legacy evidence a `zNN` name defaults
to split ZIP (its conventional meaning). Selecting non-first split ZIP parts
such as `.z001` keeps the split ZIP message.

## Test map

- `src/tests/utils.test.ts`: POSIX trailing literal backslash for extract,
  batch extract destinations, compress output, autofill, file-name replacement
  and extension swap; Windows drive, UNC, and mixed-slash preservation.
- `src-tauri/src/launch/open_path.rs`: `join_path`, extract destination, and
  Windows drive/UNC/mixed-slash behavior.
- `src-tauri/src/process/archive_snapshot/volumes.rs`: `.2024` short-set
  control, genuine gaps, four-digit continuation beyond `.999`, conservative
  width rule, `.z01` split ZIP versus legacy RAR messages, ambiguity and
  regular-file checks.
- `e2e/specs/split-update.spec.js`: the multi-volume `.7z.001` extraction case
  writes an unrelated `split.7z.2024` control beside the set, verifies the
  extracted member is byte-identical, verifies the `.2024` control is
  preserved byte-for-byte, and records both hashes in evidence.
