import { $ } from "../utils";
import {
  closeSelectiveExtractModal,
  setSelectiveExtractSearch,
  selectAllVisibleInPicker,
  clearPickerSelection,
  runSelectiveExtractFromModal,
  syncSelectiveDestinationAfterBrowseChoice,
  syncDestinationWhilePickerOpen,
} from "../archive";
import { chooseExtract } from "../files";
import { wirePasswordToggle } from "../power-helpers";
import { state } from "../state";
import { syncBasicBeforeRun } from "../basic";

/** A user close waits while a run owns the modal; the run closes it itself. */
function closeUnlessRunning(): void {
  if (!state.running) closeSelectiveExtractModal();
}

export function wireSelectiveModalEvents(): void {
  $("close-selective").addEventListener("click", closeUnlessRunning);
  $("selective-cancel").addEventListener("click", closeUnlessRunning);
  $("selective-search").addEventListener("input", () => {
    setSelectiveExtractSearch(
      $<HTMLInputElement>("selective-search").value,
      true,
    );
  });
  $("selective-select-all").addEventListener("click", selectAllVisibleInPicker);
  $("selective-clear").addEventListener("click", clearPickerSelection);
  $("selective-confirm").addEventListener("click", () => {
    const giveFormBack = syncBasicBeforeRun();
    void runSelectiveExtractFromModal().finally(giveFormBack);
  });
  $("selective-overlay").addEventListener("click", (e) => {
    if (e.target === e.currentTarget) closeUnlessRunning();
  });
  $("selective-browse-dest").addEventListener("click", async () => {
    await chooseExtract();
    syncSelectiveDestinationAfterBrowseChoice();
  });
  $("selective-dest").addEventListener("input", () => {
    syncDestinationWhilePickerOpen($<HTMLInputElement>("selective-dest").value);
  });

  wirePasswordToggle("browse-password", "toggle-browse-password");
}
