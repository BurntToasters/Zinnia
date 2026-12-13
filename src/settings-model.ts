import { parseThreads } from "./utils.ts";

export type ThemePreference = "system" | "light" | "dark";
export type ArchiveFormat = "7z" | "zip" | "tar" | "gzip" | "bzip2" | "xz";
export type LogVerbosity = "info" | "debug";
export type UpdateChannel = "auto" | "stable" | "beta";
type WorkingMode = "add" | "extract" | "browse";
export type WorkspaceMode = "basic" | "power";
export type UiDensity = "comfortable" | "compact";
export type ArchiveOpenAction = "extract" | "browse";
type AutoCloseDelay = -1 | 0 | 1.5 | 3 | 5 | 10;

const POWER_WINDOW_WIDTH_MIN = 800;
const POWER_WINDOW_WIDTH_MAX = 4096;
const POWER_WINDOW_HEIGHT_MIN = 600;
const POWER_WINDOW_HEIGHT_MAX = 2160;

export interface CustomPreset {
  name: string;
  format: string;
  level: string;
  method: string;
  dict: string;
  wordSize: string;
  solid: string;
}

export interface UserSettings {
  theme: ThemePreference;
  format: ArchiveFormat;
  level: string;
  method: string;
  dict: string;
  wordSize: string;
  solid: string;
  threads: number;
  encryptHeaders: boolean;
  autoCheckUpdates: boolean;
  updateChannel: UpdateChannel;
  localLoggingEnabled: boolean;
  logVerbosity: LogVerbosity;
  /** Hidden About-logo debug mode; off by default, no console work when false. */
  debug: boolean;
  /** Remember Debug Console pop-out across launches when debug stays on. */
  debugConsolePoppedOut: boolean;
  lastMode: WorkingMode;
  showActivityPanel: boolean;
  workspaceMode: WorkspaceMode;
  uiDensity: UiDensity;
  osIntegrationDismissed: boolean;
  /** Keep process resident after quick-extract so the next file-open is warm. */
  quickExtractKeepWarm: boolean;
  /** Idle minutes before warm-resident quick-extract exits (5/10/30/60). */
  quickExtractWarmIdleMinutes: number;
  /** What one archive opened without a command does: quick extract or Browse. */
  archiveOpenAction: ArchiveOpenAction;
  /** Notify when a quick extraction succeeds. Asked for once, on turn-on. */
  extractNotify: boolean;
  /**
   * macOS/Windows: translucent Basic window with OS-native blur.
   * Ignored on Linux (Basic stays opaque).
   */
  basicWindowEffects: boolean;
  customPresets: CustomPreset[];
  powerWindowWidth: number;
  powerWindowHeight: number;
  setupComplete: boolean;
  extractAutoCloseSeconds: AutoCloseDelay;
}

export interface LoadSettingsResult {
  settings: UserSettings;
  extras: Record<string, unknown>;
  malformed: boolean;
  warning?: string;
}

export const SETTING_DEFAULTS: UserSettings = {
  theme: "system",
  format: "7z",
  level: "5",
  // Same values as the Balanced preset in presets.ts, so a first run shows it.
  method: "lzma2",
  dict: "64m",
  wordSize: "64",
  solid: "4g",
  threads: 8,
  encryptHeaders: false,
  autoCheckUpdates: true,
  updateChannel: "auto",
  localLoggingEnabled: false,
  logVerbosity: "info",
  debug: false,
  debugConsolePoppedOut: false,
  lastMode: "add",
  showActivityPanel: false,
  workspaceMode: "basic",
  uiDensity: "comfortable",
  osIntegrationDismissed: false,
  // Off by default: quick-extract should fully quit when its window closes.
  // Opt in via Settings for faster subsequent file-association opens.
  quickExtractKeepWarm: false,
  quickExtractWarmIdleMinutes: 10,
  archiveOpenAction: "extract",
  extractNotify: false,
  basicWindowEffects: true,
  customPresets: [],
  powerWindowWidth: 1100,
  powerWindowHeight: 720,
  setupComplete: false,
  extractAutoCloseSeconds: 1.5,
};

function clampWindowDimension(
  value: unknown,
  fallback: number,
  min: number,
  max: number,
): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return fallback;
  const rounded = Math.round(value);
  return Math.min(max, Math.max(min, rounded));
}

export function sanitizePowerWindowSize(
  width: unknown,
  height: unknown,
  fallbackWidth = SETTING_DEFAULTS.powerWindowWidth,
  fallbackHeight = SETTING_DEFAULTS.powerWindowHeight,
): { width: number; height: number } {
  return {
    width: clampWindowDimension(
      width,
      fallbackWidth,
      POWER_WINDOW_WIDTH_MIN,
      POWER_WINDOW_WIDTH_MAX,
    ),
    height: clampWindowDimension(
      height,
      fallbackHeight,
      POWER_WINDOW_HEIGHT_MIN,
      POWER_WINDOW_HEIGHT_MAX,
    ),
  };
}

const THEMES = new Set<ThemePreference>(["system", "light", "dark"]);
const FORMATS = new Set<ArchiveFormat>([
  "7z",
  "zip",
  "tar",
  "gzip",
  "bzip2",
  "xz",
]);
const LOG_VERBOSITY = new Set<LogVerbosity>(["info", "debug"]);
const UPDATE_CHANNELS = new Set<UpdateChannel>(["auto", "stable", "beta"]);
const WORKING_MODES = new Set<WorkingMode>(["add", "extract", "browse"]);
const WORKSPACE_MODES = new Set<WorkspaceMode>(["basic", "power"]);
const UI_DENSITIES = new Set<UiDensity>(["comfortable", "compact"]);

// Compression parameter allow-sets: reject corrupt/hostile persisted values
// that would otherwise flow into 7z as -mx=, -m0=, -md=, -mfb=, -ms= switches.
const VALID_LEVELS = new Set(["0", "1", "3", "5", "7", "9"]);
const VALID_METHODS = new Set([
  "",
  "lzma",
  "lzma2",
  "deflate",
  "deflate64",
  "copy",
]);
const RETIRED_METHODS = new Set(["ppmd", "bzip2", "zstd"]);
/**
 * Methods the runtime can configure for each format. Must match `validMethods`
 * in presets.ts. An empty list means the format has no method choice.
 */
export const COMPRESSION_METHODS_BY_FORMAT: Readonly<
  Record<ArchiveFormat, readonly string[]>
> = {
  "7z": ["lzma2", "lzma"],
  zip: ["deflate", "lzma"],
  tar: [],
  gzip: [],
  bzip2: [],
  xz: [],
};

/** Keep a method the format supports; otherwise use its first supported one. */
function normalizeMethodForFormat(
  format: ArchiveFormat,
  method: string,
): string {
  const allowed = COMPRESSION_METHODS_BY_FORMAT[format];
  if (allowed.length === 0) return "";
  return allowed.includes(method) ? method : allowed[0];
}

const VALID_DICTS = new Set([
  "",
  "64k",
  "256k",
  "1m",
  "2m",
  "4m",
  "8m",
  "16m",
  "32m",
  "64m",
  "128m",
  "256m",
  "512m",
  "1g",
  "1536m",
]);
const VALID_WORD_SIZES = new Set([
  "",
  "8",
  "12",
  "16",
  "24",
  "32",
  "48",
  "64",
  "96",
  "128",
  "192",
  "256",
  "273",
]);
const VALID_SOLIDS = new Set([
  "",
  "off",
  "on",
  "solid",
  "1g",
  "2g",
  "4g",
  "8g",
  "16g",
  "32g",
  "64g",
  "e1g",
  "e2g",
  "e4g",
  "e8g",
  "e16g",
  "e32g",
  "e64g",
]);
const USER_SETTING_KEYS = new Set<keyof UserSettings>([
  "theme",
  "format",
  "level",
  "method",
  "dict",
  "wordSize",
  "solid",
  "threads",
  "encryptHeaders",
  "autoCheckUpdates",
  "updateChannel",
  "localLoggingEnabled",
  "logVerbosity",
  "debug",
  "debugConsolePoppedOut",
  "lastMode",
  "showActivityPanel",
  "workspaceMode",
  "uiDensity",
  "osIntegrationDismissed",
  "quickExtractKeepWarm",
  "quickExtractWarmIdleMinutes",
  "archiveOpenAction",
  "extractNotify",
  "basicWindowEffects",
  "customPresets",
  "powerWindowWidth",
  "powerWindowHeight",
  "setupComplete",
  "extractAutoCloseSeconds",
]);

const WARM_IDLE_MINUTES = new Set([5, 10, 30, 60]);
const ARCHIVE_OPEN_ACTIONS = new Set<ArchiveOpenAction>(["extract", "browse"]);

function asWarmIdleMinutes(value: unknown, fallback: number): number {
  const n =
    typeof value === "number"
      ? value
      : typeof value === "string"
        ? Number(value)
        : NaN;
  if (!Number.isFinite(n)) return fallback;
  const rounded = Math.round(n);
  return WARM_IDLE_MINUTES.has(rounded) ? rounded : fallback;
}

const AUTO_CLOSE_DELAYS = new Set<AutoCloseDelay>([-1, 0, 1.5, 3, 5, 10]);

function asAutoCloseDelay(
  value: unknown,
  fallback: AutoCloseDelay,
): AutoCloseDelay {
  const n =
    typeof value === "number"
      ? value
      : typeof value === "string"
        ? Number(value)
        : NaN;
  if (!Number.isFinite(n)) return fallback;
  return AUTO_CLOSE_DELAYS.has(n as AutoCloseDelay)
    ? (n as AutoCloseDelay)
    : fallback;
}

/** Clamp raw settings / IPC values to the supported auto-close delays. */
export function normalizeAutoCloseDelay(
  value: unknown,
  fallback: AutoCloseDelay = 1.5,
): AutoCloseDelay {
  return asAutoCloseDelay(value, fallback);
}

export const MAX_CUSTOM_PRESETS = 50;

function optionalPresetField<T extends string>(
  value: unknown,
  valid: Set<T>,
  fallback: T,
): T | null {
  if (typeof value !== "string") return fallback;
  return valid.has(value as T) ? (value as T) : null;
}

function asCustomPresets(
  value: unknown,
  fallback: CustomPreset[],
): CustomPreset[] {
  if (!Array.isArray(value)) return [...fallback];
  const presets: CustomPreset[] = [];
  const seen = new Set<string>();
  for (const item of value) {
    const r = asRecord(item);
    const name = asString(r.name, "").trim();
    if (!name || seen.has(name)) continue;
    const format = optionalPresetField(
      r.format,
      FORMATS,
      SETTING_DEFAULTS.format,
    );
    const level = optionalPresetField(
      r.level,
      VALID_LEVELS,
      SETTING_DEFAULTS.level,
    );
    const method =
      typeof r.method === "string" && RETIRED_METHODS.has(r.method)
        ? SETTING_DEFAULTS.method
        : optionalPresetField(r.method, VALID_METHODS, SETTING_DEFAULTS.method);
    const normalizedMethod =
      format === null || method === null
        ? null
        : normalizeMethodForFormat(format, method);
    const dict = optionalPresetField(
      r.dict,
      VALID_DICTS,
      SETTING_DEFAULTS.dict,
    );
    const wordSize = optionalPresetField(
      r.wordSize,
      VALID_WORD_SIZES,
      SETTING_DEFAULTS.wordSize,
    );
    const solid = optionalPresetField(
      r.solid,
      VALID_SOLIDS,
      SETTING_DEFAULTS.solid,
    );
    // "" is a valid "use 7-Zip's default" value for the optional fields;
    // only null means the persisted value was rejected.
    if (
      format === null ||
      level === null ||
      normalizedMethod === null ||
      dict === null ||
      wordSize === null ||
      solid === null
    ) {
      continue;
    }
    seen.add(name);
    presets.push({
      name,
      format,
      level,
      method: normalizedMethod,
      dict,
      wordSize,
      solid,
    });
    if (presets.length >= MAX_CUSTOM_PRESETS) break;
  }
  return presets;
}

function asRecord(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  return value as Record<string, unknown>;
}

function asBoolean(value: unknown, fallback: boolean): boolean {
  return typeof value === "boolean" ? value : fallback;
}

function asString(value: unknown, fallback: string): string {
  return typeof value === "string" ? value : fallback;
}

function asSetValue<T extends string>(
  value: unknown,
  valid: Set<T>,
  fallback: T,
): T {
  return typeof value === "string" && valid.has(value as T)
    ? (value as T)
    : fallback;
}

export function normalizeUserSettings(
  input: unknown,
  fallback: UserSettings = SETTING_DEFAULTS,
): UserSettings {
  const settings = asRecord(input);
  const powerWindowSize = sanitizePowerWindowSize(
    settings.powerWindowWidth,
    settings.powerWindowHeight,
    fallback.powerWindowWidth,
    fallback.powerWindowHeight,
  );
  const format = asSetValue(settings.format, FORMATS, fallback.format);
  return {
    theme: asSetValue(settings.theme, THEMES, fallback.theme),
    format,
    level: asSetValue(settings.level, VALID_LEVELS, fallback.level),
    method: normalizeMethodForFormat(
      format,
      asSetValue(settings.method, VALID_METHODS, fallback.method),
    ),
    dict: asSetValue(settings.dict, VALID_DICTS, fallback.dict),
    wordSize: asSetValue(
      settings.wordSize,
      VALID_WORD_SIZES,
      fallback.wordSize,
    ),
    solid: asSetValue(settings.solid, VALID_SOLIDS, fallback.solid),
    threads: parseThreads(
      String(settings.threads ?? fallback.threads),
      fallback.threads,
    ),
    encryptHeaders: asBoolean(settings.encryptHeaders, fallback.encryptHeaders),
    autoCheckUpdates: asBoolean(
      settings.autoCheckUpdates,
      fallback.autoCheckUpdates,
    ),
    updateChannel: asSetValue(
      settings.updateChannel,
      UPDATE_CHANNELS,
      fallback.updateChannel,
    ),
    localLoggingEnabled: asBoolean(
      settings.localLoggingEnabled,
      fallback.localLoggingEnabled,
    ),
    logVerbosity: asSetValue(
      settings.logVerbosity,
      LOG_VERBOSITY,
      fallback.logVerbosity,
    ),
    debug: asBoolean(settings.debug, fallback.debug),
    debugConsolePoppedOut: asBoolean(
      settings.debugConsolePoppedOut,
      fallback.debugConsolePoppedOut,
    ),
    lastMode: asSetValue(settings.lastMode, WORKING_MODES, fallback.lastMode),
    showActivityPanel: asBoolean(
      settings.showActivityPanel,
      fallback.showActivityPanel,
    ),
    workspaceMode: asSetValue(
      settings.workspaceMode,
      WORKSPACE_MODES,
      fallback.workspaceMode,
    ),
    uiDensity: asSetValue(settings.uiDensity, UI_DENSITIES, fallback.uiDensity),
    osIntegrationDismissed: asBoolean(
      settings.osIntegrationDismissed,
      fallback.osIntegrationDismissed,
    ),
    quickExtractKeepWarm: asBoolean(
      settings.quickExtractKeepWarm,
      fallback.quickExtractKeepWarm,
    ),
    quickExtractWarmIdleMinutes: asWarmIdleMinutes(
      settings.quickExtractWarmIdleMinutes,
      fallback.quickExtractWarmIdleMinutes,
    ),
    archiveOpenAction: asSetValue(
      settings.archiveOpenAction,
      ARCHIVE_OPEN_ACTIONS,
      fallback.archiveOpenAction,
    ),
    extractNotify: asBoolean(settings.extractNotify, fallback.extractNotify),
    basicWindowEffects: asBoolean(
      settings.basicWindowEffects,
      fallback.basicWindowEffects,
    ),
    customPresets: asCustomPresets(
      settings.customPresets,
      fallback.customPresets,
    ),
    powerWindowWidth: powerWindowSize.width,
    powerWindowHeight: powerWindowSize.height,
    setupComplete: asBoolean(settings.setupComplete, fallback.setupComplete),
    extractAutoCloseSeconds: asAutoCloseDelay(
      settings.extractAutoCloseSeconds,
      fallback.extractAutoCloseSeconds,
    ),
  };
}

/** Legacy user keys and extras dropped on load and omitted on save. */
const DROPPED_SETTINGS_KEYS = new Set([
  "pathMode",
  "sfx",
  "deleteAfter",
  "_setupComplete",
]);

export function splitSettingsPayload(input: unknown): LoadSettingsResult {
  const obj = asRecord(input);
  const userOnly: Record<string, unknown> = {};
  const extras: Record<string, unknown> = {};

  for (const [key, value] of Object.entries(obj)) {
    if (key === "__proto__" || key === "constructor" || key === "prototype")
      continue;
    if (DROPPED_SETTINGS_KEYS.has(key)) continue;
    if (USER_SETTING_KEYS.has(key as keyof UserSettings)) {
      userOnly[key] = value;
    } else {
      extras[key] = value;
    }
  }

  if (obj._setupComplete === true && userOnly.setupComplete !== true) {
    userOnly.setupComplete = true;
  }

  return {
    settings: normalizeUserSettings(userOnly, SETTING_DEFAULTS),
    extras,
    malformed: false,
  };
}

export function parseSettingsRaw(raw: string): LoadSettingsResult {
  try {
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {
        settings: { ...SETTING_DEFAULTS },
        extras: {},
        malformed: true,
        warning:
          "Settings file did not contain an object. Defaults were loaded.",
      };
    }
    return splitSettingsPayload(parsed);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    return {
      settings: { ...SETTING_DEFAULTS },
      extras: {},
      malformed: true,
      warning: `Settings file is malformed (${msg}). Defaults were loaded.`,
    };
  }
}

export function mergeSettingsPayload(
  settings: UserSettings,
  extras: Record<string, unknown> = {},
): Record<string, unknown> {
  const cleanedExtras: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(extras)) {
    if (DROPPED_SETTINGS_KEYS.has(key)) continue;
    cleanedExtras[key] = value;
  }
  return { ...cleanedExtras, ...settings };
}
