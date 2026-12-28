# Windows installer: ways it can fail

Written before the code. Until now nothing ran the installer in a test: the hooks
in `src-tauri/windows/nsis-hooks.nsh` were only compared as text. The new E2E test
`e2e/installer/windows-installer.test.js` installs, updates and uninstalls the
real installer on Windows and compares the registry before and after.

"Other archiver" means a program that wrote its own class as the default of a
type in `HKCU\Software\Classes\.<type>`, as 7-Zip and WinRAR do. The choice in the
Windows settings (`UserChoice`) is stronger and is never touched.

## Default apps

- I1. An update makes Zinnia the default again for a type that another archiver
  has taken since the installation. The same happens on every update.
- I2. The manual update does the same. Its first choice, "Uninstall before
  installing", runs the old uninstaller, so the new installer finds an empty
  computer and behaves like a first installation.
- I3. The fix goes too far: types that belong to Zinnia go back to the program
  that had them before Zinnia was installed.
- I4. The fix goes too far: a type that no program opens stays that way after an
  update.
- I5. The default names a program that was removed in the meantime. It would stay,
  and the file would open with nothing.
- I24. A program that is installed for all users has taken the type. It deleted the
  value in the user account and has its own in `HKLM`. A check that reads only the
  user account sees a free type and takes it back.
- I25. A new version opens a new type, and an update takes it from the program that
  had it. The rule is the same for all types: an update takes only what no program
  opens.
- I6. The first installation no longer makes Zinnia the default.
- I7. The uninstaller then restores the wrong program, or leaves values of Zinnia
  in the key of the type.
- I8. Values of other programs in the same keys (`Content Type`,
  `OpenWithProgids`) are lost in an update or an uninstall.
- I9. An installation that was cancelled at the question about the running app has
  already changed something.
- I27. A type had another program before Zinnia. Since the installation, a program that
  is installed for all users has taken it. The uninstall gives it to the first one.
- I28. The program that had the type before Zinnia has been removed. The uninstall
  still gives the type to it, and the file opens with nothing.
- I29. An update by hand runs the uninstaller of a version that has these hooks, too.
  It gives types away, and the new installer does not take them back.

## Uninstall

- I10. A silent uninstall (`/S`) waits for a click. Nobody sees the message, and a
  management tool waits for ever.
- I11. The user cancels the uninstall at the question about the running app. The
  menu of Windows 11 is gone by then, and the app stays without it.
- I12. The query for the menu packages fails, and that counts as "removed". The
  files are deleted, the packages stay, and Explorer shows dead entries.
- I13. The opposite: on a computer where the query can never work, the uninstall
  is refused for ever, although no package can be there.
- I14. The script is blocked by a policy although packages are registered. The
  uninstall is refused for ever, too.
- I15. The app runs during a silent uninstall and is not closed, so its files stay.
- I16. A failed or cancelled uninstall ends with the exit code of a success.
- I17. After the uninstall something of Zinnia is left in the registry: an empty
  key, an old verb, an entry in Default Apps.
- I18. After the uninstall files are left in the installation folder, because
  Explorer still uses the menu DLL.
- I26. A silent installation waits for a click at the message about a link in place
  of the menu folder.
- I30. PowerShell or the package service stays blocked. The menu can then never be
  removed, so the user can never uninstall Zinnia.

## Menu of Windows 11

- I19. The installer was started from PowerShell 7. Its module path is inherited,
  `Get-AuthenticodeSignature` does not load, and the menu is not registered.
- I20. The menu packages of the old version stay registered after an update, or
  the new ones point to the folder of the old version.
- I21. The old folder `shell-<version>` stays after an update.
- I22. The entry `ZinniaOpen` of 0.5.x stays in the classic menu, next to the new
  ones, after an update from 0.5.x.
- I23. The classic entries and the menu of Windows 11 are both there, so every
  entry appears twice.

## Known limits

- The user cancels an update by hand after the old version was uninstalled. The next
  installation counts as a first one and takes every type.
- A menu DLL that Explorer uses is moved to the folder for temporary files. When that
  folder is on another drive, the DLL stays where it is.
- Another app made with Tauri can use the same class names, such as `zip`. The app that
  is installed or removed last then changes the entries of the other one.

## The test itself

- T1. It runs on the computer of a developer and changes the default apps there.
  It must refuse to start outside CI.
- T2. It passes without having installed anything, because the installer ended
  early. Every case checks files, registry and version of what it installed.
- T3. A window waits for a click that never comes. Every run of the installer has
  a time limit, and the test then says which window was open.
- T4. The packages of the test are not signed, so the menu is never registered and
  the cases about it test nothing. The test signs them with its own certificate
  and first checks that Windows lists them.
- T5. The update starts from an installer that nobody has. The old version is the
  released one, not a second build of the new code.
