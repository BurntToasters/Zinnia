# Batch Replace input protection failure inventory (R01/R03)

Scope: one Power batch whose archives collide with each other or whose missing
destination gains a file between inspection and commit. R01 is an output that
replaces another selected input; R03 is an output that replaces a file which no
longer matched the approved destination state. Both share the same rule.

Two rules govern every case:

1. Every selected archive, its volume family and every name that aliases the
   same object are read-only for the whole batch. A publication that collides
   with one gets a distinct name there; the input bytes stay readable.
2. A destination that was missing at inspection grants no destructive merge
   rights. A file that appears before publication is preserved and the incoming
   item is kept beside it.

## Failure modes (written before the tests and code)

R01-F1. The batch is `reports.zip.gz` then `reports.zip`. The single stream
expands to `reports.zip`; without batch-wide protection the second job plans
Replace on the first input's publication and the selected peer is lost.
R01-F2. The same pair in the other order. The peer is read first; the single
stream must still not replace its path or identity.
R01-F3. The peer is a split set `reports.zip.001`, `.002`. A second single
stream `reports.zip.002.gz` expands to the exact name of the selected `.002`
volume. It must keep both there: the incoming payload under a distinct name, the
volume byte-identical, and the peer job still publishing its members.
R01-F4. The peer is selected through a hard-link alias. Protection must follow
the object, not only the selected spelling, so the colliding publication keeps
both names.
R01-F5. Both jobs report success and the colliding output is named as the
existing Keep both rule names it, not as a failure and not as the peer's name.
R01-F6. If a protected collision is detected, the peer's own extraction must
still run; a skip or an error is not an acceptable outcome.

R03-F1. `notes.txt.gz` and `notes.txt.xz` carry distinct bytes into a missing
shared destination. The inspection sees nothing; after the first publication
the second must not silently replace it. Both payload hashes survive.
R03-F2. A matching file appears after inspection through the password prompt
window of an encrypted archive. The late file keeps its bytes and the incoming
file is published separately.
R03-F3. The late appearance must not be treated as consent for Replace: the
missing-destination state travels into the transaction.
R03-F4. The positive control is unchanged: an existing folder confirmed with
Replace still replaces like for like. That case is already in the suite.
R03-F5. A batch that preserves both results still reports both archives as
extracted; no failure text and no leftover `.zinnia-` artifacts.

## Missing batch parent (written before the tests and code)

A batch derives one destination per archive under the chosen parent. A
single-stream archive writes into the parent itself; every container archive
derives `parent/<folder>`. When the parent is missing, a container destination
has a missing parent folder and Rust `resolve_new_target` cannot stage it. A
mixed batch must not depend on archive order for that failure.

MP-F1. A batch with any container destination (a destination other than the
parent) into a missing parent is rejected before any derived folder is
inspected, before any confirm or consent, and before any 7z job starts. The
message is actionable: "The destination folder does not exist. Choose an
existing parent folder as the destination." No destination folder is created.
MP-F2. A mixed batch of a container archive and a single-stream archive into a
missing parent is rejected in both orders. The stream does not grant
missing-folder support while a container needs a subfolder.
MP-F3. An all-single-stream batch into a missing parent keeps its existing
support: no prompt, Keep both is used (Replace downgrades to Keep both and
carries no replace consent), and the parent is inspected once.
MP-F4. A synthetic contradictory inspection (parent missing while a derived
child is a directory) is rejected by the parent rule before the child is
inspected or any Replace consent is issued. This also covers both orders of a
mixed Replace batch.
MP-F5. An existing parent keeps the existing behavior for existing and missing
child folders under Keep both, Skip and Replace. Request shapes and identity
tokens are unchanged.
MP-F6. Replace for authenticated existing folders is not weakened or altered.
Backend collision and performance handling remain the backend's job.

## Existing shared destination for two single streams (R03 existing folder)

R03-F6. `notes.txt.gz` and `notes.txt.xz` with distinct payloads extract into
an existing destination that contains a preexisting `notes.txt` control. In
both archive orders the batch shows one Replace prompt, replaces the old
`notes.txt` once, and both incoming payload hashes survive: the first stream
takes `notes.txt` and the second keeps both under the Keep both name. The old
hash is gone, the selected inputs are unchanged, no `.zinnia-` leftovers remain,
and the fresh toasts are the success toast plus "Replaced 1 existing file. See
the log for each archive." Stale toasts from earlier cases are dismissed before
the run so evidence cannot come from an older case.

R03-F7. Two container archives with canonically equivalent stems, NFC
`caf\u00e9.zip` and NFD `cafe\u0301.zip`, derive destination folders that are the
same existing directory on APFS (a Unicode normalization-insensitive
filesystem). Each carries a distinct `report.txt`, and `out/caf\u00e9/report.txt`
holds an old control. With the batch's single confirmed Replace prompt, both
incoming same-name report payloads must survive somewhere under `out`, the old
control hash must be gone, both selected inputs stay byte-identical, and no
`.zinnia-` leftovers remain. The old control may be replaced once. On
filesystems that distinguish the names, deriving separate folders is also fine
as long as both payloads survive, the old hash is gone, inputs are unchanged,
and cleanup is clean. Do not assume a particular output name, folder suffix or
normalization form.

## Replace choice reset (RST)

RST-F1. After an attempted Power extraction with Replace (success or failure),
the "If a file already exists" select resets to Keep both. A failed Replace
attempt leaves the old bytes intact. The reset is implemented in
`src/archive/ops.ts`; the E2E checks the select value after an attempted
operation.
RST-F2. Every E2E run that needs Replace explicitly selects it before starting,
so the reset cannot make a later run silently use Keep both or reuse a stale
Replace choice.

## Cases in `e2e/specs/stable-replace-existing.spec.js`

- "a batch keeps a selected peer archive in both orders": R01-F1, F2, F5, F6.
  Extract `[reports.zip.gz, reports.zip]` and the reverse. Assert one Replace
  prompt, input hashes before and after, `reports 2.zip` with the gzip payload,
  and the peer's `report.txt`.
- "a split peer keeps every volume beside a single stream": R01-F3. Select
  `reports.zip.002.gz` with `reports.zip.001` and assert one Replace prompt, the
  exact gzip payload under a distinct name, `reports.zip.002` byte-identical, and
  the peer member. No uncompressed `.002` overwrite.
- "a selected hardlink alias is not overwritten": R01-F4. Assert one Replace
  prompt. Skipped only when the host cannot create a hard link.
- "two single streams into a missing folder keep both": R03-F1, F5. Assert no
  Replace prompt and that both payload hashes are present without an overwrite.
- "a file found after inspection is preserved": R03-F2, F3. The file is written
  while the encrypted archive's password prompt is open, after the
  missing-destination inspection and before commit. Assert no Replace prompt.
- "two single streams into an existing folder keep both and replace the old
  file once in both orders": R03-F6. For `[notes.txt.gz, notes.txt.xz]` and the
  reverse, with a preexisting `notes.txt` control, dismiss stale toasts, assert
  one Replace prompt, both incoming hashes present, old hash gone, the old file
  replaced once in the fresh toast, inputs unchanged and no leftovers.
- "canonically equivalent Unicode stems keep both report payloads on APFS":
  R03-F7. Build NFC `caf\u00e9.zip` and NFD `cafe\u0301.zip` in separate source
  subdirectories with distinct `report.txt` payloads and an old
  `out/caf\u00e9/report.txt` control. Assert one Replace prompt, two successes,
  both payload hashes somewhere under `out`, old hash gone, inputs unchanged
  and no leftovers, without assuming an output name or normalization.
- "a mixed batch with a subfolder refuses a missing parent in both orders":
  MP-F1, F2, F5. Run mixed container and single-stream inputs into an absent
  parent in both orders; assert the actionable error toast, no prompt, no
  destination created, inputs unchanged and no leftovers.
- "Replace resets to Keep both after a failed attempt": RST-F1, F2. Select
  Replace, attempt a corrupt archive over an existing old file, assert the old
  bytes remain and the select is Keep both afterward.

Evidence per case is written with `recordCase`: selected archives, before/after
SHA-256, confirm titles, password prompt label, toasts, activity-log tail,
destination manifest and the leftover scan. Toast assertions run only after
stale toasts are dismissed. No wall-clock threshold is asserted.
