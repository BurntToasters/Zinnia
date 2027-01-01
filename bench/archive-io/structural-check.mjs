import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT_DIR = dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = resolve(SCRIPT_DIR, "../..");

// Each assertion below reads the split module that owns the production
// behavior. Keep this list in sync with the guards rather than flattening the
// modules into one scratch source.
export const STRUCTURAL_SOURCE_PATHS = [
  "src-tauri/src/process/staging.rs",
  "src-tauri/src/process/staging/plan.rs",
  "src-tauri/src/process/staging/slt.rs",
  "src-tauri/src/process/commit/mod.rs",
  "src-tauri/src/process/commit/publish.rs",
  "src-tauri/src/process/commit/extract_merge.rs",
  "src-tauri/src/process/commit/extract_merge/publish_records.rs",
  "src-tauri/src/process/commit/extract_merge/move_plan.rs",
  "src-tauri/src/process/commit/staged_tree.rs",
  "src-tauri/src/process/quota.rs",
  "src-tauri/src/process/commands/run.rs",
  "src-tauri/src/process/compress_preflight.rs",
];

function source(root, relativePath) {
  return readFileSync(join(root, relativePath), "utf8");
}

// Remove comments without touching string literals so a passing guard cannot be
// satisfied by a comment describing behavior the code no longer has.
function stripRustComments(sourceText) {
  let output = "";
  let index = 0;
  while (index < sourceText.length) {
    const char = sourceText[index];
    const next = sourceText[index + 1];
    if (char === "/" && next === "/") {
      index += 2;
      while (index < sourceText.length && sourceText[index] !== "\n") {
        index += 1;
      }
      output += "\n";
      continue;
    }
    if (char === "/" && next === "*") {
      index += 2;
      let depth = 1;
      while (index < sourceText.length && depth > 0) {
        if (sourceText[index] === "/" && sourceText[index + 1] === "*") {
          depth += 1;
          index += 2;
        } else if (sourceText[index] === "*" && sourceText[index + 1] === "/") {
          depth -= 1;
          index += 2;
        } else {
          if (sourceText[index] === "\n") output += "\n";
          index += 1;
        }
      }
      continue;
    }
    if (char === '"') {
      output += char;
      index += 1;
      while (index < sourceText.length) {
        const current = sourceText[index];
        output += current;
        index += 1;
        if (current === "\\") {
          if (index < sourceText.length) {
            output += sourceText[index];
            index += 1;
          }
          continue;
        }
        if (current === '"') break;
      }
      continue;
    }
    output += char;
    index += 1;
  }
  return output;
}

// Drop `#[cfg(test)]` items. Checks must bind to production code, so a test
// helper with the same name or pattern cannot satisfy them.
function stripTestOnlyItems(sourceText) {
  let output = "";
  let cursor = 0;
  const marker = "#[cfg(test)]";
  while (cursor < sourceText.length) {
    const start = sourceText.indexOf(marker, cursor);
    if (start < 0) {
      output += sourceText.slice(cursor);
      break;
    }
    output += sourceText.slice(cursor, start);
    let index = start + marker.length;
    let brace = -1;
    let semicolon = -1;
    for (; index < sourceText.length; index += 1) {
      if (sourceText[index] === "{") {
        brace = index;
        break;
      }
      if (sourceText[index] === ";") {
        semicolon = index;
        break;
      }
    }
    if (semicolon >= 0 && (brace < 0 || semicolon < brace)) {
      cursor = semicolon + 1;
      continue;
    }
    if (brace < 0) break;
    let depth = 0;
    let end = brace;
    for (; end < sourceText.length; end += 1) {
      if (sourceText[end] === "{") depth += 1;
      else if (sourceText[end] === "}") {
        depth -= 1;
        if (depth === 0) break;
      }
    }
    cursor = end + 1;
    while (cursor < sourceText.length && /\s/.test(sourceText[cursor])) {
      cursor += 1;
    }
    if (sourceText[cursor] === ";") cursor += 1;
  }
  return output;
}

function productionSource(root, relativePath) {
  return stripTestOnlyItems(stripRustComments(source(root, relativePath)));
}

function sectionAfter(sourceText, start) {
  const startIndex = sourceText.search(start);
  if (startIndex < 0) return null;
  const bodyStart = sourceText.indexOf("{", startIndex);
  if (bodyStart < 0) return null;
  let depth = 0;
  for (let index = bodyStart; index < sourceText.length; index += 1) {
    if (sourceText[index] === "{") depth += 1;
    else if (sourceText[index] === "}") {
      depth -= 1;
      if (depth === 0) return sourceText.slice(startIndex, index + 1);
    }
  }
  return null;
}

function check(name, ok, detail) {
  return { name, ok, detail: ok ? "ok" : detail };
}

export function checkArchiveIoStructure(root = REPO_ROOT) {
  const staging = productionSource(root, "src-tauri/src/process/staging.rs");
  const stagingPlan = productionSource(
    root,
    "src-tauri/src/process/staging/plan.rs",
  );
  const slt = productionSource(root, "src-tauri/src/process/staging/slt.rs");
  const commit = productionSource(root, "src-tauri/src/process/commit/mod.rs");
  const publish = productionSource(
    root,
    "src-tauri/src/process/commit/publish.rs",
  );
  const extractMerge = productionSource(
    root,
    "src-tauri/src/process/commit/extract_merge.rs",
  );
  const publishRecords = productionSource(
    root,
    "src-tauri/src/process/commit/extract_merge/publish_records.rs",
  );
  const movePlan = productionSource(
    root,
    "src-tauri/src/process/commit/extract_merge/move_plan.rs",
  );
  const stagedTree = productionSource(
    root,
    "src-tauri/src/process/commit/staged_tree.rs",
  );
  const quota = productionSource(root, "src-tauri/src/process/quota.rs");
  const commands = productionSource(
    root,
    "src-tauri/src/process/commands/run.rs",
  );
  const compressionPreflight = productionSource(
    root,
    "src-tauri/src/process/compress_preflight.rs",
  );
  const checks = [];

  const updateBranch = sectionAfter(stagingPlan, /Some\("u"\)\s*=>/);
  const updateRewrite = sectionAfter(
    staging,
    /fn\s+rewrite_archive_update_output\s*[<(]/,
  );
  const updateDispatch = sectionAfter(
    commands,
    /else if let Some\(\(staged, _\)\) = &cleanup_plan\.staged_archive/,
  );
  checks.push(
    check(
      "update uses separate-output mode",
      updateBranch != null &&
        !/std::fs::copy\s*\(/.test(updateBranch) &&
        /path_entry_exists\(&target\)\?/.test(updateBranch) &&
        /archive_destination_family_snapshot\(&target\)\?/.test(updateBranch) &&
        /archive_family_content_matches\(/.test(updateBranch) &&
        /expected_archive_family\.len\(\)\s*!=\s*1/.test(updateBranch) &&
        updateRewrite != null &&
        /args\.splice\(1\.\.separator, retained\)/.test(updateRewrite) &&
        /-u-/.test(updateRewrite) &&
        /-up1q1r2x1y2z1w2!/.test(updateRewrite) &&
        updateDispatch != null &&
        /rewrite_archive_update_output\(&mut execution_args, staged\)/.test(
          updateDispatch,
        ),
      "update branch no longer snapshots the destination family and rewrites the staged output with the separate-output 7-Zip switches",
    ),
  );

  const publishFunction = sectionAfter(
    extractMerge,
    /fn\s+merge_staged_extract_steps\s*[<(]/,
  );
  const missingDestinationPublish = publishFunction
    ? sectionAfter(publishFunction, /if\s*!path_entry_exists\(destination\)/)
    : null;
  const fingerprintCount = missingDestinationPublish
    ? (
        missingDestinationPublish.match(
          /path_identity_with_fingerprint\s*\(/g,
        ) ?? []
      ).length
    : -1;
  checks.push(
    check(
      "publish phase has no duplicate whole-tree fingerprint",
      publishFunction != null &&
        /fingerprint_staged_tree\(staged, max_bytes, is_kept\)/.test(
          publishFunction,
        ) &&
        /sync_staged_tree_without_fingerprint\(staged, max_bytes\)\?/.test(
          publishFunction,
        ) &&
        missingDestinationPublish != null &&
        /rename_file_no_replace\(staged, destination\)/.test(
          missingDestinationPublish,
        ) &&
        /file_identities_match\(&publish_identity, expected_stage_identity\)/.test(
          missingDestinationPublish,
        ) &&
        fingerprintCount >= 1 &&
        fingerprintCount <= 2,
      `missing-destination publish has ${fingerprintCount} whole-tree fingerprint calls; expected one or two bound to the final rename`,
    ),
  );

  const strategyEnum = sectionAfter(commit, /enum\s+PublishStrategy\s*\{/);
  const publishFile = sectionAfter(
    publish,
    /fn\s+publish_file_no_replace_with_created\s*[<(]/,
  );
  const targetLocalPublish = sectionAfter(
    publishRecords,
    /fn\s+publish_target_local_copy\s*[<(]/,
  );
  const mergeBranch = sectionAfter(
    extractMerge,
    /if\s*!path_entry_exists\(destination\)\?*\s*\{/,
  );
  checks.push(
    check(
      "publish strategy classifies fast and fallback paths",
      strategyEnum != null &&
        /WholeStageRename/.test(strategyEnum) &&
        /DirectRename/.test(strategyEnum) &&
        /TargetLocalCopy/.test(strategyEnum) &&
        /HardLinkFallback/.test(strategyEnum) &&
        /CopyFallback/.test(strategyEnum) &&
        publishFile != null &&
        /rename_file_no_replace\(source, target\)/.test(publishFile) &&
        /std::fs::hard_link\(source, target\)/.test(publishFile) &&
        /publish_copy_fallback_with_created\(/.test(publishFile) &&
        /PublishStrategy::DirectRename/.test(publishFile) &&
        /PublishStrategy::HardLinkFallback/.test(publishFile) &&
        /PublishStrategy::CopyFallback/.test(publishFile) &&
        mergeBranch != null &&
        /rename_file_no_replace\(staged, destination\)/.test(mergeBranch) &&
        /PublishStrategy::WholeStageRename/.test(mergeBranch) &&
        extractMerge.includes("publish_target_local_copy(") &&
        targetLocalPublish != null &&
        /copy_file_no_replace_with_created\(/.test(targetLocalPublish) &&
        /rename_file_no_replace\(&publish_temp, &target\)/.test(
          targetLocalPublish,
        ),
      "publish strategy does not bind explicit fast/fallback variants to real rename/copy calls",
    ),
  );

  const applyManifestLine = sectionAfter(
    slt,
    /fn\s+apply_manifest_line\s*[<(]/,
  );
  const finishPathless = sectionAfter(slt, /fn\s+finish_pathless\s*[<(]/);
  const pushChunk = sectionAfter(slt, /pub\(crate\)\s+fn\s+push\s*[<(]/);
  const checkTotalBytes = sectionAfter(slt, /fn\s+check_total_bytes\s*[<(]/);
  const listingLimits = sectionAfter(
    slt,
    /impl Default for ListingLimits\s*\{/,
  );
  checks.push(
    check(
      "manifest preflight returns bounded bytes/count/path/link summary",
      pushChunk != null &&
        /position\(\|&byte\|/.test(pushChunk) &&
        /append_line_part/.test(pushChunk) &&
        /end_line\(true\)/.test(pushChunk) &&
        checkTotalBytes != null &&
        /self\.total_bytes\s*>\s*self\.limits\.max_total_bytes/.test(
          checkTotalBytes,
        ) &&
        /MEMBER_LIST_LIMIT_MESSAGE/.test(checkTotalBytes) &&
        applyManifestLine != null &&
        /self\.summary\.entry_count\s*=\s*self\.summary\.entry_count\.saturating_add\(1\)/.test(
          applyManifestLine,
        ) &&
        /self\.summary\.entry_count\s*>\s*self\.limits\.max_entries/.test(
          applyManifestLine,
        ) &&
        /self\.summary\.path_bytes[\s\S]{0,200}\.checked_add\(path\.len\(\) as u64\)/.test(
          applyManifestLine,
        ) &&
        /self\.summary\.path_bytes\s*>\s*self\.limits\.max_path_bytes/.test(
          applyManifestLine,
        ) &&
        /self\.summary\.declared_bytes[\s\S]{0,200}\.checked_add\(size\)/.test(
          applyManifestLine,
        ) &&
        /self\.summary\.declared_bytes\s*>\s*limit\.max_bytes/.test(
          applyManifestLine,
        ) &&
        /self\.summary\.has_symbolic_links\s*=\s*true/.test(
          applyManifestLine,
        ) &&
        /self\.summary\.has_hard_links\s*=\s*true/.test(applyManifestLine) &&
        finishPathless != null &&
        /entry_count:\s*1/.test(finishPathless) &&
        /declared_size_untrusted:\s*true/.test(finishPathless) &&
        /\.file_name\(\)/.test(finishPathless) &&
        /\.parse::<u64>\(\)\.map_err/.test(finishPathless) &&
        listingLimits != null &&
        /max_entries:\s*crate::process::quota::MAX_EXTRACT_ENTRIES/.test(
          listingLimits,
        ) &&
        /max_path_bytes:\s*crate::process::quota::MAX_EXTRACT_PATH_BYTES/.test(
          listingLimits,
        ) &&
        /max_total_bytes:[\s\S]{0,220}MAX_EXTRACT_ENTRIES[\s\S]{0,160}MAX_EXTRACT_PATH_BYTES/.test(
          listingLimits,
        ),
      "streaming manifest parser lacks one or more checked aggregate counters, listing limits, or link classifications",
    ),
  );

  const quotaCalls = [
    ...commands.matchAll(/monitor_extract_quota_with_manifest\s*\(/g),
  ].map((match) => {
    return commands.slice(match.index, match.index + 900);
  });
  checks.push(
    check(
      "quota monitor receives manifest headroom",
      quotaCalls.length >= 2 &&
        quotaCalls.some((call) => /extract_manifest\.clone\(\)/.test(call)) &&
        quotaCalls.some((call) =>
          /Some\(\s*outer_manifest\.clone\(\)\s*\)/.test(call),
        ) &&
        /manifest:\s*Option<ArchiveManifestSummary>/.test(quota) &&
        /skip_recursive_scans\s*=\s*manifest\.as_ref\(\)\.is_some_and/.test(
          quota,
        ),
      "quota monitor invocation has no production manifest/headroom input",
    ),
  );

  const skipBlock = sectionAfter(quota, /let\s+skip_recursive_scans\s*=/);
  const monitorFunction = sectionAfter(
    quota,
    /pub\(crate\)\s+async\s+fn\s+monitor_extract_quota_with_manifest\s*\(/,
  );
  const stagedTreeUsage = sectionAfter(
    quota,
    /pub\(crate\)\s+fn\s+staged_tree_usage\s*\(/,
  );
  const validateStagedTree = sectionAfter(
    stagedTree,
    /fn\s+validate_staged_tree_impl\s*\(/,
  );
  checks.push(
    check(
      "quota headroom bypass retains final authoritative validation",
      skipBlock != null &&
        /!summary\.has_links\(\)/.test(skipBlock) &&
        /!summary\.declared_size_untrusted/.test(skipBlock) &&
        /summary\.declared_bytes\s*<=\s*max_bytes\s*\/\s*2/.test(skipBlock) &&
        /summary\.entry_count\s*<=\s*MAX_EXTRACT_ENTRIES\s*\/\s*2/.test(
          skipBlock,
        ) &&
        /summary\.path_bytes\s*<=\s*MAX_EXTRACT_PATH_BYTES\s*\/\s*2/.test(
          skipBlock,
        ) &&
        monitorFunction != null &&
        /staged_tree_usage\(&scan_path, MAX_EXTRACT_ENTRIES, max_bytes\)/.test(
          monitorFunction,
        ) &&
        /if skip_recursive_scans \|\| std::time::Instant::now\(\) < next_tree_scan\s*\{/.test(
          monitorFunction,
        ) &&
        stagedTreeUsage != null &&
        /files\s*>\s*max_files/.test(stagedTreeUsage) &&
        /bytes\s*>\s*max_bytes/.test(stagedTreeUsage) &&
        /fingerprint_staged_tree\(staged, max_bytes, is_kept\)/.test(extractMerge),
      "manifest headroom bypass, recursive quota scan, or final pre-publish validation is missing",
    ),
  );

  checks.push(
    check(
      "staged-tree validation enforces entry, path, and byte limits",
      validateStagedTree != null &&
        /entries\s*>\s*MAX_EXTRACT_ENTRIES/.test(validateStagedTree) &&
        /path_bytes\s*>\s*MAX_EXTRACT_PATH_BYTES/.test(validateStagedTree) &&
        /bytes\s*>\s*max_bytes/.test(validateStagedTree) &&
        /symlink_metadata\(&path\)/.test(validateStagedTree) &&
        /is_link_or_reparse\(&meta\)/.test(validateStagedTree) &&
        /fn\s+fingerprint_staged_tree\s*[<(]/.test(stagedTree) &&
        /path_entry_identity\(root\)\?/.test(stagedTree) &&
        /identity_with_object_fingerprint\(identity, fingerprint\)/.test(
          stagedTree,
        ),
      "staged-tree validation lost an entry, path, byte, or link bound before publication",
    ),
  );

  const insideRefusal = sectionAfter(
    commands,
    /if\s+let\s+Some\(destination\)\s*=\s*inside_destination\.as_ref\(\)\s*\{/,
  );
  const missingManifestRefusal =
    insideRefusal &&
    sectionAfter(
      insideRefusal,
      /let\s+Some\(manifest\)\s*=\s*extract_manifest\.as_ref\(\)\s*else\s*\{/,
    );
  const linkRefusal =
    insideRefusal &&
    sectionAfter(insideRefusal, /if\s+manifest\.has_links\(\)\s*\{/);
  const insideRelocation = sectionAfter(
    commands,
    /if\s+!extract_stage_inside_destination\s*&&\s*cleanup_plan\.extract_destination_preexisting\s*&&\s*extract_manifest\s*\.as_ref\(\)\s*\.is_some_and\(\|manifest\| !manifest\.has_links\(\)\)/,
  );
  const createInsideStage = sectionAfter(
    staging,
    /fn\s+create_publish_stage_dir_inside\s*\(/,
  );
  checks.push(
    check(
      "link-free existing destinations can use inside staging safely",
      createInsideStage != null &&
        /relocate_extract_stage_inside_destination/.test(commands) &&
        /let\s+inside_destination\s*=\s*cleanup_plan\s*\.staged_extract\s*\.as_ref\(\)\s*\.filter\(\|\(stage, destination\)\|\s*stage\.parent\(\)\s*==\s*Some\(destination\.as_path\(\)\)\)/.test(
          commands,
        ) &&
        /let\s+extract_stage_inside_destination\s*=\s*inside_destination\.is_some\(\)/.test(
          commands,
        ) &&
        missingManifestRefusal != null &&
        /return\s+Err\([\s\S]*link_proof_message\(destination\)/.test(
          missingManifestRefusal,
        ) &&
        linkRefusal != null &&
        /return\s+Err\([\s\S]*links_refusal_message\(destination\)/.test(
          linkRefusal,
        ) &&
        insideRelocation != null &&
        commands.indexOf(insideRefusal) < commands.indexOf(insideRelocation) &&
        /relocate_extract_stage_inside_destination\(/.test(insideRelocation) &&
        /link-bearing-sibling-safety/.test(commands) &&
        /inside-destination-no-links/.test(commands),
      "inside-destination staging is not gated by the production link manifest before relocation",
    ),
  );

  const targetLocalPlanning = sectionAfter(
    movePlan,
    /fn\s+prepare_target_local_publish_paths\s*\(/,
  );
  checks.push(
    check(
      "common inside-stage roots avoid target-local copies",
      targetLocalPlanning != null &&
        /allow_direct_root_rename\s*&&/.test(targetLocalPlanning) &&
        /record\.target\.parent\(\)\s*==\s*Some\(destination\)/.test(
          targetLocalPlanning,
        ) &&
        /continue;/.test(targetLocalPlanning) &&
        /record\.publish_temp\s*=\s*Some/.test(targetLocalPlanning) &&
        /staged\.parent\(\)\s*==\s*Some\(destination\)/.test(extractMerge),
      "target-local planning does not distinguish direct roots from nested/custom-policy fallbacks",
    ),
  );

  checks.push(
    check(
      "inside-stage diagnostics distinguish policy fallback",
      /let\s+inside_destination\s*=\s*cleanup_plan[\s\S]{0,300}stage\.parent\(\)\s*==\s*Some\(destination\.as_path\(\)\)[\s\S]{0,500}"inside-destination-no-links"[\s\S]{0,220}"sibling-stage-existing-destination-fallback"/.test(
        commands,
      ),
      "inside-stage selection reports the attempted optimization even when stage creation falls back",
    ),
  );

  const compressionFunction = sectionAfter(
    commands,
    /fn\s+assert_compress_inputs_are_real_paths\s*[<(]/,
  );
  const compressionScanStrategy = sectionAfter(
    commands,
    /fn\s+compress_input_scan_strategy\s*\(/,
  );
  const linkedStart = compressionFunction
    ? compressionFunction.indexOf("let linked = if needs_recursive_probe")
    : -1;
  const linkedEnd = compressionFunction
    ? compressionFunction.indexOf(
        "linked_folder_plan(&inputs, &linked)",
        linkedStart,
      )
    : -1;
  const linkedSection =
    linkedStart >= 0 && linkedEnd > linkedStart
      ? compressionFunction.slice(linkedStart, linkedEnd)
      : null;
  checks.push(
    check(
      "compression preflight can classify regular-file inputs",
      compressionFunction != null &&
        /let mut needs_recursive_probe = false;/.test(compressionFunction) &&
        /if meta\.is_dir\(\)\s*\{\s*needs_recursive_probe = true;\s*\}/.test(
          compressionFunction,
        ) &&
        /single_stream && !meta\.is_file\(\)/.test(compressionFunction) &&
        linkedSection != null &&
        /assert_compress_inputs_safe_with_cancel\(/.test(linkedSection) &&
        /\}\s*else\s*\{\s*Vec::new\(\)\s*\}/.test(linkedSection) &&
        compressionScanStrategy != null &&
        /Some\("regular-files-bypass"\.to_string\(\)\)/.test(
          compressionScanStrategy,
        ) &&
        /Some\("bounded-directory-probe"\.to_string\(\)\)/.test(
          compressionScanStrategy,
        ) &&
        /\.all\(\|path\|[\s\S]{0,260}symlink_metadata\(path\)[\s\S]{0,120}\.is_file\(\)/.test(
          compressionScanStrategy,
        ),
      "compression preflight has no production regular-file bypass: directories or an unconditional flag force recursion",
    ),
  );

  // `walk_path` is the real Windows production probe. Its `cfg(any(windows,
  // test))` gate keeps it compilable for cross-platform checks; it is not a
  // `cfg(test)`-only helper.
  const scanInputs = sectionAfter(
    compressionPreflight,
    /fn\s+scan_compress_inputs_with_cancel\s*[<(]/,
  );
  const walkPath = sectionAfter(compressionPreflight, /fn\s+walk_path\s*[<(]/);
  const accountEntry = sectionAfter(
    compressionPreflight,
    /fn\s+account_probe_entry\s*[<(]/,
  );
  const compressionSafety = sectionAfter(
    compressionPreflight,
    /pub fn assert_compress_inputs_safe_with_cancel\s*[<(]/,
  );
  checks.push(
    check(
      "compression preflight rechecks queued directories before traversal",
      scanInputs != null &&
        /walk_path\(&path, &mut probe, &mut budget, &should_cancel, &pool\)\?/.test(
          scanInputs,
        ) &&
        walkPath != null &&
        /accounted:\s*false/.test(walkPath) &&
        /if\s+!accounted\s*\{\s*account_probe_entry\(/s.test(walkPath) &&
        /let meta = match std::fs::symlink_metadata\(&path\)/.test(walkPath) &&
        /classify_link\(&path, is_root, &meta, probe\)\?/.test(walkPath) &&
        /accounted:\s*true/.test(walkPath) &&
        accountEntry != null &&
        /MAX_PROBE_ENTRIES/.test(accountEntry) &&
        /MAX_PROBE_PATH_BYTES/.test(accountEntry) &&
        /MAX_PROBE_DEPTH/.test(accountEntry) &&
        compressionSafety != null &&
        /scan_compress_inputs_with_cancel\(paths, should_cancel\)\?/.test(
          compressionSafety,
        ),
      "parallel compression probing can authorize recursion from stale child metadata or lose its probe bounds",
    ),
  );

  return checks;
}

export function formatChecks(checks) {
  return checks
    .map(
      (item) =>
        `${item.ok ? "PASS" : "FAIL"} ${item.name}${item.ok ? "" : `: ${item.detail}`}`,
    )
    .join("\n");
}

if (
  process.argv[1] &&
  resolve(process.argv[1]) === fileURLToPath(import.meta.url)
) {
  const checks = checkArchiveIoStructure();
  console.log(formatChecks(checks));
  if (checks.some((item) => !item.ok)) process.exit(1);
}
