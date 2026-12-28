import { $ } from "../utils";
import { state } from "../state";
import { fillOutputPath } from "../output-path";
import { applyCompressionConfig, readCompressionConfig } from "../presets";

// A job in Basic runs with the form of Power. It only borrows the form: when the job has
// ended, Power has all its values back.

/** What Basic does not offer is off during its jobs. */
const POWER_ONLY_BOXES = ["update-mode", "store-timestamps"];
const POWER_ONLY_TEXTS = ["extra-args", "extract-extra-args"];

const BOXES = [...POWER_ONLY_BOXES, "encrypt-headers"];
const TEXTS = [
  ...POWER_ONLY_TEXTS,
  "preset",
  "split-size",
  "split-custom",
  "archive-name",
];

const inputs = (ids: string[]) => ids.map((id) => $<HTMLInputElement>(id));

/** Prepares the form for a job in Basic. The result puts everything back. */
export function borrowPowerForm(): () => void {
  const compression = readCompressionConfig();
  const texts = inputs(TEXTS).map((field) => [field, field.value] as const);
  const boxes = inputs(BOXES).map((box) => [box, box.checked] as const);
  const customSize = $("split-custom-field");
  const isCustomSizeHidden = customSize.hidden;
  const output = $<HTMLInputElement>("output-path");
  const typedOutput =
    output.value === state.lastAutoOutputPath ? "" : output.value;

  for (const box of inputs(POWER_ONLY_BOXES)) box.checked = false;
  for (const field of inputs(POWER_ONLY_TEXTS)) field.value = "";

  return () => {
    // The format comes first, because it decides which options there are.
    applyCompressionConfig(compression);
    for (const [field, value] of texts) field.value = value;
    for (const [box, isChecked] of boxes) {
      box.checked = isChecked && !box.disabled;
    }
    customSize.hidden = isCustomSizeHidden;
    output.value = typedOutput;
    state.lastAutoOutputPath = null;
    fillOutputPath();
  };
}
