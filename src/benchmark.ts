import { cancelOwnJob, invokeRun7z } from "./archive/backend-ipc";
import { setRunning, setStatus } from "./ui";
import { state } from "./state";
import { $ } from "./utils";

/** The benchmark that runs. It never rejects. */
let currentBenchmark: Promise<void> | null = null;

function groupThousands(digits: string): string {
  return digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

// Pull the overall rating from 7z benchmark output. The trailing "Tot:" line
// ends with the combined compress/decompress rating, which 7-Zip reports in MIPS.
export function parseBenchmarkSummary(stdout: string): string | null {
  const lines = stdout.split(/\r?\n/);
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i].trim();
    if (line.startsWith("Tot:")) {
      const nums = line.match(/\d+/g);
      if (nums && nums.length > 0) {
        const rating = nums[nums.length - 1];
        return `Rating: ${groupThousands(rating)} MIPS`;
      }
    }
  }
  return null;
}

function setBenchmarkControls(running: boolean): void {
  const button = $("run-benchmark") as HTMLButtonElement;
  const cancel = $("cancel-benchmark") as HTMLButtonElement;
  button.disabled = running;
  cancel.hidden = !running;
  cancel.disabled = !running;
}

export async function runBenchmark(): Promise<void> {
  if (state.running) return;
  currentBenchmark = measure();
  await currentBenchmark;
  currentBenchmark = null;
}

/** Cancels the benchmark, if one runs, and waits until it has ended if that was possible. */
export async function stopBenchmark(): Promise<void> {
  if (!currentBenchmark) return;
  await cancelBenchmark();
  if (state.cancelRequested) await currentBenchmark;
}

// The main window can cancel it too, like every job.
async function measure(): Promise<void> {
  const result = $("benchmark-result");
  state.cancelRequested = false;
  state.batchCancelled = false;
  setRunning(true, { isBehindDialog: true });
  setBenchmarkControls(true);
  result.textContent = "Running benchmark…";
  try {
    const res = await invokeRun7z<{ stdout: string; code: number }>({
      args: ["b"],
    });
    if (state.cancelRequested) {
      result.textContent = "Benchmark cancelled.";
      return;
    }
    if (res.code !== 0) {
      result.textContent = `Benchmark failed: 7-Zip exited with code ${res.code}.`;
      return;
    }
    const summary = parseBenchmarkSummary(res.stdout);
    result.textContent = summary ?? "Benchmark finished (no rating reported).";
  } catch (err) {
    if (state.cancelRequested) {
      result.textContent = "Benchmark cancelled.";
      return;
    }
    const msg = err instanceof Error ? err.message : String(err);
    result.textContent = `Benchmark failed: ${msg}`;
  } finally {
    setBenchmarkControls(false);
    setRunning(false, { isBehindDialog: true });
    setStatus("Idle");
  }
}

export async function cancelBenchmark(): Promise<void> {
  if (!state.running) return;
  state.cancelRequested = true;
  const cancel = $("cancel-benchmark") as HTMLButtonElement;
  const result = $("benchmark-result");
  cancel.disabled = true;
  result.textContent = "Cancelling benchmark…";
  try {
    await cancelOwnJob();
  } catch (err) {
    // The run is still going, so let the user try again.
    state.cancelRequested = false;
    cancel.disabled = false;
    const msg = err instanceof Error ? err.message : String(err);
    result.textContent = `Could not cancel the benchmark: ${msg}`;
  }
}
