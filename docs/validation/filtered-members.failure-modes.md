# Finder metadata omission failure inventory (R07)

This inventory was written before changing production code. It covers
`zinnia/finder-names`: extraction always applies the Finder/AppleDouble name
exclusions (`-xr!__MACOSX`, `-xrw!._*`, `-xr!.DS_Store`), but ordinary data can
share those names. The finding was observed on Linux ARM64 with ordinary
`project/._config` and `project/._preferences/theme` members: both disappeared
without a notice and a recompressed copy omitted them too.

The exclusions stay in place on every platform. The fix is an explicit
incomplete-result path, not a weakened filter.

## F1: a mixed archive silently drops ordinary name matches

`project/readme.txt`, `project/._config` and `project/._preferences/theme` are
listed as members. Extraction keeps only `readme.txt` and the notice channel is
empty. A user can reasonably conclude that every member was restored.

Required behavior: the manifest scan counts every name-filtered member that the
current extraction would leave out, with at most five example paths. The
counted members never enter `entry_count`, `path_bytes` or `declared_bytes`, so
a large metadata payload cannot inflate the quota and a selective extraction
cannot consume another member's budget. A successful extraction returns a
typed `finder-metadata-skipped` RunNotice. Power, Basic, every batch path
(including a batch that also has failures) and the extract window show the
omission. None of them claims a plain "Extraction complete" / "all files were
extracted" for that run.

## F2: a metadata-only archive looks like an empty successful extract

An archive that contains only `._*` or `__MACOSX` members extracts no payload
but exits 0. Before the fix the UI showed the normal success surface.

Required behavior: the same count/notice path reports the omissions and the
outcome is visibly incomplete. It must not be reported as a complete
extraction.

## F3: an explicitly selected filtered member is reported as restored

Selective extraction of `project/._config` never writes it because the
extractor excludes the name. The generic success toast still says the selected
entries were extracted, which is a false restored claim.

Required behavior: if every selected path is filtered, nothing runs and a
visible message says the selected items match the Finder metadata exclusion. If
a mixed selection runs, the completion wording says items were left out, and
the selected filtered member is never described as restored.

## F4: an unrelated filtered member is blamed on a selective extraction

Selecting only `project/readme.txt` from an archive that also contains
`project/._config` must not report `._config` as omitted from that extraction;
the user did not ask for it. The manifest scan therefore scopes the count to
the member selectors after `--` (an exact path or a selected folder subtree).
A full extraction has no selectors and counts every filtered member.

## F5: Convert silently recompresses an incomplete tree

Convert extracts to a managed temporary tree and then recompresses whatever
children exist. With F1's archive, the temporary tree holds only `readme.txt`,
so the new archive is silently incomplete and the success toast says
"Converted".

Required behavior: before the recompress phase, Convert refuses when the
extract result carries the typed finder notice. The reason names the omitted
items and says that the source and destination were left unchanged. No
recompress run starts, the source archive bytes stay identical, and the chosen
destination is neither created nor replaced. The temporary extract tree is
still cleaned up.

## F6: platform scope and protection drift

The release note described the exclusions as macOS-only, and the 0.8.0 backlog
still listed "Report of skipped Finder metadata" as future work. The observed
Linux case proves the name filter is platform-wide.

Required behavior: all three exclusion switches remain present in production
extract rewrites on Windows, macOS and Linux. `CHANGELOG.md` says "All
platforms" for the exclusion behavior, and the stale backlog entry is removed.
Windows 7-Zip matches the two literal names case-insensitively, so the
reporting classifier counts lowercase variants there while the quota classifier
keeps its existing conservative accounting. Windows runtime listing validation
is still pending.

## F7: notice data is unbounded or quota-affecting

A hostile archive can hold many millions of filtered names. Notice examples
must stay bounded (five in Rust, three shown in the UI), control characters
must be stripped before display, and the finder counter must be separate from
the quota counters. A filtered member still has its path safety-checked; a
filtered path that escapes the destination still refuses the whole archive.

## Checks written before production changes

- Rust parser tests in `src-tauri/src/process/staging/slt.rs`:
  full count plus bounded examples, no quota-counter inflation, selection
  subtree scoping, exact selected member, and unrelated member exclusion.
  The existing `finder_metadata` tests in `src-tauri/src/process/tests.rs`
  remain unchanged and must keep passing.
- `src/tests/utils.test.ts`: notice text, singular/plural, bounded names,
  malformed/unknown entries, `finderMetadataOmittedCount`, and the batch
  summary/toast.
- `src/tests/archive-flow.test.ts`: Power single extract wording, Basic single
  and batch wording, failed-batch detail, selective refusal and mixed
  selection, and Convert refusal before the second 7-Zip phase.
- `src/tests/extract-window.test.ts`: visible omission text, incomplete heading
  and no auto-close.
- `src/tests/lenient-links.test.ts`: the shared notice channel still ignores
  unknown kinds and keeps the existing link wording.
- `e2e/specs/stable-lenient-links.spec.js`: real ordinary `._config`,
  `._preferences/theme` and AppleDouble control members in a mixed archive, a
  metadata-only archive, Power and Basic visibility, and a selective omitted
  member. Evidence records the source hash, destination tree and visible lines.
- `e2e/specs/audit-convert.spec.js`: application-level Convert refusal with
  pre/post source SHA-256, destination absence and the visible reason.

## Deferred

An explicit informed opt-in for Convert is not added. Refusal is the safe path
because it cannot produce an archive that misrepresents its contents. A future
opt-in would need its own dialog, destination cleanup policy and evidence.
