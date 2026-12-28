/**
 * `currentFile` value the backend sends while it copies the archive byte by
 * byte before extraction. Renderers should show it as-is, not as a file name.
 */
export const SAFE_COPY_PROGRESS_LABEL =
  "Preparing a safe copy of the archive...";

export interface ProgressUpdate {
  percent?: number;
  filesDone?: number;
  currentFile?: string;
}

/** The time left if the rest goes on like the part since `startPercent`. */
export function formatEta(
  elapsedMs: number,
  percent: number,
  startPercent = 0,
): string {
  if (percent <= startPercent || percent >= 100 || elapsedMs <= 0) return "";
  const remainingMs = (elapsedMs * (100 - percent)) / (percent - startPercent);
  const remainingSec = Math.round(remainingMs / 1000);
  if (remainingSec < 1) return "";
  if (remainingSec < 60) return `~${remainingSec}s left`;
  const minutes = Math.floor(remainingSec / 60);
  const seconds = remainingSec % 60;
  return `~${minutes}m ${seconds.toString().padStart(2, "0")}s left`;
}

export interface RunClock {
  restart(): void;
  /** The time that the run still needs, or "" while it is unknown. */
  timeLeft(percent: number): string;
}

/**
 * Starts with the first percentage of a run. The checks before it and the time
 * to type a password say nothing about the speed of the rest.
 */
export function createRunClock(): RunClock {
  let first: { at: number; percent: number } | null = null;
  let last = 0;
  return {
    restart() {
      first = null;
    },
    timeLeft(percent) {
      // A lower percentage starts the next part: the copy, then the unpacking.
      if (!first || percent < last) first = { at: Date.now(), percent };
      last = percent;
      return formatEta(Date.now() - first.at, percent, first.percent);
    },
  };
}
