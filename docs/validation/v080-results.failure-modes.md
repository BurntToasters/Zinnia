# Failure modes for clear results in 0.8.0

Written before the code and before the tests. Each item names what can go wrong and what
the suite must show.

## The quick extract window

Suite: `quick-extract-results`.

The window is small. It stays open only when there is something to read or to do.

C1. A result is longer than one line. Its end is cut off, and that is the part that
matters: what was skipped, or that files are left.
C2. The destination exists and the user says no. Only Close is left, so they have to find
the archive again to choose another folder.
C3. The destination is a file. The message asks for another folder, but no button leads
there.
C4. The user closes the password prompt by mistake. Only Close is left.
C5. The next step still sees the old one. The run ends at once as cancelled, the old
message stays on screen, or Cancel does nothing.
C6. A long result or the added buttons push something out of the window.
C7. The user needs a while to type the password. This time counts as work, so the time
left is far too long.
C8. Before 7-Zip unpacks, Zinnia checks the password and the content. No percentage is
shown yet, but this time counts as unpacking, so the time left starts far too long.
C9. A screen reader says only "Finished". What was left out, or that files are left, is on
the screen but is not read out.
C10. A window closes in the same moment as the next archive is opened. macOS tells windows
apart by their address in memory, and the new one can get that of the old one. The late message
that the old window is gone then removes the new one: nothing opens, and Zinnia still counts a
window that nobody can see. Known in Tauri as #16717. Found by `cleanup-retry`, which failed in
about one of 200 tries.

## Several archives in Basic

Suite: `basic-batch`.

B1. The time left is counted from the start of the whole batch, but the percentage belongs
to one archive. From the second archive on, the time is wrong.
B2. The user cannot see which archive of how many is running.
B3. Before the run, only the first archive is listed. The user cannot check what will be
extracted, or take one out.
B4. A list with hundreds of archives pushes the button to start out of reach.
B5. The user needs a while to type a password in the middle of the batch. The time left
counts this as work.
B6. The user starts at once. The check of the archives ends during the job and draws the
list again, and its Remove buttons stay locked after the job.
B7. Browse shows the first of several archives and names no others, but Extract all takes all
of them.
B8. The user has chosen a folder and then takes an archive out of the list. The files go to
another folder.
B9. The user has chosen a folder for one list and then opens other archives. Their files go to
the folder of the old list.

## Dropping files on Compress in Basic

Suite: `basic-drop`.

A1. A second drop replaces the files of the first one.
A2. The same file is dropped twice and is listed twice.
A3. An archive is dropped on a list of files. The view changes and the list is gone.
A4. The last job has finished and its result is on screen. A new drop is added to the
files of that job, so they are packed again.
A5. The last job has failed or was cancelled. The user drops the missing file, and the
list of that job is gone.
A6. The added files exceed the limit, and nothing says so.
A7. A drop outside of Compress must still replace the list, as before.
A8. A recent archive is chosen while Compress is open. It must be opened, not added.
A9. The files come from Add files instead of a drop. The list is drawn while it is locked,
and its Remove buttons stay locked.
A10. The list is longer than its area, and the added files are out of sight.
A11. The user has chosen where to save the archive. A file is added or taken out, and the
archive is saved somewhere else.
A12. The list is cleared for a new archive. The password of the last one stays in its field,
and the next archive gets it without a word.

## Settings of Power after a job in Basic

Suite: `basic-keeps-power`.

P1. A job in Basic leaves its preset, level, method, dictionary or volume size in Power,
where the user has set something else.
P2. The values of Power come back too early, so the job does not use the choice in Basic.
P3. The job fails or is cancelled, and the values of Power do not come back.
P4. The user has chosen a format in Basic. After the job it jumps back to that of Power.
P5. The user has made the choices in Basic and starts the job in Power, or the other way
round. The last choice must count in both places.
P6. Power has its format back, but the place of the archive still ends in the format of
Basic, so the next job in Power is refused.
P7. The user has typed a place in Power, and the job in Basic replaces it.
P8. The list is cleared in Basic. Power takes the place of the old archive for one that the
user has typed, and uses it for the next files.

## A password that was accepted

Suite: `known-password`.

K1. The password was typed into the prompt of a test. "Test, then extract" asks for it
again.
K2. The archive was opened with a password. Extract, a part of it, or Add files asks for
it again.
K3. The password is used for another archive, or for the same file after it was changed.
K4. The password stays in memory or in a field after the user has cleared the list or
opened another archive.
K5. One file in the archive has another password. The known one is tried again and again
without a question.
K6. Files were added, so the archive is another file now. Its new list asks for the
password again, or the added files are not encrypted.
K7. The password was typed in Power, which has a field for it. A prompt in Basic asks for
it anyway.
K8. A password was typed, but the job did not start. It is then used for the next archive, and
the user reads that it is wrong although they have not typed one for this archive.
K9. The user has looked at another mode before they add files. Zinnia has forgotten that the
archive is encrypted: it asks for a known password again, or adds the files unencrypted.

## Status and messages

Suites: `stable-browse-state` (M1), `drive-loss` (M2), `full-drive` (M3), `nested-merge` (M4).

M1. "Working…" stays in Browse after a job that ended early, for example because the file
is gone. Or the message calls the file unsupported instead of missing.
M2. The source or the target drive is lost during a job. The message shows a code instead
of what happened.
M3. The free space runs low during a job. The message names a reserve and a headroom.
M4. A message starts with an internal step such as "Could not promote staged extraction
safely".
