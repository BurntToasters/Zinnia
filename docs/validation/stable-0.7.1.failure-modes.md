# 0.7.1 failure inventory

Failure cases recorded before the tests and code of the 0.7.1 fixes. Each group
names the E2E suite that covers it. A case without a test is marked as a gap.

## Closing or quitting during a quick extract

Suite: `quick-extract-stop`.

Q1. The user closes the quick extract window while it works. The close is held
back, the window asks through a native dialog it has no permission to open, and
nothing happens: no question, no close, no error.
Q2. The same for Quit. The app neither asks nor quits.
Q3. The question opens in a window that is minimized or behind another window,
so quitting from the main window still looks ignored.
Q4. Declining stops the run, or leaves Cancel disabled.
Q5. Accepting closes the window before 7-Zip has stopped, and a stage or a
recovery journal is left behind.
Q6. The run does not stop in time. This window has no toast area, so the failure
is invisible, and the window stays on "Cancelling" with every button disabled.
Q7. The message from Q6 stays beside a later "cancelled" or "complete" result.
Q8. A second close or quit while the question is open opens a second question or
answers the first one.
Q9. A password prompt is already open in that window. A question that could not
be shown must count as "keep running", never as "stop". Gap: read in code only.
Q10. The question cannot be opened in the main window. The rejection must be
logged and the run must go on. Gap: read in code only.
Q11. The main window loses its native question. Covered by `audit-lifecycle`.
Q12. 7-Zip ends because it needs a password while the question is still open.
Both share one dialog, so the password prompt cannot open, and the extraction
ends as cancelled although the user chose to keep it running.
Q13. The extraction finishes behind the question, and another window starts a
job. The user then accepts. The stop is refused, because the job belongs to the
other window, and this window stays open with every button disabled.

## Password input that 7-Zip does not wait for

Suite: `password-race`.

P1. 7-Zip answers without needing the password and exits before Zinnia writes
it. The thread that waits for 7-Zip has closed the pipe by then, so the job
fails with "Could not open 7-Zip password input." although 7-Zip succeeded.
P2. The pipe stays open after a failed or cancelled start, so 7-Zip waits for
input until it is killed.
P3. The write blocks on a full pipe. Cancel and the ten second limit must still
stop 7-Zip.
P4. A closed pipe hides a wrong password. The exit status of 7-Zip decides, and
the user must still be asked again. Covered by `audit-password`.
P5. A job without a password gets an open input and 7-Zip waits for an answer.
Its input must stay closed.

## A drive that disappears during a job

Suites: `drive-loss` (macOS disk image, while 7-Zip works, after it is done, and
during the safe copy of the archive), crash case `extract-rolled-back-parent-missing` (all platforms). Two
Rust tests named `*_missing_drive_*` cover the rollback on all platforms.

D1. The destination drive disappears during an extraction. 7-Zip fails. The
unpublished stage cannot be removed because its folder is gone, so the operation
slot stays taken and every later job in this session is refused.
D2. After a restart the journal says "rolled back", the cleanup fails on the
missing folder, and Zinnia refuses every job without an Accept button.
D3. The fix forgets the stage, and it stays on the drive for good. Its pending
record must remain, so a later start removes the stage once the folder is back.
Known limit: a stage with recovery files of an interrupted merge stays too.
D4. The fix treats an unreadable folder as cleaned while an original may wait on
that drive: an archive that was being replaced, or an interrupted Replace. These
must keep the journal and offer Accept. Covered by
`create-mid-promotion-parent-moved` for the archive.
D5. The fix skips a stage that is reachable but changed. That must stay a
refusal.
D6. The drive disappears while a new archive is written. Nothing is published
and no original was moved, yet the slot stays taken for the session. The same
happens when 7-Zip had already finished and only the last step finds the folder
gone.
D7. The drive that holds the source archive disappears. The input snapshot
beside it cannot be removed, and the slot stays taken although the destination
is fine. When 7-Zip was already done, a complete extraction is thrown away.
D8. The user sees only the cleanup failure and not that the job failed.
D9. The mount folder remains after the drive is gone, so the parent is there but
empty. This counts as cleaned and drops the pending record, and the stage stays
on the drive. Since 0.8.0-beta.1 the empty folder is recognized by its drive, which is
not the one of the stage (S39 in `v080-engine.failure-modes.md`).
D10. The drive comes back with another device number, so the identity of the
stage no longer matches. The stage must then stay. It is never removed by its
name alone. Since 0.8.0-beta.1 it is removed when it still has its file number
(S27 and S28 in `v080-engine.failure-modes.md`).
D11. The drive disappears while Zinnia still prepares the job, for example
during the safe copy of the archive. The next job then needs a restart.
D12. The system lists a pulled drive for a moment longer (Linux), or a network
share comes back between two cleanup steps. The folder then looks reachable
although the stage was not removed, and the slot stays taken until a restart.
The same happens when the drive disappears in the moment in which a stage moves
into its destination. Known limits, not observed.
D13. After a restart the system answers with another error than "not found", for
example an empty card reader that keeps its drive letter. The rolled-back job
then asks for Accept, and Accept forgets the stage on the drive.
D14. The size check notices the missing folder before 7-Zip ends. The user then
sees a bare system error, such as "No such file or directory", instead of the
message about the drive.

## A missing stage and a changed destination

Suite: crash case `extract-before-promote-stage-changed`.

S1. The stage is gone and another folder has its destination name. Zinnia
refuses every job and says the state cannot be accepted. A user who deleted the
original folder has no way out.
S2. Accept changes, moves or deletes something in that folder.
S3. Accept is offered, but the check at the click uses the rule for an unchanged
destination and refuses.
S4. The text does not say that the folder was left as it is.
S5. A job runs before the user has accepted.
S6. A link or a file at the destination name becomes acceptable too. That must
stay a refusal. Covered by the existing Rust tests.
S7. The app replaces the recovery text with the general hint for a missing file.

## A name that Zinnia logged but never published

Suites: crash cases `extract-mid-batch-user-file` and
`extract-replace-mid-batch-user-edit`.

U1. Zinnia logs up to 256 names, then moves them one by one, and stops in
between. Before the next start a file appears at a name that was logged but not
reached. Recovery calls it a changed file and cannot finish without Accept.
U2. The case above depends on the order in which the file system lists names, so
the test passes on one system and fails on another. The test must read the log
and choose one logged and one unlogged name.
U3. The relaxed rule moves or deletes the user's file.
U4. The relaxed rule is applied although the staged file is missing or changed.
The target may then be Zinnia's own file with user edits. That must stay a
conflict.
U5. A copied file whose temporary copy is missing may have been published. That
must stay a conflict.
U6. The verified temporary copy of an unpublished file is left behind.
U7. The rollback in the running app reports "rollback also failed" for the same
state and keeps the job blocked.
U8. The names after the unreached one are not rolled back.

## Small archives that expand a lot

Suite: `small-archive-expansion`.

Z1. An archive that expands more than 1000 times is refused, even when Zinnia
made it. 100 MiB of zeros is 15 KB as `.xz`.
Z2. The same for a format that does not declare its size (`.bz2`). There the
scan during the run or the final check stops it.
Z3. The new minimum removes the protection. A tiny archive that declares more
than 1 GiB must still be refused before anything is written.
Z4. The minimum overrides the free space limit. On a small volume the free space
limit must still win.
Z5. The message names the wrong limit.
Z6. Small sizes are shown as "0.0 GiB" or "0.0 MiB".
Z7. A large archive gets a different limit than before.

## Bringing the main window back

Suite: `main-window-relaunch`. The packaged check in `docs/QA-CONTEXT-MENUS.md`
stays necessary, because the E2E build runs without the single instance plugin.

W1. Zinnia is minimized. Sending files to it adds them, but the window stays
minimized (Windows).
W2. Zinnia is running. Starting it again does nothing (Windows, Linux).
W3. The restore changes a maximized window to a smaller one.
W4. A second start while only a quick extract window is open closes that window,
or Zinnia exits when the extraction ends although its main window is open. The main
window that was opened again must also take files.
W5. A background E2E run takes the focus. Gap: read in code only.
W6. A Finder request without usable paths opens the main window on macOS. Gap:
read in code only.

## Created and accessed times

Suite: `timestamps-option`.

T1. The option makes 7-Zip fail for `.gz`, `.bz2` and `.xz`.
T2. The option does nothing for `.tar`, but promises to store the times.
T3. The option no longer works for `.7z` or `.zip`.
T4. A preset, a restored value or the Basic workspace turns the option on for a
format without support. The command must not contain it in any case.
T5. Convert keeps the option from a previous format.
T6. The disabled option does not say why.

## Compressed TAR in Basic

Suite: `basic-compressed-tar`.

B1. Basic unpacks the outer layer twice: once to look for encryption and once to
extract.
B2. The first pass shows no progress and offers no Cancel.
B3. An encrypted 7z that is named `.tar.gz` is no longer asked for its password
before the run. The run must ask instead, or explain the wrong name.
B4. The names that skip the check differ from the names the backend unpacks in
two steps.

## Check now

Suite: `update-channel-check`.

N1. The user picks Beta and presses Check now. Zinnia checks the saved channel
and says that this is the latest version.
N2. The check saves the picked channel.
N3. The automatic check or the menu command uses a channel that was picked and
then discarded.
N4. An update that was found on one channel is installed for another. Covered by
`src/tests/updater.test.ts`.
N5. Another channel is picked while a check runs. The second press is dropped,
so the answer belongs to the channel that was picked before. With three quick
presses the answer still has to belong to the channel picked last.
N6. The user picks Beta, presses Check now and then discards the change. The
beta stays on offer, or its download goes on, and one click installs it.
N7. The user picks Beta, presses Check now and then saves Beta. Saving throws the
beta away that was just found.
N8. The user saves while that check or download still runs. It ends without a
word, and the status stays on "Downloading update".

## FAT32 and exFAT drives

Suite: `fat-drives`. It uses virtual disks, with `diskpart` on Windows and
`hdiutil` on macOS. Linux has no case.

V1. Windows takes the file ID on a FAT file system from the place of the
directory entry, so a rename can change it. Zinnia then reports an error
although the files are in place, and refuses every later job. Read in the
Windows documentation, not seen yet.
V2. The same happens when files are added to an existing folder.
V3. The same happens during Replace, and the old file is lost.
V4. The same happens for a new archive or for files added to an archive.
V5. The same happens for the private copy of an archive that is on the drive.
V6. An empty file behaves differently from a file with content, because it has
no place on the disk.
V7. The suite skips itself on the Windows CI runner, so nobody notices that
nothing was tested. On CI it must fail when it cannot create the disk.
V8. The suite leaves a virtual disk attached.
V9. `diskpart` fails because another `diskpart` ended less than 15 seconds ago.
Microsoft documents that limit.

## Release tooling

G1. The benchmark needs a beta tag of the same version, so a patch release
stops with "No beta tag exists for 0.7.1."
G2. The fallback hides a missing beta for a new minor version. Only a patch
release may use a stable tag.
G3. The fallback picks a later version, another minor version or a beta.
G4. The Windows benchmark keeps the output of every iteration until the end and
fills the disk.
G5. Deleting that output counts as measured time, or removes something that a
later step still reads.
G6. A cleanup limit of ten seconds fails a good commit on a slow runner.
G7. `sync-version` changes the version but not the metainfo file, so CI and the
release VM build different files.
G8. A new push to `main` cancels the CI run of a release commit.
G9. A test helper compares Windows paths with `/`, a layout test fails on one
pixel, or a toast timer runs after its test ended.
