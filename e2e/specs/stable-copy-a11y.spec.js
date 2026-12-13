import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  closeSettingsModalViaUi,
  dispatchDocumentKey,
  openSettingsModal,
  setSelectValue,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;

function textOf(id) {
  return browser.execute((target) => {
    const el = document.getElementById(target);
    return el ? (el.textContent ?? "").replace(/\s+/g, " ").trim() : null;
  }, id);
}

async function clickById(id) {
  await browser.execute((target) => {
    const el = document.getElementById(target);
    if (!el) throw new Error(`missing #${target}`);
    el.click();
  }, id);
}

describe("stable copy and accessibility: sentence-case actions, archive chip names and forced-colors focus", function () {
  this.timeout(5 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    await waitForArchiveIdle();
  });

  it("uses the updated auto-update, local logging and reset copy in Settings", async () => {
    await openSettingsModal();
    const copy = await browser.execute(() => {
      const text = (el) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();
      const autoItem = document
        .getElementById("s-auto-check-updates")
        ?.closest(".setting-item");
      const loggingItem = document
        .getElementById("title-local-logging")
        ?.closest(".setting-item");
      return {
        autoCheckDesc: text(autoItem?.querySelector(".setting-desc")),
        localLoggingTitle: text(document.getElementById("title-local-logging")),
        localLoggingDesc: text(loggingItem?.querySelector(".setting-desc")),
        resetLabel: text(document.getElementById("reset-settings")),
      };
    });
    await closeSettingsModalViaUi();

    assert.equal(
      copy.autoCheckDesc,
      "Check for updates when the app opens.",
      "the auto-update description still says it downloads updates",
    );
    assert.equal(
      copy.localLoggingTitle,
      "Local logging",
      "the Local logging switch name changed",
    );
    assert.equal(
      copy.localLoggingDesc,
      "Writes operations, paths and errors to a log file on this device.",
      "the local logging description did not change",
    );
    assert.equal(
      copy.resetLabel,
      "Reset and restart",
      "the reset button still uses an ampersand",
    );

    writeEvidence(EVIDENCE_DIR, "stable-copy-a11y-settings", {
      scenario: "settings-copy",
      ...copy,
    });
  });

  it("uses sentence-case quick action labels and names the button in the password feedback", async () => {
    await switchToPowerWorkspace();
    await setSelectValue("#format", "7z");
    await browser.execute(() => {
      const password = document.getElementById("password");
      if (!password) throw new Error("missing #password");
      password.value = "";
      password.dispatchEvent(new Event("input", { bubbles: true }));
    });

    const labels = await browser.execute(() => {
      const text = (id) => {
        const el = document.getElementById(id);
        return el ? (el.textContent ?? "").replace(/\s+/g, " ").trim() : null;
      };
      return {
        encryptRun: text("quick-add-encrypt-run"),
        testThenExtract: text("quick-extract-test-then-extract"),
      };
    });

    await browser.execute(() => {
      document.getElementById("quick-add-encrypt-run")?.click();
    });
    await browser.waitUntil(
      async () =>
        (await textOf("quick-action-feedback")) ===
        "Enter a password first, then choose Encrypt and run.",
      {
        timeout: 10_000,
        timeoutMsg: "the empty-password quick action feedback did not update",
      },
    );
    const feedback = await browser.execute(() => {
      const el = document.getElementById("quick-action-feedback");
      return {
        text: (el?.textContent ?? "").replace(/\s+/g, " ").trim(),
        hidden: el?.hidden ?? null,
      };
    });

    assert.equal(labels.encryptRun, "Encrypt and run");
    assert.equal(labels.testThenExtract, "Test, then extract");
    assert.equal(
      feedback.text,
      "Enter a password first, then choose Encrypt and run.",
    );
    assert.equal(feedback.hidden, false, "the feedback is still hidden");

    writeEvidence(EVIDENCE_DIR, "stable-copy-a11y-quick-actions", {
      scenario: "quick-actions-copy",
      ...labels,
      feedback: feedback.text,
      feedbackHidden: feedback.hidden,
    });
  });

  it("uses drag and extract wording in Basic while the home heading and open link stay", async () => {
    await switchToBasicWorkspace();
    const copy = await browser.execute(() => {
      const text = (selector) => {
        const el = document.querySelector(selector);
        return el ? (el.textContent ?? "").replace(/\s+/g, " ").trim() : null;
      };
      return {
        dropzoneTitle: text("#basic-dropzone-title"),
        dropzoneSubtitle: text("#basic-dropzone-subtitle"),
        homeTitle: text("#basic-home .basic-home__title"),
        extractHeading: text("#basic-extract h2.basic-section-title"),
        homeOpenLink: text("#basic-action-open"),
      };
    });

    assert.equal(copy.dropzoneTitle, "Drag files or archives here");
    assert.equal(copy.dropzoneSubtitle, "or click to choose");
    assert.equal(copy.homeTitle, "Drop files here");
    assert.equal(
      copy.extractHeading,
      "Extract an archive",
      "the Basic Extract heading still says Open an archive",
    );
    assert.equal(
      copy.homeOpenLink,
      "Open an archive",
      "a different Open an archive string was changed",
    );

    writeEvidence(EVIDENCE_DIR, "stable-copy-a11y-basic", {
      scenario: "basic-copy",
      ...copy,
    });
  });

  it("spells out Windows 11 in the modern menu setting title", async () => {
    const title = await browser.execute(() => {
      const el = document.querySelector("#os-win11-menu-row .setting-title");
      return el ? (el.textContent ?? "").replace(/\s+/g, " ").trim() : null;
    });

    assert.equal(title, "Windows 11 modern menu");

    writeEvidence(EVIDENCE_DIR, "stable-copy-a11y-win11", {
      scenario: "windows-11-menu-copy",
      title,
    });
  });

  it("adds Choose archive to both archive cards without an aria-label", async () => {
    const cards = await browser.execute(() => {
      const read = (id) => {
        const el = document.getElementById(id);
        if (!el) return null;
        const text = (node) =>
          node ? (node.textContent ?? "").replace(/\s+/g, " ").trim() : "";
        const name = el.querySelector(".basic-archive-info__name");
        return {
          id,
          accessibleText: text(el),
          visibleName: text(name),
          srOnly: text(el.querySelector(".sr-only")),
          ariaLabel: el.getAttribute("aria-label"),
          role: el.getAttribute("role"),
          tabindex: el.getAttribute("tabindex"),
        };
      };
      return [
        read("basic-extract-archive-info"),
        read("basic-browse-archive-info"),
      ];
    });

    for (const card of cards) {
      assert.ok(card, "an archive card is missing");
      assert.equal(
        card.srOnly,
        "Choose archive",
        `${card.id} has no sr-only Choose archive span`,
      );
      assert.equal(
        card.ariaLabel,
        null,
        `${card.id} gained an aria-label instead of content text`,
      );
      assert.equal(card.role, "button", `${card.id} lost role=button`);
      assert.equal(card.tabindex, "0", `${card.id} left the tab order`);
      assert.ok(
        card.visibleName.length > 0,
        `${card.id} lost its visible name`,
      );
      assert.ok(
        card.accessibleText.startsWith(card.visibleName),
        `${card.id} visible name moved out of the content text`,
      );
    }

    writeEvidence(EVIDENCE_DIR, "stable-copy-a11y-chips", {
      scenario: "archive-chip-names",
      cards,
    });
  });

  it("uses plain copy for update channel, keep-ready, auto close, About, the settings note and shortcut tooltips", async () => {
    await openSettingsModal();
    const copy = await browser.execute(() => {
      const text = (el) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();
      const descOf = (titleId) =>
        text(
          document
            .getElementById(titleId)
            ?.closest(".setting-item")
            ?.querySelector(".setting-desc"),
        );
      return {
        updateChannelDesc: descOf("title-update-channel"),
        keepReadyDesc: descOf("title-quick-extract-keep-warm"),
        autoCloseImmediately: text(
          document.querySelector('#s-extract-auto-close option[value="0"]'),
        ),
        settingsNote: text(
          document.querySelector("#os-archive-default-list + .settings-note"),
        ),
        aboutTagline: text(document.querySelector(".about-tagline")),
        logoLabel:
          document
            .getElementById("about-debug-toggle")
            ?.getAttribute("aria-label") ?? null,
        runTitle:
          document.getElementById("run-action")?.getAttribute("title") ?? null,
        extractTitle:
          document.getElementById("extract-run")?.getAttribute("title") ?? null,
        isMac: document.body.classList.contains("platform-macos"),
      };
    });
    await closeSettingsModalViaUi();

    const modifier = copy.isMac ? "⌘" : "Ctrl";
    assert.equal(
      copy.updateChannelDesc,
      "Auto uses the channel this version came from.",
    );
    assert.equal(
      copy.keepReadyDesc,
      "Stay in the background after opening an archive so the next one opens faster. Shows a tray icon, then quits when idle.",
    );
    assert.equal(copy.autoCloseImmediately, "Immediately");
    assert.equal(
      copy.settingsNote,
      "Zinnia only changes default archive apps when you choose it here. Supported formats: ZIP, 7z, TAR, GZIP/TGZ, BZIP2/TBZ2, XZ/TXZ, ZST/TZST, and RAR.",
    );
    assert.equal(copy.aboutTagline, "A fast, focused archive app");
    assert.equal(copy.logoLabel, "Zinnia logo");
    assert.equal(copy.runTitle, `Run operation (${modifier}+Enter)`);
    assert.equal(copy.extractTitle, `Extract archives (${modifier}+Enter)`);

    writeEvidence(EVIDENCE_DIR, "stable-copy-a11y-plain-copy", {
      scenario: "plain-copy",
      ...copy,
    });
  });

  it("shows Skip setup on steps 1 to 3 only, first in each actions row, and plain wizard copy", async () => {
    await openSettingsModal();
    await clickById("rerun-setup-wizard");
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () =>
            document.getElementById("setup-wizard-overlay")?.hidden === false,
        )) === true,
      { timeout: 15_000, timeoutMsg: "the re-run wizard did not open" },
    );

    const wizard = await browser.execute(() => {
      const text = (el) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();
      const steps = [0, 1, 2, 3, 4].map((step) => {
        const row = document.querySelector(
          `.setup-wizard-step[data-step="${step}"] .setup-wizard-step__actions`,
        );
        const children = row ? [...row.children] : [];
        return {
          step,
          first: children[0]?.id ?? null,
          last: children.at(-1)?.id ?? null,
          skipPresent:
            document.getElementById(`setup-skip-step-${step}`) !== null,
        };
      });
      return {
        steps,
        updatesDesc: text(
          document.querySelector(
            '.setup-wizard-step[data-step="3"] .setup-wizard-step__desc',
          ),
        ),
        osTitle: text(document.getElementById("setup-wizard-title-4")),
        osDesc: text(
          document.querySelector(
            '.setup-wizard-step[data-step="4"] .setup-wizard-step__desc',
          ),
        ),
      };
    });

    await dispatchDocumentKey("Escape");
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () =>
            document.getElementById("setup-wizard-overlay")?.hidden === true,
        )) === true,
      { timeout: 15_000, timeoutMsg: "Escape did not close the re-run wizard" },
    );

    const byStep = Object.fromEntries(
      wizard.steps.map((entry) => [entry.step, entry]),
    );
    for (const step of [1, 2, 3]) {
      assert.equal(
        byStep[step].first,
        `setup-skip-step-${step}`,
        `step ${step} does not start with Skip setup`,
      );
      assert.equal(
        byStep[step].skipPresent,
        true,
        `step ${step} has no Skip setup`,
      );
    }
    assert.equal(
      byStep[4].skipPresent,
      false,
      "the last step offers Skip setup",
    );
    assert.equal(byStep[4].last, "setup-os-next", "Finish setup is not last");
    assert.equal(
      wizard.updatesDesc,
      "Choose whether Zinnia checks for updates, and which channel it uses. Auto uses the channel this version came from.",
    );
    assert.equal(wizard.osTitle, "Make Zinnia your archive app");
    assert.equal(
      wizard.osDesc,
      "Open archives with a double-click and use Extract and Compress from the right-click menu.",
    );

    writeEvidence(EVIDENCE_DIR, "stable-copy-a11y-wizard-skip", {
      scenario: "wizard-skip-order",
      steps: wizard.steps,
      osTitle: wizard.osTitle,
    });
  });

  it("gives both archive listings a named region with a tab stop", async () => {
    const wrappers = await browser.execute(() =>
      [".basic-browse-table-wrap", ".browse-table-wrap"].map((selector) => {
        const el = document.querySelector(selector);
        return {
          selector,
          found: el !== null,
          tabindex: el?.getAttribute("tabindex") ?? null,
          role: el?.getAttribute("role") ?? null,
          label: el?.getAttribute("aria-label") ?? null,
        };
      }),
    );

    for (const wrap of wrappers) {
      assert.equal(wrap.found, true, `${wrap.selector} is missing`);
      assert.equal(wrap.tabindex, "0", `${wrap.selector} has no tab stop`);
      assert.equal(wrap.role, "region", `${wrap.selector} has no region role`);
      assert.equal(
        wrap.label,
        "Archive contents",
        `${wrap.selector} has no name`,
      );
    }

    writeEvidence(EVIDENCE_DIR, "stable-copy-a11y-listing-region", {
      scenario: "listing-wrapper-region",
      wrappers,
    });
  });

  it("ships a forced-colors focus ring for text inputs and selects", async () => {
    const matches = await browser.execute(() => {
      const found = [];
      const collect = (rules, media) => {
        for (const rule of rules) {
          if (rule.media) {
            collect(rule.cssRules, rule.media.mediaText);
            continue;
          }
          if (!rule.selectorText) continue;
          const selector = rule.selectorText.replace(/\s+/g, " ").trim();
          if (
            !selector.includes("input:focus-visible") ||
            !selector.includes("select:focus-visible")
          ) {
            continue;
          }
          found.push({
            selector,
            media: media ?? null,
            outlineWidth: rule.style.outlineWidth,
            outlineStyle: rule.style.outlineStyle,
            outlineColor: rule.style.outlineColor,
            cssText: rule.style.cssText,
          });
        }
      };
      for (const sheet of document.styleSheets) {
        try {
          collect(sheet.cssRules, null);
        } catch {}
      }
      return found;
    });

    const forced = matches.filter((rule) =>
      (rule.media ?? "").includes("forced-colors"),
    );
    assert.ok(
      forced.length > 0,
      "no forced-colors input and select focus rule was found",
    );
    for (const rule of forced) {
      assert.equal(
        rule.selector,
        "input:focus-visible, select:focus-visible",
        "the forced-colors focus rule is scoped",
      );
      assert.equal(rule.outlineWidth, "2px", "the forced-colors outline width");
      assert.equal(
        rule.outlineStyle,
        "solid",
        "the forced-colors outline style",
      );
      assert.match(
        rule.outlineColor || rule.cssText,
        /highlight/i,
        "the forced-colors outline does not use the Highlight system color",
      );
    }

    writeEvidence(EVIDENCE_DIR, "stable-copy-a11y-forced-colors", {
      scenario: "forced-colors-focus",
      matches: forced,
    });
  });
});
