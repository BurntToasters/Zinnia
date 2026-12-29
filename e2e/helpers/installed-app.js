import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync, spawnSync } from "node:child_process";
import { REPO_ROOT } from "./profile.js";

const isMac = process.platform === "darwin";
const isWindows = process.platform === "win32";
const NEW_VERSION = "99.0.0";
const BUNDLE_ID = "run.rosie.zinnia.e2e";
const LAUNCH_SERVICES =
  "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

/** Stands in for a new version of Zinnia. It only notes how it was started. */
const PROGRAM = `fn main() {
    let replayed = std::env::var("ZINNIA_RESTART_REPLAY").is_ok();
    let mut lines = vec![format!("replayed={replayed}")];
    lines.extend(std::env::args().skip(1));
    std::fs::write(env!("ZINNIA_E2E_STARTED"), lines.join("\\n") + "\\n").unwrap();
}
`;

/** `LSUIElement` keeps the new version out of the Dock. It opens no file type. */
const infoPlist = (version) => `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>zinnia</string>
  <key>CFBundleIdentifier</key><string>${BUNDLE_ID}</string>
  <key>CFBundleName</key><string>Zinnia</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
`;

/** Makes a macOS app of these programs. Returns the folder that holds them. */
function writeBundle(app, version, programs) {
  const folder = path.join(app, "Contents", "MacOS");
  fs.mkdirSync(folder, { recursive: true });
  fs.writeFileSync(
    path.join(app, "Contents", "Info.plist"),
    infoPlist(version),
  );
  for (const [name, file] of Object.entries(programs)) {
    fs.copyFileSync(
      file,
      path.join(folder, name),
      fs.constants.COPYFILE_FICLONE,
    );
  }
  return folder;
}

/** Builds the new version. Returns the program and the file that a release offers. */
function buildNewVersion(folder, started) {
  const source = path.join(folder, "new-version.rs");
  const program = path.join(folder, `new-version${isWindows ? ".exe" : ""}`);
  fs.writeFileSync(source, PROGRAM);
  // The repository says which compiler to use.
  execFileSync("rustc", ["--edition", "2021", "-o", program, source], {
    cwd: REPO_ROOT,
    env: { ...process.env, ZINNIA_E2E_STARTED: started },
    stdio: ["ignore", "inherit", "inherit"],
  });
  if (!isMac) return { program, file: program };
  writeBundle(path.join(folder, "Zinnia.app"), NEW_VERSION, {
    zinnia: program,
  });
  const file = path.join(folder, "Zinnia.app.tar.gz");
  execFileSync("tar", ["-czf", file, "-C", folder, "Zinnia.app"], {
    env: { ...process.env, COPYFILE_DISABLE: "1" },
  });
  return { program, file };
}

/** Removes what macOS keeps of the app outside the folders of the test profile. */
export function forgetInstalledApp(profile) {
  if (!isMac) return;
  const app = path.join(fs.realpathSync(profile.work), "installed/Zinnia.app");
  spawnSync(LAUNCH_SERVICES, ["-u", app], { stdio: "ignore" });
  spawnSync("defaults", ["delete", BUNDLE_ID], { stdio: "ignore" });
  const preferences = path.join(os.homedir(), "Library", "Preferences");
  fs.rmSync(path.join(preferences, `${BUNDLE_ID}.plist`), { force: true });
}

/**
 * Puts the app where an update can replace it: into a bundle on macOS, and beside an
 * AppImage on Linux. On Windows an update only starts the new installer. Returns the
 * environment of the suite. The build is not possible in the suite, because that has the
 * folders of a test profile.
 */
export function prepareSelfUpdate(profile, binary, appArguments) {
  // Tauri does not update an app that was started through a link, and the folder for
  // temporary files on macOS is behind one.
  const work = fs.realpathSync(profile.work);
  const folder = path.join(work, "installed");
  const build = path.join(work, "new-version");
  const started = path.join(work, "started.txt");
  fs.mkdirSync(folder);
  fs.mkdirSync(build);
  const info = {
    version: NEW_VERSION,
    arguments: appArguments,
    folder,
    started,
    ...buildNewVersion(build, started),
  };
  const suite = (installed, env = {}) => ({
    ...env,
    ZINNIA_E2E_CASE: JSON.stringify({ ...info, installed }),
  });
  if (isMac) {
    const beside = path.dirname(binary);
    const programs = writeBundle(path.join(folder, "Zinnia.app"), "0.1.0", {
      zinnia: binary,
      "7z": path.join(beside, "7z"),
    });
    const installed = path.join(programs, "zinnia");
    return suite(installed, {
      ZINNIA_E2E_BINARY: installed,
      // A bundle has its own folders in the Library of the user, whatever HOME says.
      CFFIXED_USER_HOME: profile.env.HOME,
    });
  }
  if (isWindows) return suite(null);
  const installed = path.join(folder, "Zinnia.AppImage");
  fs.writeFileSync(installed, "the old version", { mode: 0o755 });
  return suite(installed, { APPIMAGE: installed });
}
