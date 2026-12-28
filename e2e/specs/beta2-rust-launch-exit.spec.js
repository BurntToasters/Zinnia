import assert from "node:assert/strict";
import { $ } from "@wdio/globals";
import { invokeBackend, waitForMainWindow } from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;

describe("beta2 rust launch and exit", function () {
  this.timeout(120_000);

  before(async () => {
    await waitForMainWindow();
  });

  it("cold launch without argv carries no open request", async () => {
    const mode = await invokeBackend("get_initial_mode");
    assert.equal(
      mode,
      "",
      "a cold launch without argv must not inherit an open mode",
    );

    const handoffError = await invokeBackend("get_shell_handoff_error");
    assert.equal(
      handoffError,
      null,
      "a cold launch without argv must not report a shell handoff error",
    );

    const mainVisible = await $("#basic-workspace").isDisplayed();
    assert.equal(mainVisible, true, "the main workspace must be shown");

    writeEvidence(EVIDENCE_DIR, "beta2-rust-launch-exit-cold-idle", {
      scenario: "beta2-rust-launch-exit-cold-idle",
      launchArgv: [],
      initialMode: mode,
      shellHandoffError: handoffError,
      mainWorkspaceVisible: mainVisible,
    });
  });
});
