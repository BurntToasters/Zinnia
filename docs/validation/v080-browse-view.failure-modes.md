# Failure modes for the file view of Browse in 0.8.0

Written before the code and before the tests. Each item names what can go wrong and what
the suite must show.

Before 0.8.0, Browse listed every member of an archive in one flat table with full paths.
Now it shows one folder at a time, in Basic and in Power.

Suite: `browse-view`, unless an item names another one.

## Folders

F1. The archive does not list its folders, only the files in them. Those files cannot be
reached.
F2. The archive was packed from inside a folder, so every path starts with `./`. The list
shows one folder named `.`, or nothing.
F3. A path occurs twice, or a file and a folder have the same path. One of them is missing
from the list.
F4. The paths use `\`. Only Windows separates folders with it. Elsewhere it is part of a name,
and an extraction creates one file with this name. The view shows a folder that nobody gets.
F5. A path is too deep or too long for folders. Browse fails, although the flat list could
show it.
F6. A path starts with `/` or contains `..` or `//`. The list shows a row without a name, or
one that cannot be opened.
F7. A folder shows no size, or one that leaves out the files in its subfolders.
F8. A folder is empty, and the table says nothing.
F9. The archive holds one file without a name, as `.bz2`, `.xz` and `.zst` do. The view says that
the archive is empty.
F10. The view gives this file another name than the extraction does, so it cannot be chosen in
"Extract selected". Or it shows an unknown size as 0.

## Moving around

N1. A double click on a folder opens it and then the folder that is now under the pointer.
N2. After going up, the list starts at the top again, and the user has to look for the folder
they came from.
N3. The path of a deep folder does not fit. It pushes the table or the buttons out of the
window.
N4. Another archive is opened. The folder or the search of the last one stays.
N5. Files were added. The view shows the old content, or the user cannot see the new files.
N10. Files were added, and Cancel stops the reading of the new list. The old list stays, as if
nothing had been added.
N6. The user goes to the other workspace and is in another folder there.
N7. With the keyboard alone, a folder cannot be opened, the focus is lost after each step, or
hundreds of folders come before the buttons.
N8. A screen reader does not say which folder is open now, how many items it has or how the
list is sorted.
N9. A job runs. The view does not react, or a click in it starts a second job.
N11. In Basic, several archives were dropped, or one was opened in Extract. The user goes to
Browse, and it is empty without a word (suite `basic-batch`). When the list holds ordinary files,
Zinnia must not try to open them.
N12. The archive was deleted, damaged or replaced since it was opened. Browse shows an error, and
the old list stays.

## Search

S1. A file in another folder is not found.
S2. Upper case, or an accent that is stored in another form, hides a match.
S3. The result does not show where a file is, so two files with one name look the same.
S4. A folder is opened from the results. The search stays and hides its files.
S5. Nothing matches, and the table is empty without a reason.
S6. Escape in the search field leaves Browse instead of clearing the search.
S7. Each key blocks the window for a long time in a large archive.

## Order and dates

O1. `file 10` comes before `file 2`.
O2. Files and folders are mixed, or sizes are sorted as text.
O3. The order is lost when a folder is opened.
O4. After "Show 1,000 more", the order changes and rows are missing or shown twice.
O5. A date is shown in the form of 7-Zip and not in the one of the user's system.
O6. A date is an hour off, because its hour does not exist on the day when summer time
starts.
O7. A member has no date or an invalid one. The table shows "Invalid Date", or such members
hide the oldest ones.

## Large archives

L1. A folder with 40,000 files needs seconds to open, or to sort.
L2. An archive with many folders needs much longer to open than the flat list did.

## Extract selected in Basic

Suite: `basic-selected`.

E1. Basic has no way to extract only some files.
E2. The list to choose from starts at the top, although the user is in a folder or has
searched for something.
E3. The files go to a folder that the user did not choose in Basic, or Basic shows another
folder afterwards.
E4. Hidden settings of Power apply: its extra arguments, or replacing existing files.
E5. Basic shows no progress, no Cancel and no result.
E6. The user closes the list or answers a question with Cancel and is no longer in Browse.
E7. After the job, Power has other settings than before.
E8. The password is known or typed, and a prompt asks for it anyway.
E9. The archive is replaced while the list to choose from is open. The user is told to browse it
again, but the list stays open and says the same at every try. The same in Power.

## Size of the window

W1. In the smallest window (360 x 400, on Windows with its invisible border), the table is too
small to use, or a button cannot be reached.
W2. The window of Basic has a fixed size. With a password field, its page does not fit and gets a
second scrollbar next to the one of the list.
