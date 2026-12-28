import { setMode } from "../ui";
import {
  cancelAction,
  openSelectiveExtractModal,
  testArchive,
} from "../archive";
import {
  setBasicView,
  syncBasicBrowsePasswordToPower,
  syncBasicExtractToPower,
} from "./sync";
import { handleBasicExtractAction } from "./actions";

export function wireBasicBrowseEvents(): void {
  const extractAllBtn = document.getElementById("basic-browse-extract-all");
  if (extractAllBtn) {
    extractAllBtn.addEventListener("click", () => {
      const typedPassword =
        (
          document.getElementById(
            "basic-browse-password",
          ) as HTMLInputElement | null
        )?.value ?? "";
      setMode("extract");
      setBasicView("extract");
      void handleBasicExtractAction(typedPassword || undefined);
    });
  }

  document
    .getElementById("basic-browse-selective")
    ?.addEventListener("click", () => {
      // The list has the folder and the password of Power.
      syncBasicExtractToPower();
      syncBasicBrowsePasswordToPower();
      void openSelectiveExtractModal();
    });

  const testBtn = document.getElementById("basic-browse-test");
  if (testBtn) {
    testBtn.addEventListener("click", () => {
      syncBasicBrowsePasswordToPower();
      void testArchive();
    });
  }
  document
    .getElementById("basic-browse-cancel")
    ?.addEventListener("click", () => {
      void cancelAction();
    });
}
