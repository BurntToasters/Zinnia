# Batch publication failure inventory

Scope: a Power batch of more than one archive whose jobs publish into one
shared existing destination folder (for example `notes.txt.gz` and
`notes.txt.xz` into the same folder that already existed at inspection), and
the non-destructive batch fast path that skips a full input recheck when no
overwrite is possible. The existing R01/R03 input inventory is in
`docs/validation/batch-replace.failure-modes.md`; this inventory covers the
publication-time policy that keeps one batch job from publishing over another
job's result.

Two rules govern every case:

1. A batch job may replace only the exact originally approved top-level regular
   file name, with the captured identity, length and modified time still live,
   and only once per batch. A file that appeared later, a file created by an
   earlier job in the same batch, a file with another name sharing an original
   inode (a hard-link alias), and an earlier job's replacement are never
   overwritten. Both actual payloads survive; the later publication is renamed
   by Keep both.
2. A batch job with no possible top-level overwrite is published with
   Keep both. No input family rescan is needed because Keep both cannot
   destroy an input or a late file. A destructive Replace is never returned
   without a live recheck of every selected input family and the approved
   destination identity.

## Failure modes

BP-F1. `notes.txt.gz` and `notes.txt.xz` both expand to `notes.txt` into the
same existing folder. The first job publishes `notes.txt`; the second sees the
first job's publication at that name and must use Keep both, preserving both
payload bytes under distinct names. It must not treat the earlier publication
as the original approved file.

BP-F2. The same streams expand to an embedded output name that differs from
the input stem (`actual-output.txt`, or nested path handling). Collision
checking uses the actual staged entry names, never a name derived from the
stream's archive name. The second payload is still preserved.

BP-F3. The shared folder already contained `notes.txt` at inspection. Exactly
one job may replace that original file. The approved name is consumed for the
batch after successful revalidation, even if a filesystem later reuses the old
inode; a second job targeting that name must Keep both. A planner allowlist
carries the exact full target path and identity so a new object at that path
is not replaced merely because its inode matches some other original parent
entry.

BP-F4. The shared folder already contained two distinct files, `a.txt` and
`b.txt` at inspection. A batch with one job targeting each may replace both
originally existing files because each exact name still matches its captured
identity, length and modified time. Consuming `a.txt` must not block `b.txt`.

BP-F5. A new file appears in the shared folder after inspection, or an earlier
job creates a file that was absent at inspection. A later batch job targeting
that name must Keep both, because the exact name was not in the original parent
snapshot.

BP-F6. A file that did exist at inspection is replaced with a different object
before a job publishes. Its live identity, length or modified time no longer
matches the snapshot, so the job must Keep both; the new object is preserved.

BP-F7. The shared folder had a nested directory or a staged entry is a
directory, symlink or special node. The shared-parent snapshot does not approve
nested files or non-regular outputs. The job must conservatively downgrade to
Keep both.

BP-F8. The parent snapshot cannot be captured completely: the directory read
hits its entry bound, an entry identity cannot be read (special node or link
race), or the parent changes while it is scanned. Any collision in that state
must downgrade to Keep both. An empty snapshot or an incomplete snapshot never
authorizes Replace.

BP-F9. A batch job into a separate child folder has a top-level collision and
is eligible for Replace. Before returning Replace, every selected input family
must still match the approved capture, including volumes, hard-link aliases and
selected symlink entries. A changed peer, removed volume, renamed volume or
changed input identity refuses publication instead of being skipped. A planner
without an approved target retains normal like-for-like Replace behavior.

BP-F10. A batch job with no top-level collision at publication (all staged
names are absent or no staged entry exists) uses Keep both and checks only the
destination identity. If a file appears at a target after this decision,
Keep both publishes beside it instead of replacing it. A changed input family
does not force a destructive decision because nothing is overwritten.

BP-F11. The destination folder is moved, replaced by a new directory at the
same path, or changed from a directory to a file/link. Both the destructive
and the Keep-both fast path must refuse with a destination error.

BP-F12. A missing destination at inspection never grants Replace. A witness
token issued for a missing/invalid parent cannot authorize a later destructive
batch; at most it yields Keep both, and only after the live destination
identity checks pass.

BP-F13. Batch inspection tokens are fresh, opaque, 64 lowercase hex tokens
shaped like the existing wire token. Repeating inspection with the same
selection and folder yields a new token. Old/evicted/unknown batch tokens are
refused; batch tokens are bound to the captured input token, the selection
verified at publication, and the inspected parent destination token. Token
records, consumed shared-name lists and used folder-identity lists are
bounded; token records are immutable except for those bounded usage lists.

BP-F14. A single archive or direct extraction keeps the existing
`verify_at_publication` path and token shape, and emits no approved replacement
target. No fresh-token registry is needed for single-input approvals, and the
existing capture/verify tests remain unchanged.

BP-F15. Batch shared-parent metadata is bounded and fresh per inspection; no
global queue grows without bound. A batch of more than one archive with no
shared single-stream destinations does not snapshot the parent directory
contents at all. Parent snapshots hash no file bytes; they capture metadata
only, keyed by exact entry name.

BP-F16. For multiple shared streams, only one top-level regular-file result is
destructive-eligible. Multiple top-level entries, directories, links, special
nodes or unknown metadata downgrade to Keep both. No blanket `._*` sidecar
exemption is applied when counting or checking top-level entries.

BP-F17. Planning enforces the approved target: exact full requested target
path equality, regular-file like-for-like, identity matching both the directory
entry identity and the held no-follow file identity. Other original names or
inodes are not approved by a blacklist; they simply fail the allowlist. The
same approved target is not reused for a second job even when the inode is
reused or the earlier file remains unchanged.

BP-F18 (R03-F7). Two different archives whose stems differ only by Unicode
normalization (NFC vs NFD, for example `café.zip` and `cafe\u{301}.zip`) both
map to one already-existing child destination folder on macOS. The first job
publishes a non-colliding `report.txt` with Keep both into that folder; the
second job then collides with that first publication. The later job must use
Keep both too, not Replace the first result, because both jobs share the same
actual destination folder identity even though their destination token
spellings/paths differ. Per-inspection tracking is bounded, uses the folder's
filesystem identity derived together with the validated destination token (not
a separate identity lookup), and marks the folder used on both no-collision and
collision batch paths. A collision path still revalidates every selected input
family before claiming or rejecting the folder, including when the folder was
already used.

BP-F19. A shared-parent approved original file is in-place edited after the
metadata precheck but during the expensive full input-family revalidation. The
same inode remains, but length or modified time changes. The approved target
carries the original length and modified time, and planning rechecks both
against the directory entry and the held no-follow file handle before hashing
content for a nonempty file. A mismatch, missing modified time, wrong name or
identity downgrades to Keep both instead of replacing the edited file. Empty
approved files remain empty (`empty = true`), keep the exFAT empty journal
identity rule, and are verified through the held handle without content
hashing; nonempty files still fingerprint once at planning and nothing is
hashed during inspection.

BP-F20. During multi-input inspection, if parent folder A is swapped to B just
for destination token calculation and then restored to A before a separate
folder-identity lookup for snapshot validation, a snapshot of A could be
attached to a token for B. The destination token and folder identity must be
derived together from one `destination_binding(checked)` resolution, and the
snapshot's parent identity must be compared with the identity that actually
provided the token; any mismatch marks the snapshot incomplete and clears it as
before. A non-directory inspection still yields no destination token.

## Design

- `inspection_payload` keeps the same JSON keys (`status`, `destinationToken`,
  `inputToken`) and 64 hex token shape. For a selection of one input it keeps
  returning the deterministic `capture_inputs` token. For a selection of more
  than one input it mints a fresh random 64-hex inspection token and stores a
  small record in a bounded FIFO registry:
  - the deterministic captured input token and a cheap selection fingerprint,
  - the inspected parent destination token (when the inspected destination was
    a real directory),
  - whether more than one selected input is a single-stream archive,
  - if so and the inspected destination was a directory, a bounded map keyed
    by exact original top-level name containing only regular-file identities,
    lengths and modified times (no content hashing). Incomplete scans clear the
    map and fail closed,
  - a bounded list of exact shared names already approved once in this batch,
  - a bounded list of actual destination folder identities already used by
    non-shared batch jobs.
- `publication_policy` keeps direct/single behavior by delegating to
  `verify_at_publication` and emits no approved target. For a batch it looks up
  the fresh inspection record and validates the live destination token. A token
  issued when the inspected parent was missing/invalid is never destructive.
- For a batch into a shared parent with multiple single-stream destinations,
  the stage must contain exactly one top-level entry and it must be a regular
  file (no `._*` exclusions). The live destination must be a regular file whose
  exact name maps to an original snapshot entry, and whose identity, length and
  modified time still match. If everything matches, all selected input
  families and the destination token are rechecked live and the live target
  metadata/identity is rechecked; only then is the exact name consumed for the
  batch (once even if inode reuse later occurs) and `Replace` returned with
  `Some(ApprovedReplacement { path, identity, len, modified })` carrying the
  exact target path, original identity, original length and original modified
  time. Other snapshot names are not added as a protected blacklist; the
  planner allowlist is authoritative for this target.
- For a batch into child folders (or a single shared-parent stream in a mixed
  batch), the stage is scanned for top-level collisions with no `._*`
  exclusions. Live destination validation returns the actual folder identity
  from the same binding that produced/validated the destination token. Every
  non-shared batch job reserves that folder identity in the bounded
  per-inspection used-folder list on both paths: a no-collision/uncertain job
  reserves it while publishing with Keep both, and a collision job revalidates
  every selected input family first and then claims the folder, returning
  Replace only on the first claim and Keep both for a duplicate folder (even
  when path spelling differs, such as NFC/NFD). No extra fields are serialized
  to the UI. Producer target is `None` in all normal non-shared cases.
- `commit_cleanup` accepts the fifth `approved` argument and passes it into
  `ExistingRules`. `ApprovedReplacement` is one named struct re-exported from
  `commit`, storing the exact target path, original identity, original length
  and original modified time. `commit_cleanup_at` keeps its existing test-call
  shape and passes `None`. In `replaceable_existing`, an approved target
  permits Replace only when the exact full requested target path matches,
  source/target are regular files, original modified time is present, directory
  entry length and modified time match, the held no-follow handle (opened
  before hashing) has matching identity/length/modified time, and the entry
  identity still matches the held identity before hashing. Path metadata and
  identity are rechecked after hashing as well before the replacement is
  accepted. Empty approved files stay empty and retain the exFAT empty journal
  identity rule with no content hashing; nonempty approved files fingerprint
  once from that held handle. Any mismatch downgrades to Keep both. Protected
  identities still exclude inputs. Without an approved target, the previous
  like-for-like Replace rules are unchanged.

## Residual cost and limits

- Child-folder batch collisions always pay a full live recheck of every
  selected input family, including later Keep both collisions in an already-used
  destination folder. Shared-parent destructive jobs also recheck every input
  family. That is the residual O(jobs x selected input families) cost and is
  required so a destructive or folder-claim decision never trusts stale
  approval state. The no-collision/uncertain path avoids that filesystem
  rescan. Parent snapshot capture is bounded metadata-only work.
- Parent snapshots are bounded by `MAX_REPLACE_SHARED_PARENT_ENTRIES` entries;
  larger or unreadable parents make the snapshot incomplete and all
  shared-parent collisions downgrade to Keep both. Stage scans are bounded by
  `MAX_REPLACE_STAGE_ENTRIES`; the shared-parent path needs exactly one entry.
- The fresh-token registry is bounded by `MAX_REPLACE_BATCH_INSPECTIONS`
  records and evicts oldest records first. Consumed shared names and used
  non-shared batch folder identities are each bounded by `MAX_REPLACE_INPUTS`.
  All jobs in a batch share one token; only those bounded usage lists change,
  monotonically, and never authorize a new name or folder replacement.
- A kept-both outcome intentionally does not report a Replace count; both
  archives still report success and both payloads remain present.
