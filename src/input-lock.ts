import { state } from "./state";

/** True while a job runs or the list of inputs is about to change. */
export function isInputListLocked(): boolean {
  return (
    state.running || state.operationPreparing || state.incomingPathsApplying
  );
}

const INPUT_BUTTONS =
  "#add-files, #add-folder, #clear-inputs, [data-input-remove], [data-basic-input-picker]";

/**
 * Locks or unlocks every button that changes the list. Call it whenever the lock
 * changes, because the rows can be drawn at any time, also while it is locked.
 */
export function refreshInputButtons(): void {
  const locked = isInputListLocked();
  document
    .querySelectorAll<HTMLButtonElement>(INPUT_BUTTONS)
    .forEach((button) => {
      button.disabled = locked;
    });
}

export function isInputListButton(button: Element): boolean {
  return button.matches(INPUT_BUTTONS);
}
