# Failure modes for settings and startup in 0.8.0

Written before the code and before the tests. Each item names what can go wrong and what
the suite must show.

## A settings file that Zinnia cannot read

Suite: `unreadable-settings`.

Zinnia then starts with defaults and asks before it saves. The user must be able to go on
from there, and the old file must never get lost, because it can hold their presets.

S1. The file can never be read: it is too large, a link, saved in another encoding by an
editor, or not permitted. Saving is refused every time, although the user has agreed to
replace the file.
S2. The file could not be read only at the start, for example because a backup program had
it open. The save replaces good settings with defaults, and no copy stays.
S3. The old file is moved away and then the new one cannot be written. The next start has
no settings at all.
S4. The file is a link. Zinnia changes or moves the file that it points to.
S5. Every later save asks again and leaves one more copy.
S6. The question does not say what happens to the old file.
S7. Windows: another program has the file open for a moment. Zinnia starts with defaults,
or the save fails, although nothing is wrong with the file.
S8. The user says no. Nothing may change. (Suite `beta2-fe-chrome` covers this.)
S9. The notice about the unreadable file stays on screen after the settings were saved.
S10. The settings cannot be saved. All fields jump back, so the user has to enter everything
again. Or they stay, and the app uses the values although they are not saved.

## Saving and closing Settings

Suites: `settings-during-a-job` (V1 to V3, V6 to V10, and the benchmark) and `audit-settings` (V4 and
V5).

V1. Settings is open while Zinnia reads an archive from the file manager. The user chooses the other
workspace and saves. The choice is dropped without a word, and everything else is saved.
V2. Zinnia refuses to save, and what the user has entered is gone.
V3. The benchmark runs, and the user saves. They get the refusal although nothing important runs.
V4. The user has changed nothing. Zinnia still asks whether to drop the changes, because the window
got another size meanwhile.
V5. The user has changed something, and Zinnia no longer asks, because it compares less.
V6. The user runs the setup again while Zinnia reads an archive, and chooses the other workspace.
The choice is dropped without a word.
V7. The user saves during the benchmark, and discards the changes before it has ended. They are
saved all the same.
V8. The benchmark cannot be stopped. Save cannot be used until it ends by itself, and nothing says
why.
V9. The user saves during the benchmark, and then cancels. The benchmark ends while Zinnia asks
whether to drop the changes. They are saved, whatever the answer is.
V10. The same, and the user goes on editing. Settings closes by itself, or Save cannot be used.

## The benchmark in Settings

P1. Settings is closed during the benchmark. Zinnia still works for up to a minute, and no job can
start.
P2. Basic shows it as a job that creates an archive, and the result of the last job is gone.
P3. The user cancels it from the main window. "Cancelling…" stays in the status line for good.
P4. The benchmark was stopped by closing Settings. Settings is opened again and still shows a
benchmark that runs, or its button cannot be used.

## Opening several archives at once

Suite: `open-queue`.

The main window works through them one after the other. That starts while the window
itself is still starting.

Q1. The window counts as started only when the last job begins. Until then it ignores
dropped files without a word, and on macOS also its menu.
Q2. Starting no longer waits for the queue, so a waiting batch gets lost or runs twice.
