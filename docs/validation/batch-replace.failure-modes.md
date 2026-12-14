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

Evidence per case is written with `recordCase`: selected archives, before/after
SHA-256, confirm titles, password prompt label, toasts, activity-log tail,
destination manifest and the leftover scan. No wall-clock threshold is asserted.
