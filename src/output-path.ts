import { $ } from "./utils";
import { state } from "./state";
import {
  deriveOutputArchivePath,
  outputPathForFormatChange,
  resolveOutputArchiveAutofill,
} from "./extract-path";

// Where Power saves the next archive. The place follows the list until the user types one.

/** Derives the place from the list, the name and the format. A typed place stays. */
export function fillOutputPath(): void {
  const output = $<HTMLInputElement>("output-path");
  const name = $<HTMLInputElement>("archive-name").value;
  const next = resolveOutputArchiveAutofill(
    output.value,
    state.lastAutoOutputPath,
    state.inputs,
    $<HTMLSelectElement>("format").value,
    name === "" ? undefined : name,
  );
  if (!next) return;
  output.value = next;
  state.lastAutoOutputPath = next;
}

/** Gives the place the ending of the format. Belongs after everything that changes it. */
export function syncOutputPathForFormat(): void {
  const output = $<HTMLInputElement>("output-path");
  const format = $<HTMLSelectElement>("format").value;
  const current = output.value;
  const wasAutofilled = !current || current === state.lastAutoOutputPath;
  const next = outputPathForFormatChange(
    current,
    state.lastAutoOutputPath,
    format,
    $<HTMLInputElement>("archive-name").value,
    (customName) => deriveOutputArchivePath(state.inputs, format, customName),
  );
  if (!next || next === current) return;
  output.value = next;
  if (wasAutofilled) state.lastAutoOutputPath = next;
}

/** Forgets the name and the place of the last archive, so the next list gets its own. */
export function resetOutputPath(): void {
  state.lastAutoOutputPath = null;
  $<HTMLInputElement>("output-path").value = "";
  $<HTMLInputElement>("archive-name").value = "";
}
