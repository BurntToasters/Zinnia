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
C11. The user opens the destination. The window then says only "Destination opened.", so what
was left out can no longer be read. When the folder cannot be opened, the error stays even after a
later try has worked. Isolated test for the second part, because it opens a folder on the screen.
C12. The window would close by itself, and the user stops that with a click or a key. The window
stays, but it still says "Closing in 2s" instead of the result. Isolated test.
C13. The user closes the folder dialog without a choice, or a folder cannot be opened. The
keyboard focus is gone, so they have to find the button again. (macOS keeps it.)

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
B10. The user extracts only some files of the first archive. Zinnia takes the folder of this
archive for a choice of the user, so later all archives go into it (suite `basic-selected`).
B11. The first archive needs a password. The question does not name it, and it cannot be skipped.
B12. A job is done, and the user extracts another archive from the file manager. It joins the
list of the finished job, and nothing starts. The same in Power.
B13. The user extracts an archive from the file manager while a dialog is open. The dialog closes
and nothing starts, without a word (suite `basic-selected`).

## Jobs in two windows

Suite: `job-in-another-window`.

Zinnia runs one job at a time in all its windows. While one window asks for a password, or
between two archives of a list, another window can start its job. The first one then has to wait.

W1. The user enters the password for a list of archives, and a quick extract runs by now. The
archive counts as failed because "another archive operation is already running", and so does every
archive after it.
W2. The same the other way round: a quick extract has asked for the password, and the main window
runs a job by now. The window says that the extraction has failed.
W3. The user starts a job in the main window while a quick extract runs. Nothing happens except
for a message to try again.
W4. Zinnia waits, but nothing says so. It looks like a job that hangs.
W5. The wait is over, and the text about it stays on screen during the job.
W6. The user cancels the job that waits. This stops the job of the other window, or a message says
that it could not be cancelled.
W7. The user closes a quick extract that waits. Zinnia asks whether to stop a job although this
window has none, or the archive is extracted after the window has gone.
W8. The user closes a quick extract that works, while the main window waits. The waiting job starts
at once, so the closing window takes it for its own and stays open.
W9. Zinnia checks 7-Zip before the first job, and the user cancels at this moment. The message
says that 7-Zip is missing or broken.
W10. An attempt fails halfway because of a wrong password, and the next one has to wait. The
percentage of the failed one stays next to the text about the wait.
W11. The user starts a job while Zinnia installs an update. The job waits, and it is lost without a
word when Zinnia restarts. It must be refused, and the message must give the reason.
W12. The user quits during a job and agrees to cancel it. At this moment the waiting job of another
window starts, or an archive that has come from the file manager. Zinnia stays open and asks again.
W13. The user has agreed to quit, but Zinnia stays open, for example because the job could not be
stopped. Every later job waits for good.
W14. Archives from the file manager wait for the job of another window. The user saves something in
Settings meanwhile, or runs the setup again. The archives do not start any more, and nothing says so.

Accepted: a job that waits in the main window is dropped without a question when this window is
closed. It has not begun, so nothing is lost but the wait. A job that starts in the moment in which
Zinnia restarts is not cut off either: Zinnia stays open and asks, as it does when the user quits.

## Dropping files on Compress in Basic

Suite: `basic-drop`.

A1. A second drop replaces the files of the first one.
A2. The same file is dropped twice and is listed twice.
A3. An archive is dropped on a list of files. The view changes and the list is gone.
A4. The last job has finished. A new drop is added to the files of that job, so they are packed
again. The same after the user has made a choice for the next archive, which takes the result off
the screen.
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
A13. A job is done, and the user compresses other files from the file manager. They join the
files of the finished job, the archive keeps its old name, and Zinnia asks to replace the old one.
The same in Power, and also after the user has left the view.
A14. A job has failed, and the user adds a file. The archive keeps the name that Zinnia has made
from the first file.
A15. Other files replace a list, by a drop outside of Compress or from the file manager. They get
the name, the place or the password that the user has typed for the old list. In Power this
concerns the name and the place.
A16. The new list has a file of the old one, so the user goes on with it. The password is gone,
and the archive is not encrypted.
A17. After a job the user types the password for the next archive, and then its files come by a drop
or from the file manager. The password is gone, and the archive is not encrypted.

## Failed jobs in Basic

Suite: `basic-failures`.

J1. Some archives of a list have failed. The user takes one out, changes something else for the next
attempt, or looks at an archive in Browse, as the text recommends. The result goes away, and nothing
else says which archives have failed, and why.
J2. The result stays, but it hides the button for the next job, or the shortcut does nothing.
J3. The result stays next to the button, and there is no room left for the list. Or the reasons are
so long that they push the buttons out of the window, or their end cannot be read with the keyboard.
J4. The next job has begun or has ended, or the user has opened other archives, or the same one again
after it was repaired. The old failure is still there. The next job can also have been in Power.
J5. A job has not begun because something is missing or wrong: a file, the password for hidden file
names, the folder. The user adds or corrects it, and Zinnia still says that it is missing.
J6. Files from the file manager wait for the job, and it fails. They take its place at once, so the
user cannot read why it has failed, or does not notice it at all. Or they join its list, and Zinnia
shows the same failure twice.
J7. The user has cancelled the job, and files from the file manager take its place. Zinnia reports a
failure.

## A second try for an encrypted archive

Suite: `encrypted-second-try`.

After a job, Zinnia empties the password fields. An extraction asks for the password again. A new
archive does not: without a password it is simply not encrypted. So its password has to stay until the
archive is complete, in Basic and in Power.

E1. The job fails. The user removes the cause and starts again. The password has gone without a word,
and everybody can open the new archive. Or it has gone because the user has tested or unpacked another
archive meanwhile.
E2. The same happens after the user has cancelled the job, for example to choose another level.
E3. Zinnia has created the archive without a file that it could not read. The next try replaces it
with an archive that is not encrypted.
E4. The password stays after an archive that is complete, and the next archive gets it.
E5. The user clears the list in Basic after the failed job, or takes its last file out, and other
files get its password. Or the password goes although no job has had it yet, and the user has only
replaced a wrong file.
E6. The archive is complete, so its password has gone. The user chooses another format, or adds a file
that was forgotten, and starts again. The new archive is not encrypted, and Zinnia does not say so.
E7. Zinnia asks about the password although it should not: for files that have never been in an
encrypted archive, or again after the user has agreed.
E8. The user has typed a password, and Zinnia empties the field before an archive has it: with the
list, or because the chosen format cannot have one. The archive is not encrypted, and Zinnia does not
say so.
E9. A job runs in Power. The user types the password for the next archive, and Zinnia empties the field
at the end of the job.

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

## The name of a new archive in Power

Suite: `format-and-name`.

The name of an archive has to end like its format, or it cannot be started. The list of formats
takes care of this. The format can also change in other ways.

F1. The user picks a preset with another format. The name keeps its old ending, and Run is refused.
F2. The same with "Run balanced" or "Run ultra" after the user has typed a place.
F3. The default format is changed in Settings. In Power, and in Basic, the name keeps its old
ending.
F4. Settings cannot be saved, so the old format comes back. The name keeps the ending of the new one.
F5. The setup is run again from Settings. It asks nothing about compression, but the format and the
other choices of this session are gone.
F6. The user has typed a name or a place. It is replaced by the one that Zinnia would choose.
F7. The user has chosen a format and a name in Basic, runs the setup again and chooses Power there.
Power shows another format and another name.

## The keyboard in Basic

Suite: `basic-keyboard`.

T1. A job ends. The keyboard focus is nowhere, so the user has to go through the whole window to
reach "Open folder". The same after a failure and after Cancel.
T2. The user reads something else when the job ends, for example the list in Browse or a message.
The focus is taken away from it.
T3. The result is on screen, and the user presses the shortcut for the main action once more. The
finished job starts again.
T4. After a job the user adds a file, chooses another archive or changes a choice. The old result
stays. It hides the button for the next job, and the shortcut does nothing, without a word.
T5. The result goes away although the user has changed nothing.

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
K10. The names in the archive are readable, so its list opens with any password. The user types a
wrong one in Browse and presses Enter. The field goes away as if the password was right.
K11. The user cancels the question in Browse of Basic and goes to another view or to Power. Zinnia
asks again by itself as soon as they come back. Found by `ui-surfaces`, in which the question
covered the next step.

## Status and messages

Suites: `stable-browse-state` (M1 and M8), `drive-loss` (M2), `full-drive` (M3), `nested-merge` (M4),
`stable-readonly-dirs` and `stable-windows-names` (M5), `newer-journal` (M6), `basic-failures` (M9).
M7 needs a broken drive, so it has an isolated test.

M1. "Working…" stays in Browse after a job that ended early, for example because the file
is gone. Or the message calls the file unsupported instead of missing.
M2. The source or the target drive is lost during a job. The message shows a code instead
of what happened.
M3. The free space runs low during a job. The message names a reserve and a headroom.
M4. A message starts with an internal step such as "Could not promote staged extraction
safely".
M5. The engine names the folder or the file and says what to do. The page shows a general hint
instead, which names nothing.
M6. A job was interrupted, and the user dismisses the banner. Its text goes away. Only Accept
stays, and its question refers to the text.
M7. A drive cannot read a file any more. Windows calls this a "data error", and the page then says
that the archive is damaged.
M8. A file dialog cannot be opened. Browse in Basic says nothing about it.
M9. The folder for a new archive does not exist (any more). The message blames the selected files.
M10. The same for the folder that a single archive is extracted into, for example after its USB stick was
pulled out. Only for several archives did the message name the reason.
