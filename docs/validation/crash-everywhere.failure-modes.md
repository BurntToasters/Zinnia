# A crash before every file operation

`npm run test:crash-everywhere` ends the app right before file operation 1, 2, 3 and so on of a
job, until the job is done. After each crash the app starts again, and the job must be complete or
must never have happened. The crash cases of the E2E suites stop at places that somebody has
chosen. This tool finds the places that nobody thought of. It runs on macOS only, because it puts
a small library into the app that counts the file operations (`DYLD_INSERT_LIBRARIES`).

```
npm run test:e2e -- --only main        # builds the app that is tested
npm run test:crash-everywhere          # everything
npm run test:crash-everywhere -- replace replace-split@exFAT replace:60%
```

`@exFAT` and `@FAT32` put the job on a virtual drive. `:60%` ends the job at 60% of its operations
and then the recovery of the next start before each of its own operations. The result is in
`coverage/crash-everywhere/result.json`, together with the folders of every position that had a
problem.

Run it after a change to the engine: `process/commit`, `process/recovery`, `process/journal`,
`process/staging` or `fs_secure`.

## What a job can do wrong

W1. After the start the folder is neither as before the job nor as after it.
W2. The start asks the user, although nobody else has changed a file.
W3. A hidden file stays, in the folder or in the cache, or it is still noted for later.
W4. The next job is refused, or it changes the result of the stopped one.
W5. The app said that the job is done, and after the crash the job never happened.

## How the tool could miss that

T1. The library is not in the app, so nothing is counted and nothing is stopped. Every position
would pass. The first run without a crash must have counted operations.
T2. The app is not stopped, because the job had fewer operations than in the first run. Such a
position says nothing. It is repeated, and after the third time it counts as a problem.
T3. The app is older than the code. The tool refuses to start then. It must not refuse a new app
only because a test has changed or the terminal has other variables than the one that built it.
T4. The app gets the folders of the person who runs the tool. Every start needs a test profile.
T5. The check asks the page before it is loaded, and reports a problem that does not exist.
T6. A virtual drive stays connected after an error.
T7. Files get other times in every run, so a packed TAR has another content each time.
T8. The job fails already without a crash, for example because the page has changed. Then the folder
stays as it was, and every position would pass. The first run must show the text that belongs to
the job.
T9. A failed or cancelled job leaves a changed folder, and this counts as "after the job" from then
on. For such a job only the state before it is right.
T10. The start changes the folder of a finished job. The state after the job must be read before the
next start.

Not covered: a crash while 7-Zip writes, because only operations of the app count (the pause
points of the E2E suites do that), and what a power cut does to files that were not flushed yet
(`written-to-disk`).
