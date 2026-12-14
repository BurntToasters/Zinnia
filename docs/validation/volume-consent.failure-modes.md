# Volume-family consent failure inventory (R02)

Scope: a Create (compress) or Convert operation whose output base names a
7-Zip volume family (`bundle.7z` plus contiguous `bundle.7z.001`,
`bundle.7z.002`, ...). The native Save picker approves one name. The commit
backs up and removes every member of that family. R02 is the gap between the
name the person approved and the set the transaction retires.

Two rules govern every path:

1. No member of the affected output family is retired unless the confirmation
   the person saw named the whole set. A base-only native approval covers the
   base, not sibling volumes.
2. No selected input family and no Convert source family may be retired by the
   output family, even when a picker or confirmation approved the output name.
   Rust decides this; the UI prompt is not the enforcement.

## Selection and confirmation

The output selection snapshot is the only source for both the token and the
preview. One snapshot produces the token, the affected count and the bounded
extra-path list; splitting those into two reads would let a volume change
between the prompt and the hash.

- **absent**: the family is empty. No prompt and no destructive risk.
- **base only**: one member, the approved base. A native Save needs no second
  prompt. A typed Power path keeps its existing Replace prompt.
- **base plus volumes**: the base approval does not cover the siblings. Create
  must ask once, naming the extra members; Convert must do the same. Cancel
  stops before any 7z run.
- **volumes without a base**: the base is new, but the siblings are still
  retired. The same explicit confirmation applies and the message must not
  claim the base exists.
- **`.2024` or another numeric suffix**: not a volume. `archive_family` walks
  contiguous `001..` only, so an unrelated `.2024` must survive untouched and
  must not broaden the preview.
- **update**: no new prompt. Existing update semantics and the single-member
  refusal stay as they are.

## Failure modes written before the tests and code

F1. Basic Create uses the native Save result as blanket consent. With a
nonempty family token it goes directly to `run_7z`; extra volumes are retired
without an app-level confirmation. (Reported symptom.)
F2. Power Create prompts only that "an archive already exists" at the base. The
prompt does not name the extra volumes, so approval does not cover them.
F3. A dismissed or declined volume confirmation still starts the run, or the
script continues after Cancel.
F4. The prompt lists one set while the run hashes another. A volume created or
removed between the two reads is not what the person approved.
F5. A volume appears or disappears after confirmation but before publication.
The commit must recheck the exact family paths and each member's bytes, not only
the base.
F6. Convert treats the save-dialog choice as consent for extra output volumes.
F7. Convert saves over its own source family. Browsing `bundle.7z.001` and
choosing `bundle.7z` must be refused even though the strings differ.
F8. Create output family overlaps a selected input family: a split part, the
base, a legacy RAR part set, a ZIP part set, or a hard-link alias with another
name. Native Save or the Replace prompt must not override the refusal.
F9. Broad prefix matching treats `.2024`, `.1000` gaps or an unrelated numeric
file as a volume, or blocks a create because of it.
F10. A confirmed single file gets a redundant second prompt after native Save.
F11. Update gains the new volume prompt or loses its existing single-archive
refusal.
F12. The token passed to `run_7z` is recomputed after the prompt, so it no
longer names the previewed snapshot.

## Test map

Rust (`src-tauri/src/process/staging/plan.rs` and `commands.rs`):

- T1 token and preview come from one snapshot; preview is bounded; base-present
  and base-absent families differ correctly.
- T2 `.001`/`.002` are the family and `.2024` is not.
- T3 Create refuses a selected `.001` whose output family contains it.
- T4 Create refuses a hard-link alias of an output volume (Unix).
- T5 Create refuses a legacy RAR or ZIP part set that overlaps the output
  family.
- T6 Convert refuses an output base inside the source `.001` family.
- T7 Convert allows an unrelated output and a selected input outside the
  output family.
- T8 a volume added or removed after the token is rejected by the existing token
  check.

Frontend (`src/tests/archive-flow.test.ts`):

- T9 `runActionAfterNativeSave` with extras asks once, names the extras and
  stops on decline without running 7z.
- T10 `runActionAfterNativeSave` with a base-only family asks nothing and
  passes the exact token.
- T11 typed Power Create with extras asks once with the same token.
- T12 update mode adds no volume prompt.
- T13 Convert with extras asks once; decline stops before extraction; accept
  passes the token from that snapshot to recompression.
- T14 Convert with a single family asks nothing extra.

E2E (`e2e/specs/release-safeguards.spec.js`, native pickers):

- T15 Basic Create over `.001`/`.002`: decline preserves every hash; accept
  replaces the family and leaves a `.2024` control untouched.
- T16 Basic Create to a base-only existing file: no second confirm title.
- T17 Convert `bundle.7z.001` to `bundle.7z`: refused; every source hash
  unchanged.
- Each case writes pre/post SHA-256 maps and the recorded dialog titles.
