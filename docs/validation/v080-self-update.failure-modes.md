# Failure modes for the update from inside the app

Written before the tests. Each item names what can go wrong and what the suite must show.

Suite: `self-update`.

A broken updater is worse than most bugs, because the fix for it does not reach anyone. So
far only its texts and its choice of a feed were tested, with an update that could not be
installed. The suite installs a real one: it starts a server for the feed on this computer,
signs the update with a test key, and the "new version" is a small program that only notes
how it was started. The feed has the same names and the same structure as the one of a
release. The updater of the app is the real one, with the real download, the real check of
the signature and the real installation.

U1. The server offers a new version, but Zinnia does not find it. A beta version must also
find it in the feed for betas, which does not have the first address that Zinnia asks.
U2. A file with a wrong signature is installed.
U3. After a failed download, the update cannot be tried again.
U4. The user chooses "Later", and the update cannot be installed afterwards, or it is
installed all the same.
U5. The new version is not put in place. On macOS this is the content of the app, on Linux
the AppImage, and on Windows the installer must be started.
U6. The new version is in place, but it cannot be started, for example because the AppImage
is no longer an executable file.
U7. Zinnia does not start again, or it starts the old version.
U8. The new version starts with the arguments of the old one and opens the same archive
once more.
U9. On Windows the installer asks questions, or it does not know that it is an update.
U10. Hidden folders of the update stay next to the app.
U11. The new version starts while the old one still runs. On macOS the Dock then shows two
icons.
U12. The user changes the channel, so Zinnia drops the update that it has downloaded. The file
stays in memory until Zinnia is closed, and every further change adds another one. macOS goes on
counting memory that a program has given back, so only Windows and Linux can show this.

## What a check for updates shows

Suite: `update-channel-check`.

U13. Zinnia looks for an update while a job runs. "Checking updates" or "Idle" replaces the text of
the job, so it looks as if the job had ended.
U14. The user looks for an update while Browse is open in Basic. The text about it stays there for
good.
U15. The user changes from Beta to Stable in the setup. The beta version that Zinnia has found
before can still be installed.
U16. A question about a job is open when the check ends, and the user answers it with Cancel.
"Checking updates" stays in the status line of Power.

## Not covered

- The real installer on Windows. `docs/validation/v080-windows-installer.failure-modes.md`
  covers it, together with an update from the last release.
- An app in a folder that only an administrator can change. It needs a password.
- The signature of the released files. `npm run validate:updater:live` checks it.
