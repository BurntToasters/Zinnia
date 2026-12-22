# Beta 6 frontend failure inventory

This inventory was written before any test or production code for the beta 6
frontend fixes. Each entry names a way the change can fail or regress, and the
Vitest case that covers it. Test names are the `it(...)` titles added or
extended in the module's existing test file.

Files: `src/app-init.ts`, `src/incoming-paths.ts`, `src/archive/mutations.ts`,
`src/archive/inspection.ts`, `src/basic/sync.ts`, `src/quick-actions.ts`,
`src/extract-window/run-core.ts`, `src/power-events/selective-modal.ts`,
`src/power-events/keyboard.ts`, `src/power-events/settings.ts`.

Tests: `src/tests/incoming-autostart.test.ts`, `src/tests/beta2-fe-boot-stop.test.ts`,
`src/tests/archive-flow.test.ts`, `src/tests/basic-ui.test.ts`,
`src/tests/quick-actions.test.ts`, `src/tests/extract-window.test.ts`,
`src/tests/selective-extract.test.ts`, `src/tests/settings-dom.test.ts`.

## Failure inventory

### 1. Startup does not wait for a backend-busy OS batch

1. F1.1: The queue waits for another window's job, and init still awaits the
   queue. `mark_main_window_ready` and the drop listener are then delayed for
   the whole job. Covered by `marks the window ready and attaches the drop listener while the launch batch waits for the backend`.
2. F1.2: The fix races too eagerly, so an idle backend skips the initial batch
   and the normal order changes (mark ready before the batch is applied).
   Covered by `keeps mark-ready after the launch batch when the backend was idle`.
3. F1.3: The wait promise never resolves, so init hangs as before. Covered by
   the same test as F1.1 (the race must return while the queue is still
   pending).
4. F1.4: After init continues, the queued batch is dropped or started twice.
   Covered by `resolves backendWaitStarted when a wait begins and still starts the queued batch`
   in `src/tests/incoming-autostart.test.ts`.
5. F1.5: A failing queue step stops reporting, or rejects init. The queue keeps
   its `.catch` and logs "Failed to process launch paths". Covered by
   `logs a failed launch batch and still marks the window ready`.

### 2. Backend wait and dialog-blocked start are silent in Basic

6. F2.1: In Basic the status line is hidden, so the wait is invisible. The
   waiting toast must show once when a wait begins. Covered by
   `shows one waiting toast when a wait begins, not on each poll`.
7. F2.2: The waiting toast shows on every poll, or when no wait happens at
   all. Covered by `shows no waiting toast when the backend is idle` and
   `shows the waiting toast once per wait`.
8. F2.3: The start is dropped for an open dialog and nothing tells the user.
   Covered by `tells the user the archives were not extracted when a dialog blocked the start`.
9. F2.4: The dialog toast also appears when the user changed the inputs. The
   drop must stay silent. Covered by `does not show the dialog toast when the inputs changed while waiting`.
10. F2.5: The toast copy drifts from the required text. Covered by the exact
    string assertions in the two tests above.

### 3. Cancel during backend preparation shows as failure

11. F3.1: Add files cancelled during preparation shows an error toast.
    Covered by `Add files reports Cancelled and no error when cancelled during preparation`.
12. F3.2: Convert cancelled during preparation shows an error toast, or its
    temp directory is not removed because `finally` no longer runs. Covered by
    `Convert reports Cancelled, no error, and removes its temp folder when cancelled during preparation`.
13. F3.3: Test cancelled during preparation returns the wrong result or shows
    a failure toast, or progress stays visible. Covered by
    `Test returns cancelled and shows no error when cancelled during preparation`.
14. F3.4: Browse cancelled during preparation returns a listing or shows an
    error. Covered by `Browse returns null and shows no error when cancelled during preparation`.
15. F3.5: The cancel check hides a real failure when no cancel was requested.
    Covered by `still reports a real Test failure when no cancel was requested` in
    `src/tests/archive-flow.test.ts`.
16. F3.6: `running` stays true after a cancelled preparation, blocking the next
    run. Covered by the `running` assertions in the tests above.

### 4. Basic destination copied into Power survives an input change

17. F4.1: A custom Basic destination copied into the hidden Power field stays
    there after the inputs change, so the next OS batch does not auto-start.
    Covered by `F4-1 moves a copied custom destination in Power to the new derived value when the inputs change`.
18. F4.2: A destination the user typed in Power that differs from Basic is
    overwritten. Covered by `F4-2 never overwrites a Power destination the user typed that differs from Basic`.
19. F4.3: An empty Basic value matches an empty Power field and writes a
    derived value into Power by mistake. Covered by
    `F4-3 does not treat an empty Basic destination as a match`.
20. F4.4: Power is reset when the inputs did not change and the Basic value is
    an explicit path. Covered by `F4-4 keeps the Power destination when the inputs did not change`.

### 5. Test then extract with several archives

21. F5.1: With two or more inputs, the action still tests only the first and
    then extracts all. Covered by `does not run test-then-extract with more than one archive`.
22. F5.2: The feedback line is missing or does not match the required text.
    Covered by the same test (exact text assertion).
23. F5.3: One input stops working. Covered by `runs test-then-extract for a single archive as before`.

### 6. Retry keeps the failed heading and title

24. F6.1: Retry leaves `h1` at "Extraction failed" and the title at
    "Zinnia: Failed" during the new attempt. Covered by
    `R6-1 restores the running heading and title when Retry starts`.
25. F6.2: "Choose another folder" has the same problem. Covered by
    `R6-2 restores the running heading and title when Choose another folder starts`.
26. F6.3: The reset happens after the first await, so the failed heading shows
    during the start. Covered by the synchronous check in the Retry test.
27. F6.4: The reset text differs from the first-attempt values in
    `src/extract.html`. Covered by asserting "Extracting" and "Zinnia: Extracting".

### 7. Selective modal closes while its run starts

28. F7.1: An overlay click closes the modal while `state.running` is true.
    Covered by `keeps the selective modal open for an overlay click while running`.
29. F7.2: Escape closes the modal while running. Covered by
    `keeps the selective modal open for Escape while running`.
30. F7.3: The Close or Cancel buttons close the modal while running. Covered by
    `keeps the selective modal open for Close and Cancel while running`.
31. F7.4: The guard blocks closing when idle. Covered by
    `still closes the selective modal for overlay, Escape and Close when idle`.
32. F7.5: The run's own close at start stops working if the guard is placed in
    `closeSelectiveExtractModal`. Covered by `runs selective extraction for selected entries` (its existing close assertion).

### 8. Reset settings while a quick-extract job runs

33. F8.1: Reset discards settings, clears logs or relaunches while a job runs.
    Covered by `refuses to reset while the backend reports a running job and touches nothing`.
34. F8.2: The `is_7z_running` check throws, and the reset goes ahead anyway.
    Covered by `treats a failed busy check as busy`.
35. F8.3: The busy check runs before the user confirms, or after the discard.
    Covered by `does not check the backend unless the reset is confirmed`
    (no discard before the check).
36. F8.4: Reset is refused when the backend is idle (regression). Covered by
    `resets normally when the backend is idle`.
37. F8.5: The shared helper changes the auto-start rule, so a rejected poll
    stops counting as idle for OS batches. Covered by the existing T9 test
    `treats a rejected poll as idle` in `src/tests/incoming-autostart.test.ts`.
