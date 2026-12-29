# 0.8.0 engine failure inventory

Failure cases recorded before the tests and code of the 0.8.0 engine work. Each
group names the E2E suite that covers it. A case without a test is marked as a
gap.

## Finished files that are only in memory

Suite: `written-to-disk` (virtual disks; on Linux only where the test may connect drives). The suite copies the
raw disk right after the result is shown and connects that copy, which is what a power
cut leaves.

On Windows, a file can only be flushed through a handle that may write to it.
Zinnia opens finished files for reading, so every flush is refused, and the
refusal is ignored. A power cut in the next seconds can leave a file of the right
size with no content.

W1. An archive is updated or replaced. The new archive is still in memory when
the old one is deleted. After a power cut both are gone.
W2. Replace: the old file is deleted while the new one is still in memory.
W3. A new folder is reported as finished while its files are still in memory. The
user deletes the archive.
W4. The renames are still in memory when the recovery journal, which can be on
another drive, says that the job is committed. Recovery then deletes the old file
although the new one never reached its name. Gap: the disk is not cut off between
the two writes.
W5. A file from the archive is read-only, so it cannot be opened for writing. It
must be flushed, and it must stay read-only.
W6. Another program holds a file open and does not allow writing. The job must not
fail because of the flush.
W7. The file system has no cheap flush (FAT32, exFAT, network shares). Each file
needs a full flush there.
W8. A real write error during a flush is ignored. It must fail the job, and the old
files must stay. Gap: no virtual disk here returns such an error on request.
W9. Every file waits for the drive on its own, so an archive with 10,000 small
files takes minutes longer.
W10. The flush changes the modification time of a file.
W11. FAT32 and exFAT on Windows: the flush of a folder does something only for the root
folder of the drive. For a job in any other folder, the renames stay in memory. After a
power cut the files still have their hidden names, and the archive is gone.
W12. The same drives on a Mac. The suite ran only on APFS there.
W13. FAT32 on Linux: after a rename the disk has the new name, but an empty file under it.
Linux writes the size and the place of the content only together with the file itself, up to
30 seconds later. Zinnia flushes the folder and not the file, and then deletes the old copy.
When the stick is pulled out in that time, everything of the job is lost: a new archive, an
updated one, a Replace, and each file that was added to an existing folder. ext4, btrfs,
exFAT and both NTFS drivers do not need this.
W14. The remedy for W13 writes everything on the drive. In a loop over many folders or files
that takes minutes.
W15. An old archive is put back, by the job itself or by the next start, and then the record of
the job is deleted. Nothing flushes the name of the archive in between. After a power cut it can
have its hidden name again, and nothing knows about it any more. No suite, because it takes a
failed job and a power cut in a row.
W16. The undo of a Replace flushes the folder after each file. On FAT32 with Linux each of these
flushes writes everything on the drive (W14), so a large undo takes minutes. No suite measures it.
W17. NTFS writes the content of each small file, its entry and the log of the drive, and all that for one
file after the other. A drive that is slow or busy needs 7 ms for each file, so an archive with 2,000
files takes 15 seconds longer. The entries are in the log, and the last flush of the job saves it anyway.
W18. The files that a conversion unpacks are deleted as soon as the new archive has them. Zinnia waits
until they are on the drive, which takes long for a large archive. No suite measures it, only the
benchmark.

## Files that appear in a folder that was just published

Suite: `published-folder-touched`.

After a new folder has its final name, Zinnia reads every byte in it again and
compares it with the first check. For a large archive this takes seconds, and the
folder is already visible.

T1. Finder writes `.DS_Store` into the folder during that second check. The
extraction is complete, but it ends with an error, and the recovery journal
blocks the next job.
T2. The user or a sync program adds, opens or edits a file in the folder at that
moment. Same result.
T3. The same for a new subfolder that is published into an existing folder. There
the finished subfolder is moved back.
T4. The second check is dropped, and a folder that was swapped for another one
between the check and the rename is accepted. The object at the final name must
still be the one that was checked.
T8. A staged file changes between its check and its rename, and is published anyway.
Its size and its modification time are compared right before the rename. Covered by
the Rust test `batch_source_change_after_journal_is_refused`.
T5. A file system gives the object a new ID when it is renamed (FAT32 on Windows).
There the content must be compared, or every job on such a drive fails. Covered
by `fat-drives`.
T6. Recovery loses the content record it needs to tell a finished file from a file
that the user edited. The journal must keep it. Covered by the crash cases in
`e2e/recovery-plan.json`.
T7. Replace reads every old file four times: to record it, after it was moved
aside, before it is deleted, and once more while it is deleted. The second and the
third check go. An old file that another program changed after it was recorded must
still not be deleted. Covered by the Rust tests of the batch merge.

## FAT and exFAT drives on Windows

Suite: `fat-drives` (virtual disks; seen failing on the 0.7.1 commit in CI).

Windows has no file IDs on FAT32 and exFAT. It makes one from the place of the
directory entry, so every rename changes it. Zinnia compares IDs after a rename to
prove that a file is still the same one. macOS uses the first cluster of the file
instead, which stays the same.

D1. Extraction into a new folder ends with an error after the last rename, although
every file is there. The recovery journal then blocks every later job. This is the
case that CI found.
D2. Zinnia renames a file of its own before it deletes it, and then refuses it. Old
files of a Replace, the private copy of an archive and the recovery files stay on
the drive.
D3. Replace no longer recognizes the old file under its temporary name and puts it
back.
D4. An empty file has no cluster. Its ID still changes with every rename, and once
more when the first byte is written. macOS has the same rule already.
D5. A cluster of a deleted file is used again, and a foreign file is taken for the
old one. The content must match too before Zinnia deletes anything.
D6. The first cluster cannot be read: the drive is shared over the network, or it is
a virtual drive that only calls itself FAT32, such as a cloud drive. The content is
compared after the rename. Gap: Replace refuses its job there and changes nothing.
D7. A small NTFS file has no cluster of its own and gets one when it grows. The rule
must apply only to drives that are named FAT, FAT32 or exFAT.
D8. 0.7.x left a journal on such a drive with the old kind of ID. Recovery must not
delete anything, and the user can accept the state.
D9. The suite leaves its virtual disk attached, and the next group cannot start. On
CI this hid the results for exFAT.
D10. FAT has no place for the download mark (`Zone.Identifier`). Asking for it is an
error there, and Zinnia takes that for a read error. Every job that copies a file
from such a drive fails: extraction into an existing folder, Replace and adding
files to an archive. Found by the second CI run, behind D1.
D11. FAT has no permissions, so the private folder for the copy of an archive is
refused, and Zinnia uses its cache instead. The empty `.zinnia-input-` folder stays
beside the archive, one for every job. Found by the same run.

The same drives on Linux and macOS. `fat-drives` also runs on Linux now, where it lets the
system forget its file numbers all the time. Seen failing there, and in a run on macOS that
stopped the app before each of its file operations.

D12. Linux has no lasting file numbers on these drives. It makes new ones when the drive is
connected again, and also in the middle of a job when it needs memory. Zinnia then takes its
own folder for a foreign one: the job fails, and hidden files stay in the user's folder.
D13. After a crash the drive was connected again, or the computer started again. Nothing has
its recorded number any more, so nothing is put back, and the old files of a Replace stay
hidden (`extract-fat-replace-reconnected`, `create-fat-reconnected`).
D14. The creation time stands in for the number on Linux. Two files that were made within the
same hundredth of a second then look like one. Replace takes an old file for the archive
that it reads and keeps both files. A new archive is refused, because the old one with its
name looks like one of its inputs.
D15. An empty file gets a new number on macOS with each rename, with its first content and
when the drive is connected again. Zinnia cannot delete its own empty recovery file, and
every later job is refused. After a crash an untouched empty file counts as changed
(`extract-fat-empty-file-moved`).
D16. The archive on such a drive counts as changed between listing and extracting, because
its number is part of the comparison.
D17. The user edits a file that the stopped job had already moved to its place, or puts
another one there. Its content and its creation time or number must still tell them apart
(`extract-fat-published-files-edited`).

D18. On macOS and Windows every empty file gets the same number from Zinnia, because it has no
place on the drive yet. Two different empty files then count as one, and a job is refused with
"The output archive family would replace an archive selected as input".

Known limits: Linux before 5.19 does not tell the creation time on FAT32, and drives that are
connected through FUSE (`sshfs`, `exfat-fuse`) have neither lasting numbers nor a creation
time. The number is used there as before.

## Extracting into folders that already exist

Suite: `nested-merge`.

A file that goes into an existing subfolder is copied there and then renamed.
Every copy is logged on its own.

M1. Extracting a tree of 10,000 files over an older version of itself takes
minutes after 7-Zip is done, while the window stands at 100%.
M2. A large file is written twice. The disk needs room for it twice, and the job
fails at the very end, although the files would fit.
M3. The copy runs out of space in the middle. Everything is rolled back, but the
user only learns this after the long wait. Room for the copies must be checked
before the first file is moved.
M4. A rename keeps the permissions of the folder where the file was unpacked. The
subfolder may pass on other ones: an inheritable access list, a shared group with
the setgid bit, or an encrypted or compressed folder on Windows. The result must be
the same as if the file had been created there.
M5. The subfolder is a mount point or a link to another drive. A rename cannot
cross drives.
M6. A rename into a subfolder is not flushed, because today only the main folder
and the folders of replaced files are.
M7. The app stops between two of these renames. Recovery must put back every file,
in every subfolder, also for Replace. Covered by the crash cases `extract-nested-*`.
M8. 0.7.x reads a journal that 0.8.0 left behind. It may refuse to finish it, but it
must not delete anything. 0.7.1 on Windows refuses each record of a moved file before
it changes anything. macOS and Linux can finish it.
M9. A subfolder has permissions that do not allow Zinnia to create files. The job
must fail before the first file is moved. Covered by `stable-readonly-dirs`.
M10. A file of the user appears at a target name after the check. It must not be
overwritten. Covered by the Rust tests of the batch merge.
M11. Permissions cannot be read (network shares, unknown file systems). The file is
copied as today.
M12. A new folder is moved with everything in it. 7-Zip sets the mode of each folder
after it made it, and that removes the setgid bit and narrows a default access list on
Linux. The rule from M4 must hold for every folder in the moved tree. On Linux, a tree
that has a default access list is always copied.
M13. A folder keeps the mode that the archive gives it, as everywhere else in Zinnia.
The copy gave every folder the usual mode, so a private folder from the archive became
readable for others. Only a moved folder is better here. A copied one stays as it was.
M14. Windows does not show the audit rules of a folder without special rights. A moved
file does not get audit rules that only the subfolder has. Known gap.
M15. After a Replace, the folder is flushed again for each old file that is deleted.
That takes longer than everything else in the job. One flush for each folder at the end
is enough, because a file that comes back after a power cut is deleted by recovery.

M16. Windows refuses a question about a folder when the buffer for the answer has the
wrong alignment. Whether it has depends on the build. Zinnia then copies every file and
says nothing. Found by `nested-merge` on one of two builds.

## A drive that is completely full

Suite: `full-drive`.

Zinnia renames each of its files before it deletes it, and only deletes it when it is
still the right one. APFS needs free space for a rename, but not for deleting.

V1. A new archive does not fit, or a file that is added to one. 7-Zip writes until
nothing is left and then fails, which is right. Nothing hidden may stay, and the old
archive must stay as it was. This worked before, because 7-Zip deletes its own partial
archive.
V2. Another program fills the drive while Zinnia unpacks. The job fails, and the hidden
`.zinnia-extract-` folder stays. A job that has already unpacked everything may still
work, because moving the files needs no room. Then the result must be complete.
V3. The records of Zinnia are on the same drive, as on most Macs. None of them can be
written, and the job must still clean up.
V4. A copy into an existing folder does not fit. The partial `.zinnia-publish-` file
stays in the user's folder. Found by `nested-merge` on the unfixed app.
V5. After any of these, every later job stops with "Another archive operation is already
running", and a new start does not help while the drive is full.
V6. Deleting without the rename removes a file that somebody put there in the meantime.
The name must be compared with the open file right before.
V7. The message does not name the reason. It must say that there is no space.
V8. The drive gets full while files are moved into an existing folder. They cannot be
moved back without a rename. The files and the record must stay until there is space, and
the next start finishes it. No suite, because the moment is too short to hit.

Suite: `full-drive-last-step`, which fills the drive when 7-Zip has finished and Zinnia has
not moved anything yet. Found by `full-drive` on a slower Mac.

V9. The first file cannot be moved, or the list of the moves cannot be saved. Zinnia then
wants to save that everything is undone, which fails too. The complete unpacked files stay
in the hidden folder and keep the drive full until the next job. Nothing was moved, so they
can go at once. The same is true for a new archive and for a changed one.
V10. The list of the moves is only saved in part, or its owner is not saved. The next job
then stops and asks the user to accept a state in which nothing is wrong.
V11. A clean-up that does not wait for the saved state deletes files that were moved
already. It may only run while Zinnia knows that it has moved nothing.
V12. A new folder is in its place with all files, but the mark that the job is done cannot be
saved. The job is reported as failed, and every later job stops until the user accepts a
state in which nothing is wrong.
V13. Everything is clean, but Zinnia cannot update its list of hidden folders. It then says
that files are left over, although there are none.

The isolated test `journal_on_a_full_drive_leaves_everything_or_nothing` stops each write
of the records in turn, for new and existing folders and for new and changed archives.

Known limit: when the drive gets full after the first files were moved, they go back, but
the hidden folder stays until there is room for the saved state of the recovery. A few
kilobytes are enough. The message says so, and the next job deletes the folder.

## Folders of a cloud drive

Suite: `cloud-folder` (Windows). OneDrive and other cloud drives mark every file and
folder that they know, and Windows shows this marker in the same way as a link. On many
PCs, Desktop and Documents are such folders. The suite makes one with the same system
interface (Cloud Files API).

C1. The user extracts into a new folder in such a folder. Zinnia takes the marker for a
link and refuses.
C2. The same with an existing folder that the user chose, or with a folder in it that the
archive has too.
C3. The job is complete, but the folder above it cannot be saved to the drive, because
asking for its drive fails. Everything is undone.
C4. Replace: the old file has the marker.
C5. An archive in such a folder cannot be opened, or cannot get new files.
C6. Files and folders with the marker cannot be compressed.
C7. A real link or junction is accepted too, because the check got weaker. The suites
`stable-windows-junction` and `stable-lenient-links` must still pass.

Gap: a file that is only online needs a running cloud program, which this suite does not
have.

## Another program has a file open

Suite: `held-files`. Only Windows refuses to rename or delete an open file. The other
systems run the suite as a control.

A virus scanner, the search index or a preview opens new files for a moment. Windows
refuses to rename such a file, and also every folder above it.

H1. Extraction into a new folder is one rename of the whole folder. One open file in it
fails the job at the very end.
H2. The same with a file that goes into an existing folder, with the old file of a
Replace, and with a new archive.
H3. The file stays open for a long time. Zinnia must not wait forever, and the message
must say that another program uses the file. It must name a file of the user. That also goes for
a volume of an archive that is updated, which is opened before anything is renamed.
H4. A rename that can never work, such as one without permission, now takes seconds for
each file. All waits of one job together need a limit.
H5. Zinnia waits although the reason has nothing to do with another program, for example
because the target name is taken.
H6. The open file is the recovery journal, which Zinnia replaces several times in every
job. The job fails although nothing is wrong with its files.
H7. The open file is the TAR that Zinnia has unpacked from a compressed TAR. It is large,
so a scanner needs long for it.
H8. A job has used up its waiting time. The next one cannot wait at all. Opening or
testing a compressed TAR is such a job too, although it changes no files of the user.
H9. Zinnia deletes its copy of the archive right before it moves the new files. The short
waiting time of that cleanup then also counts for the files of the user.
H10. The flush of a finished file waits for the other program too. That uses up the time,
and the move that needs the same file fails at once.
H11. One volume of a split archive stays open, so the volumes before it must go back.
Another program has one of those open for a moment, and no time is left to wait for it.
H12. An old volume after the first one cannot even be opened, or its folder cannot be saved to the
drive. The job stops there, and the volumes before it stay hidden, so the user has no complete archive
until the next job.
H13. Another program reads an old volume for a moment and lets nobody else read it. The job fails at
once, although it waits for every other file.

## A cleanup that does not work at once

Suite: `cleanup-retry`.

The files of a failed or cancelled job cannot always be deleted right away: another
program has one open, or the folder is read-only for a moment. The recovery at the
start of the next job could finish it, but the job slot stays taken.

R1. Every later job stops with "Another archive operation is already running", also
opening an archive, until the user restarts Zinnia.
R2. The next job, for example the next archive of a batch, starts while the old files
still cannot be deleted. Its result must not depend on them, because the folder that is
left holds nothing of the user. The first job after that deletes it, and no hidden folder
stays.
R3. A failed job that had started to move files is treated as finished. Only the
recovery may decide that. The record must stay until it has worked, and until then the
next job must stop and say why.
R4. Windows: Zinnia itself still holds the copy of the archive open, so the recovery can
never delete it.
R5. The user sees only the cleanup problem and not why the job failed, or reads
"restart Zinnia" although that is not needed.
R6. An update of Zinnia starts while files wait for the cleanup. The new version must
finish it at its start, as after a crash.
R7. The job has worked, and only its own folder cannot be deleted at the end. Zinnia
reports the job as failed although every file is there.
R8. Only the copy of the archive that Zinnia reads cannot be deleted, for example while a
virus scanner looks at it. An extraction that was finished is undone, and opening an
archive shows an error instead of its files.
R9. Each file fails for the same reason, and the message repeats it for each file. The log
says that something is left but not where.
R10. Something blocks the files for good. The user waits for each result and before each
later job, although nothing depends on the cleanup.
R11. A job fails and its cleanup too, each for its own reason. The message gives the reason of the
cleanup for that of the job: "in use by another app" for a file without permission.

## Many jobs in a row

Suite: `many-jobs`. It runs jobs of every kind for a minute and cancels most of them at a
random moment. The moments come from a fixed number, so a run can be repeated.

M1. Cancel comes at a moment that no other suite tries, for example between two files that
are moved. Half of the new files are there, or an old file is gone.
M2. A cancelled job leaves a hidden folder, the recovery journal or a running 7-Zip.
M3. The next job is refused because of that.
M4. The app says "Cancelled" although the job is complete, or the reverse.
M5. Every job leaves an open file or some memory, and the app gets slower over the day.
M6. A failure comes once and never again. The evidence has the number, the job and the
moment of Cancel.

## The start after a crash

Suite: crash cases in `e2e/recovery-plan.json`, named below. Zinnia stops at a set
point, the user may change files, and the next start must put everything back or say
what it left alone. A start that fails without Accept blocks every later job for good.

S1. FAT32 and exFAT: Zinnia stops after it wrote the first lines of its identity log
and before the journal knows about them. On such a drive an empty file gets a new ID
with its first content. The next start takes the log for a foreign file and blocks
every job (`extract-fat-log-written`).
S2. The user deletes a folder that the stopped job was filling. The start fails with
"No such file or directory", names no path and blocks every job. It must put the rest
back and say what is missing (`extract-nested-folder-deleted`).
S3. The user moves such a folder away. After a Replace it holds new files under the old
names, and the old files under hidden names. The start must name those, and it must not
change the folder (`extract-nested-replace-folder-moved`). Copied files keep their
staged source, so they look as if they had never been published
(`extract-nested-copy-replace-folder-moved`).
S4. The user moves the folder to another place and leaves a link to it. Nothing behind
the link may be changed (`extract-nested-folder-linked`).
S5. The same after the job was complete. Only the old files were left to delete, and now
they are gone. The start must finish without a message
(`extract-nested-replace-after-commit-folder-deleted`).
S6. Zinnia gives its own hidden folder a second name before it deletes it. When it stops
in between, no later start knows that name, and the folder stays for good. The copy of
an archive in it can be large (`extract-during-stage-delete`,
`extract-during-input-delete`).
S7. The same with the old archive of an update. All of it is read again under the second
name before it is deleted (`create-during-old-archive-check`).
S8. Zinnia stops right after it created the file or folder for a copy, before the log
knows about it. The start finds a hidden entry that it cannot prove to be its own, and
blocks every job (`extract-nested-copy-unlogged-file`,
`extract-nested-copy-unlogged-folder`).
S9. An update stopped when the old archive was already moved aside, and the user puts
another copy in its place. The start fails with "File exists", does not say where the
old archive is, and blocks every job (`create-old-archive-moved-user-archive`).
S10. The new archive was already in place, and the user changed it. The same block
(`create-mid-promotion-user-archive`).
S11. The user changed one volume of a split archive. Putting back only the others would
leave a set that no program can open (`create-split-user-volume`).
S12. The start compares a new folder with what the job wrote, to move it back and delete
it. The user saves a file in it at that moment, the comparison does not notice, and the
file is deleted with the folder. Isolated test:
`a_file_added_while_a_folder_is_compared_is_noticed`.
S13. The user deletes the hidden folder of the stopped job. Files that the log does not
know yet were never moved, but the start cannot tell and blocks every job
(`extract-mid-batch-stage-deleted`).

The next ones were found by stopping the app before each single file operation of 15 kinds
of jobs (`npm run test:crash-everywhere`, see
[its own document](crash-everywhere.failure-modes.md)), and by a review.

S14. Zinnia stops right after it made a hidden folder and before it noted it. No later start
knows the empty folder, and it stays for good (`extract-before-stage-record`,
`extract-before-input-record`).
S15. A new folder is complete and in its place, but the record does not say so yet. The start
asks the user to accept a state in which nothing is wrong (`extract-new-folder-in-place`).
S16. Zinnia stops after it wrote its list of moves or its identity log and before the record
knows that file. Nothing was moved yet, but the start asks the user, and after Accept the
hidden folder with all unpacked files stays (`extract-before-plan-record`,
`extract-before-log-record`).
S17. Zinnia gives a file a second name before it deletes it. When it stops in between, no
later start knows that name, and the file stays for good with its full size
(`extract-during-old-file-delete`). After a second stop this can be the new archive itself
(`create-stopped-twice`).
S18. After a complete Replace the list of moves is deleted before the identity log. When
Zinnia stops in between, the start leaves the log and the record behind, and only the next
job can finish (`extract-between-plan-and-log`).
S19. The old archive of an update is not where the record says: the drive is not connected
but its folder is there, the folder was moved, or one volume is missing. The start takes this
for "nothing to do" and forgets where the old archive is
(`create-output-folder-emptied`, `create-split-old-volume-missing`).
S20. A folder was moved while the old file was already hidden and the new one not in place
yet. The start does not name the hidden old file
(`extract-nested-replace-folder-moved-early`).
S21. The user deletes the hidden folder and the log, or only the list of moves. The start
reports success, but new files stay, or old ones stay hidden
(`extract-stage-and-log-deleted`, `extract-replace-plan-deleted`).
S22. The start stopped in the middle of putting an archive back. A later start says that all
files were left as they are, which is not true any more. A job that puts the old volumes back
itself begins with the last one, and the start begins with the first.
S23. The user moves the whole folder of the job and leaves a link to it. The start fails
without Accept (`extract-replace-destination-linked`).
S24. After Accept a hidden folder with unpacked files stays, and no text names it. Every case
with Accept checks this now.
S25. The last lines of the identity log are damaged by a power cut. More than 64 KB of them
block every job for good.
S26. A program keeps adding files to a new folder while the start compares it. The start fails
without Accept until it is quiet.
S27. After a restart the drive has another device number: btrfs and several drives on Linux,
external drives on macOS. Nothing is recognized, and old files stay hidden
(`extract-fat-replace-reconnected`, `create-fat-reconnected`).
S28. A new number for the drive is accepted although another drive is at that place now.
Files on it must not be touched.
S29. FAT on Windows: a finished job fails because the main folder of the drive cannot be
opened for the flush.
S30. A message hides the real reason or says something that is wrong: "changed" when only the
number of the drive differs, "Accept" when no such button is there, or a system error without
its path.
S31. A file or folder that Zinnia was about to delete still has its second name, but it is not
what was recorded any more, or it belongs to another job. It must stay, and the message names
it when it is from this job. A folder that is already partly deleted must go completely.
S32. The note about a planned hidden folder is wrong: it names a folder that has files in it, or
one that is not Zinnia's. That folder must stay. In a new installation the note cannot be
written, because the folder for it does not exist before the first job.
S33. The drive of a new folder is not connected at the start. Nothing is left to ask, but the
hidden folder may still be on that drive, and a later start must delete it.
S34. An update stopped before it moved the old archive aside, and the user has deleted that
archive since. The check for S19 must not ask where it is (`create-old-archive-deleted`).

Found by the next review of these fixes.

S35. An update stopped when the old archive was already hidden, and the user deletes that hidden
file. The new archive in the hidden folder is now the only one, but the message says that the
folder can be deleted (`create-hidden-old-archive-deleted`,
`create-split-old-volume-missing`).
S36. The same with a split archive and a record of 0.7.x, which does not say how many old files
were moved. The start reports success, keeps new volume 1 between old ones and deletes the other
new ones (`create-split-old-volume-missing-0.7`).
S37. An archive job was undone, but its hidden folder is still there. The user moves or deletes
the old archive. The next start says that this archive is not complete and asks
(`create-undone-archive-deleted`). The same happens to the next job when another program has
stopped the clean-up (`held-files`).
S38. A file is copied to a FAT or exFAT drive, because the hidden folder is on another drive.
Zinnia stops while it writes the copy. The copy got another number with its first content, so
the start takes it for a foreign file and blocks every job. Isolated test:
`a_started_copy_with_another_number_is_deleted`. A copy on another drive, a link and a finished
copy with other content must stay.
S39. The drive of the job is not connected, but the folder where it appears is still there and
empty, as with an entry in `fstab`. The start takes the hidden folder for deleted and forgets it.
Isolated test: `an_empty_folder_of_a_missing_drive_does_not_count_as_clean`. When the folder is
on the same drive or has files in it, the hidden folder was deleted.

Found by the third review.

S40. An update stopped when the old archive was hidden. The hidden file is gone, and another file
has its name: one that the user put there, or a new volume. The start takes it for the old archive
and deletes the new one, which is the only complete archive (`create-hidden-old-archive-replaced`).
With a split archive a mix of both is left. Only the recorded old file counts as the old one.
S41. The same with a record of 0.7.x, which does not say how many old files were moved
(`create-hidden-old-archive-deleted-0.7`). It names the new files right before the first old one is
moved, so from then on all of them can be hidden. A user who deleted the old archive before that
gets a question too many.
S42. A complete or undone job, and its own files cannot be deleted: another program has one open, or
the user has changed one. Nothing is left to decide, but the start and every later job stop, and
there is no Accept. The files must wait for a later start instead (`cleanup-retry`).
S43. The drive of a job is not connected, and nothing is left to decide: the job is complete, it was
undone, or it had not moved a file yet. The start asks, and after Accept nobody deletes the hidden
files when the drive is back (`create-committed-drive-missing`, `create-undone-drive-missing`,
`create-unpublished-drive-missing`, `extract-replace-committed-drive-missing`,
`extract-unpublished-drive-missing`, `extract-unlogged-copy-drive-missing`). When an old file can
still be hidden there, the question stays (`create-mid-promotion-parent-moved`).
S44. The user deletes the hidden folder of a new archive. The folder around it is empty then, and its
drive got another number. The start says that the drive is not connected.
S45. A changed file of the user and a folder that cannot be saved to the drive, both at once. The
start fails without Accept, and says that everything was undone. Without a changed file the user must
be able to go on too, because the folder can stay that way.
S46. FAT and exFAT on macOS and Windows: all empty files look the same. An empty file from the archive
was not moved yet, and the user makes one with that name. The start deletes it
(`extract-fat-empty-user-file`). The same with a file that is copied, with a Replace, and when the
file appears while the job runs. What still has its name from before was not published.
S47. A clean-up for a later start gets a wrong record: one that names old files which are not back in
their place, or one of a job that is still undecided. It must never delete an old archive or a replaced
file that is not proven to be unused.

Found by the fourth review.

S48. A virus scanner or the user takes an unpacked file out of the hidden folder before the log knows
it: one of a later batch, or one that is still to be copied. Nothing gets its final name before the log
knows it, so there is nothing to undo for this file. But the job cannot undo itself, and the start
blocks every job (`extract-staged-file-gone`, `extract-staged-copy-gone`, `vanished-files`).
S49. The same with a file that the log knows already, while the job runs, also with one that has its
final name already. The job undoes everything, but the recovery after it finds the file neither here nor
there, and refuses every job until the user has answered at the next start. The message of the job names
no file and no reason (`vanished-files`).
S50. The hidden old file of a Replace or a hidden old volume was changed, for example by a program that
still had it open. The start blocks every job (`extract-hidden-old-file-changed`,
`create-hidden-old-volume-changed`). The same with a hidden copy, for example when Finder puts a
`.DS_Store` into it (`extract-hidden-copy-changed`). Nothing of it is used, and the message names it.
S51. A message has named the hidden old archive, and the user renames or copies it to open it. The start
blocks every job because of the new name (`create-hidden-old-archive-renamed`). A copy belongs to the
user and changes nothing (`create-hidden-old-volume-copied`).
S52. The user has copied a hidden old volume back to its place, or an earlier start has put it back and
another program does not let Zinnia read it now. The start says that the volume is missing
(`create-old-volume-copied-back`; isolated test:
`an_old_volume_that_cannot_be_read_is_not_called_missing`).
S53. A job is settled, but its hidden folder is not the recorded one: somebody has put it back from a
copy, or the drive numbers its files anew each time it is connected, as with `sshfs`. The hidden files
stay for good, and no text says so (`create-committed-folder-put-back`).
S54. A folder inside the destination is the place of another drive, and that drive is not connected at
the start. Hidden old files on it are forgotten, and new files on it are taken for undone. Isolated
test: `files_on_a_missing_inner_drive_are_not_forgotten`.
S55. A problem does not go away: a file can no longer be read, a permission is lost, or a sector is
damaged. Each start fails without Accept, so every job is blocked for good
(`extract-published-file-unreadable`). No failure of the undo may be without a way out. The text says
that Zinnia tries again, and where hidden old files are.
S56. A job fails in the middle of moving files and undoes everything, but its hidden folder or its
copy of the archive cannot be deleted. The user is not told that something is left (`vanished-files`).
S57. The same job leaves nothing, but its hidden folders stay in the list of folders to clean up until
the next start (`vanished-files`).

Found by the review of these changes.

S58. A virus scanner takes a copied file twice, because both have the same content: the unpacked file,
and the copy under its hidden or its final name. The job undoes everything but says that it could not,
and every later job is refused until the user has answered (`vanished-files`). When the copy was still
hidden, the message names no file and no reason. Isolated test: `a_vanished_copy_is_undone_and_named`.
S59. The unpacked file of a copy vanishes, and the copy is on another drive. The undo wants to rename
the copy back, which does not work between two drives. It fails at every start, and the old file of a
Replace stays hidden. Isolated test: `a_copy_is_taken_back_without_its_unpacked_file`.
S60. The question of S53 does not say where the hidden old files of a Replace are. Isolated test:
`the_question_about_another_hidden_folder_names_the_old_files`.
S61. An old volume cannot go back while others are back already. The message names no file, does not say
that the job is half undone, and counts only the hidden volumes, so the archive seems to have fewer of
them. Isolated tests: `an_old_volume_that_cannot_go_back_is_named` (macOS) and
`a_half_restored_update_is_not_called_untouched`.
S62. The drive goes away while files are moved to its root, and the folder where it appears stays. The
message blames a virus scanner. Isolated test: `a_lost_hidden_folder_is_not_blamed_on_a_virus_scanner`.
S63. The journal of an update names more moved volumes than the archive had, because it is damaged.
Zinnia crashes at every start. Isolated test: `a_wrong_number_of_moved_volumes_does_not_stop_the_start`.

A job is settled when it is complete, when it was undone, or when it had not given a file its final
name. The start tries once to delete its files. What stays goes to the pending list together with the
whole journal (`settled_job` in `pending-stages.json`), and each start tries again. Before that it
checks the state again. 0.7.x ignores the new field and keeps files that a record names.

Known limits:

- A new folder is in place, but a following step fails, such as its permissions or a
  flush. The job is reported as failed although the files are complete.
- An old file of a complete Replace was changed after it was hidden, for example by a program that
  still had it open. It stays under its hidden name, and only the log names it. When a hidden volume
  of an updated archive was changed, all hidden files of that job stay.
- A drive numbers its files anew each time it is connected, as with `sshfs`, and it was not connected
  at the start. The hidden files of a settled job stay there, and only the log names them.
- 0.7.x drops `settled_job` when it changes the list of hidden folders. The files of such a job then stay.
- Some failures come before the undo and still offer no Accept: the journal cannot be read or its
  folder cannot be saved, 7-Zip of the interrupted job cannot be stopped, or the journal contradicts
  itself. Another start can help with the first three. Only damage or an edit causes the last one.
- A folder inside the destination is on another drive, and that drive has another number after a
  restart, which happens on Linux. The start then asks the user about files that nobody has changed.
- Zinnia stops right after it has made an empty hidden folder in another place, and somebody puts a
  file into that folder. It stays, and only the log names it.
- A virus scanner takes an unpacked file away before the job makes its list of moves, or before a new
  folder gets its name. The job does not notice that this file is missing.
