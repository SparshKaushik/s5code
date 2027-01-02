// oxlint-disable effecttsgo/node-builtin-import, effecttsgo/global-console, effecttsgo/global-date -- One-shot git sync helper; synchronous Node APIs keep it self-contained.
/**
 * Merges `upstream/main` into a fresh `upstream-sync/YYYY-MM-DD` branch and auto-resolves
 * known mechanical fork conflicts. Exits 0 if up to date or clean, 2 if manual conflicts remain.
 */

import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";

const INTENTIONAL_DELETIONS: ReadonlyArray<RegExp> = [
  /^apps\/mobile\/plugins\/withAndroidTabletOrientation\./,
  /^apps\/mobile\/src\/components\/T3Wordmark\.tsx$/,
  /^apps\/mobile\/src\/features\/observability\/(ConnectionTracesSwitch\.tsx|diagnosticsSetting\.ts|tracing\.test\.ts)$/,
  /^apps\/server\/src\/cli\/feedback\.ts$/,
  /^apps\/server\/src\/cloud\/relayTracing\.test\.ts$/,
  /^apps\/server\/src\/feedback\//,
  /^apps\/server\/src\/mcp\/toolkits\/feedback\//,
  /^apps\/server\/src\/observability\/(BrowserTraceCollector(\.test)?\.ts|OtlpEndpointCheck(\.test)?\.ts|OtlpExportFailures\.ts)$/,
  /^apps\/server\/src\/telemetry\/(FeatureUsage\.ts|ProviderDimensions(\.test)?\.ts|.*\.test\.ts)$/,
  /^apps\/web\/src\/components\/settings\/(TelemetryExportSettings|TelemetrySettings)\./,
  /^apps\/web\/src\/lib\/(clientErrorReporting|telemetryFleet(\.logic)?)(\.test)?\.ts$/,
  /^apps\/web\/src\/lib\/runtime\.test\.ts$/,
  /^apps\/web\/src\/observability\/browserTraceExporter(\.test)?\.ts$/,
  /^infra\/relay\/src\/dbConfig(\.test)?\.ts$/,
  /^infra\/relay\/src\/mobileTelemetry\//,
  /^infra\/relay\/src\/monitoring\.ts$/,
  /^packages\/shared\/src\/relayTracing\.test\.ts$/,
  /^packages\/shared\/src\/(telemetryId|telemetryScrub)(\.test)?\.ts$/,
  /^scripts\/scenarios\/corrected-telemetry-url-can-be-tested\.e2e\.ts$/,
];

const KEEP_OURS_FILES: ReadonlySet<string> = new Set([
  "apps/server/src/telemetry/AnalyticsService.ts",
  "apps/server/src/telemetry/Identify.ts",
  "apps/server/src/telemetry/ProviderUsageAnalytics.ts",
  "apps/server/src/telemetry/DelegatedTaskAnalytics.ts",
  "apps/server/src/cloud/relayTracing.ts",
  "apps/server/src/resourceTelemetry/ProcessGroupMetrics.ts",
  "apps/web/src/observability/clientTracing.ts",
  "apps/web/src/observability/clientTracer.ts",
  "apps/web/src/state/browserTraceUpload.ts",
  "apps/mobile/src/features/observability/observe.ts",
  "apps/mobile/src/features/observability/tracing.ts",
  "packages/shared/src/relayTracing.ts",
  "infra/relay/src/db.ts",
  "infra/relay/src/observability.ts",
  // S5's self-hosted relay has no Axiom tracing, PlanetScale, or KMS-sealed Alchemy state.
  "infra/relay/alchemy.run.ts",
  "infra/relay/src/clientConfig.ts",
  "infra/relay/src/clientConfig.test.ts",
  "infra/relay/README.md",
]);

const KEEP_OURS_PATTERNS: ReadonlyArray<RegExp> = [
  /^assets\/(dev|nightly|prod)\//,
  /^apps\/web\/public\/.*\.(png|ico)$/,
  /^apps\/mobile\/assets\/android-.*\.png$/,
  /^apps\/desktop\/resources\/icon\.(icns|ico|png)$/,
];

// Upstream rewrites tests wholesale; S5 fixture tweaks to a deleted test are not worth keeping.
// Generated from the merged code; neither side's numbers are right, so start from upstream and re-measure.
const MEASURED_BUDGET_FILES: ReadonlySet<string> = new Set([
  "apps/server/src/provider/agentContextBudget.json",
]);

function isUpstreamDeletedTest(code: string, filePath: string): boolean {
  return code === "UD" && /\.test\.tsx?$/.test(filePath);
}

function git(args: ReadonlyArray<string>): string {
  return NodeChildProcess.execFileSync("git", args, {
    encoding: "utf8",
    maxBuffer: 1024 * 1024 * 1024,
  }).trim();
}

function gitRun(args: ReadonlyArray<string>): { status: number; stdout: string; stderr: string } {
  const result = NodeChildProcess.spawnSync("git", args, {
    encoding: "utf8",
    maxBuffer: 1024 * 1024 * 1024,
  });
  return {
    status: result.status ?? 1,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
  };
}

function isUpstreamWorkflow(filePath: string): boolean {
  if (!filePath.startsWith(".github/workflows/")) return false;
  const base = filePath.slice(".github/workflows/".length);
  if (base.startsWith("s5-")) return false;
  if (base === "release-desktop.yml" || base === "rune-alpha.yml") return false;
  return true;
}

function isI18nCatalog(filePath: string): boolean {
  return /^apps\/(web|mobile|desktop)\/src\/i18n\/translations\/[^/]+\.json$/.test(filePath);
}

function isKeepOurs(filePath: string): boolean {
  return KEEP_OURS_FILES.has(filePath) || KEEP_OURS_PATTERNS.some((re) => re.test(filePath));
}

function isIntentionalDeletion(filePath: string): boolean {
  return INTENTIONAL_DELETIONS.some((re) => re.test(filePath));
}

function mergeI18nCatalog(filePath: string): boolean {
  const oursRaw = gitRun(["show", `:2:${filePath}`]);
  const theirsRaw = gitRun(["show", `:3:${filePath}`]);
  if (oursRaw.status !== 0 || theirsRaw.status !== 0) return false;
  try {
    const ours = JSON.parse(oursRaw.stdout) as Record<string, unknown>;
    const theirs = JSON.parse(theirsRaw.stdout) as Record<string, unknown>;
    const merged: Record<string, unknown> = { ...theirs };
    for (const [key, value] of Object.entries(ours)) {
      if (!(key in merged)) {
        merged[key] = value;
      }
    }
    NodeFS.writeFileSync(filePath, `${JSON.stringify(merged, null, 2)}\n`, "utf8");
    git(["add", filePath]);
    return true;
  } catch {
    return false;
  }
}

function parseArgs(argv: ReadonlyArray<string>): {
  branch: string | null;
  dryRun: boolean;
  fromHead: boolean;
} {
  let branch: string | null = null;
  let dryRun = false;
  let fromHead = false;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--dry-run") {
      dryRun = true;
    } else if (arg === "--from-head") {
      fromHead = true;
    } else if (arg === "--branch" && i + 1 < argv.length) {
      branch = argv[i + 1] ?? null;
      i += 1;
    }
  }
  return { branch, dryRun, fromHead };
}

function pickSyncBranchName(preferred: string | null): string {
  if (preferred) return preferred;
  const today = new Date().toISOString().slice(0, 10);
  const base = `upstream-sync/${today}`;
  const existing = new Set(
    git(["for-each-ref", "--format=%(refname:short)", "refs/heads", "refs/remotes/origin"])
      .split("\n")
      .map((name) => name.replace(/^origin\//, ""))
      .filter(Boolean),
  );
  if (!existing.has(base)) return base;
  for (let n = 2; n < 50; n += 1) {
    const candidate = `${base}-${n}`;
    if (!existing.has(candidate)) return candidate;
  }
  return `${base}-${Date.now()}`;
}

// S5 keeps its state in ~/.s5code and opens s5code:// links; upstream literals for either break the fork.
function warnUpstreamT3HomePaths(baseRef: string): void {
  const added = gitRun([
    "diff",
    "-U0",
    "--no-color",
    `${baseRef}...upstream/main`,
    "--",
    "apps",
    "packages",
    "infra",
    ":!*.md",
    ":!**/i18n/**",
  ]).stdout;
  let file = "";
  const hits: Array<string> = [];
  const schemes: Array<string> = [];
  const appIds: Array<string> = [];
  const hostedLinks: Array<string> = [];
  for (const line of added.split("\n")) {
    if (line.startsWith("+++ b/")) file = line.slice(6);
    else if (!line.startsWith("+")) continue;
    else if (
      /\.t3\/(ssh-launch|userdata|worktrees|runtime)\b/.test(line) ||
      // Bare home folder names, e.g. `join(homeDirectory, ".t3")` in code or test fixtures.
      /["'`]\.t3["'`]/.test(line) ||
      // Upstream's desktop userData folder; S5's is `s5code` (DesktopUserData.ts).
      /\bt3code-v2\b/.test(line)
    ) {
      hits.push(`  ${file}: ${line.slice(1).trim()}`);
    } else if (
      /\bt3(code|nitro)(-dev)?:\/\//.test(line) &&
      // Renderer origins (`t3code://app`) stay allowed in httpCors.ts; only deep links matter.
      !/\bt3code(-dev)?:\/\/app\b/.test(line)
    ) {
      schemes.push(`  ${file}: ${line.slice(1).trim()}`);
    } else if (/\bcom\.t3tools\.t3code\b/.test(line)) {
      appIds.push(`  ${file}: ${line.slice(1).trim()}`);
    } else if (/\.test\.tsx?$/.test(file) && /app\.t3\.codes\/threads\//.test(line)) {
      hostedLinks.push(`  ${file}: ${line.slice(1).trim()}`);
    }
  }
  if (hits.length > 0) {
    console.log("\n=== New upstream ~/.t3 path literals (check S5 ~/.s5code home) ===");
    console.log(hits.join("\n"));
  }
  // Widgets and deep links must open the S5 app, not an installed T3 Code.
  if (schemes.length > 0) {
    console.log("\n=== New upstream t3code:// / t3nitro:// links (use s5code:// / s5nitro://) ===");
    console.log(schemes.join("\n"));
  }
  // e.g. ShipIt cache paths derive from appUserModelId, which is club.touchtech.s5code in S5.
  if (appIds.length > 0) {
    console.log("\n=== New upstream com.t3tools.t3code IDs (S5 uses club.touchtech.s5code*) ===");
    console.log(appIds.join("\n"));
  }
  // DEFAULT_HOSTED_APP_URL is app.s5code.touchtech.club, so upstream thread-link fixtures never match.
  if (hostedLinks.length > 0) {
    console.log(
      "\n=== New upstream app.t3.codes thread links in tests (use app.s5code.touchtech.club) ===",
    );
    console.log(hostedLinks.join("\n"));
  }
}

// The Bun server binary has no node:sqlite; server code must go through provider/sqliteCompat.ts.
function warnNodeSqliteUsage(): void {
  const hits = gitRun([
    "grep",
    "-nE",
    String.raw`NodeSqlite\.|from ["']node:sqlite["']|require\(["']node:sqlite["']\)`,
    "--",
    ":(glob)apps/server/src/**/*.ts",
    // Raw worker assets run inside the Bun binary too, where `require("node:sqlite")` throws.
    ":(glob)apps/server/src/**/*.raw.cjs",
    ":(glob)apps/server/src/**/*.raw.mjs",
    ":!*.test.ts",
    ":!apps/server/src/provider/sqliteCompat.ts",
    // Its node:sqlite imports are dynamic and fall back when the module is missing.
    ":!apps/server/src/serviceLauncher.ts",
  ]).stdout.trim();
  if (hits.length === 0) return;
  console.log(
    "\n=== node:sqlite in server code (switch to provider/sqliteCompat.ts; raw workers need a bun:sqlite fallback) ===",
  );
  console.log(hits);
}

// Upstream removed the contracts barrel and bans Effect barrel imports; S5-only files miss that codemod.
// Client analytics IDs and socket params can arrive in clean auto-merges (e.g. the mobile
// analytics device ID and `appendClientAnalyticsParams` in client-runtime), so S5's
// zero-telemetry stance needs a look even where nothing conflicted.
function warnClientAnalytics(): void {
  const added = gitRun([
    "diff",
    "--cached",
    "-U0",
    "--no-color",
    "HEAD",
    "--",
    "apps",
    "packages",
    ":!*.md",
  ]).stdout;
  let file = "";
  const hits: Array<string> = [];
  for (const line of added.split("\n")) {
    if (line.startsWith("+++ b/")) file = line.slice(6);
    else if (
      line.startsWith("+") &&
      // makeTestAnalytics marks upstream tests that await analytics events S5 never sends.
      // S5 mobile has no expo-observe (crash reporting); upstream imports of it fail typecheck.
      /\b(\w*AnalyticsDevice(Id)?|ANALYTICS_DEVICE_ID_KEY|\w*ClientAnalyticsParams|hashTelemetryId|makeTestAnalytics)\b|["']expo-observe["']/.test(
        line,
      )
    ) {
      hits.push(`  ${file}: ${line.slice(1).trim()}`);
    }
  }
  if (hits.length === 0) return;
  console.log("\n=== Upstream analytics IDs/params/tests (remove; S5 sends no telemetry) ===");
  console.log(hits.join("\n"));
}

function warnBarrelImports(): void {
  const hits = gitRun([
    "grep",
    "-nE",
    String.raw`from ["'](@t3tools/(contracts|client-runtime)|effect(/[a-z-]+)?)["']`,
    "--",
    "*.ts",
    "*.tsx",
    ":!.repos",
    ":!oxlint-plugin-t3code",
    // Generated GraphQL clients keep their generator's import style.
    ":!*.graphql.ts",
  ]).stdout.trim();
  if (hits.length === 0) return;
  console.log(
    '\n=== Barrel imports (use @t3tools/contracts/<module> and `import * as X from "effect/X"`) ===',
  );
  console.log(hits);
}

// Clean auto-merges can repeat an import both sides added (e.g. `ChildProcess` in
// DesktopUpdates.ts), which fails to parse. Drop exact repeats of single-line imports
// in the header only: tests embed child scripts whose own imports live in template strings.
function dedupeMergedImports(): void {
  const merged = gitRun(["diff", "--cached", "--name-only", "--diff-filter=M", "HEAD"])
    .stdout.split("\n")
    .filter((filePath) => /\.(c|m)?tsx?$/.test(filePath) && NodeFS.existsSync(filePath));
  const deduped: Array<string> = [];
  for (const filePath of merged) {
    const lines = NodeFS.readFileSync(filePath, "utf8").split("\n");
    const firstTemplate = lines.findIndex((line) => line.includes("`"));
    const headerEnd = firstTemplate === -1 ? lines.length : firstTemplate;
    const seen = new Set<string>();
    const kept = lines.filter((line, index) => {
      if (index >= headerEnd || !/^import .* from ["'][^"']+["'];?$/.test(line)) return true;
      if (seen.has(line)) return false;
      seen.add(line);
      return true;
    });
    if (kept.length === lines.length) continue;
    NodeFS.writeFileSync(filePath, kept.join("\n"));
    git(["add", filePath]);
    deduped.push(filePath);
  }
  if (deduped.length === 0) return;
  console.log("\n=== Removed duplicate imports from auto-merged files ===");
  for (const filePath of deduped) console.log(`  ${filePath}`);
}

// Upstream can add new files under an intentionally deleted path (e.g. telemetry UI); drop them too
// and name what still imports them, since those importers need a manual edit.
function removeUpstreamAddedDeletions(baseRef: string): Array<string> {
  const added = gitRun(["diff", "--name-only", "--diff-filter=A", baseRef, "upstream/main"])
    .stdout.split("\n")
    .filter((filePath) => filePath.length > 0 && isIntentionalDeletion(filePath));
  const removed: Array<string> = [];
  for (const filePath of added) {
    // S5's existing deletions are absent from the merged index; only report what the merge brought in.
    if (gitRun(["ls-files", "--", filePath]).stdout.trim().length === 0) continue;
    if (gitRun(["rm", "-f", "--quiet", filePath]).status === 0) removed.push(filePath);
  }
  if (removed.length === 0) return removed;
  console.log("\n=== Removed upstream-added files under intentional deletions ===");
  for (const filePath of removed) {
    if (/\.test\.tsx?$/.test(filePath)) {
      console.log(`  ${filePath}`);
      continue;
    }
    const [parent = "", stem = ""] = filePath
      .replace(/\.tsx?$/, "")
      .split("/")
      .slice(-2);
    // Same stem elsewhere (e.g. web's T3Wordmark) is another module; only search the owning package
    // through the parent folder, and siblings through ./, so generic stems like tools don't match.
    const owner = filePath.split("/").slice(0, 2).join("/");
    const local = [
      gitRun(["grep", "-lE", `/${parent}/${stem}(\\.tsx?)?["']`, "--", owner]).stdout,
      gitRun(["grep", "-lE", `["']\\./${stem}(\\.tsx?)?["']`, "--", filePath.replace(/[^/]+$/, "")])
        .stdout,
    ].join("\n");
    const viaPackage = owner.startsWith("packages/")
      ? gitRun(["grep", "-lE", `@t3tools/${owner.slice(9)}/${stem}["']`, "--", "apps", "packages"])
          .stdout
      : "";
    const importers = [...new Set(`${local}\n${viaPackage}`.split("\n"))].filter(
      (importer) => importer.length > 0 && !removed.includes(importer),
    );
    console.log(
      `  ${filePath}${importers.length > 0 ? ` (imported by ${importers.join(", ")})` : ""}`,
    );
  }
  return removed;
}

function listConflicts(): Array<{ code: string; path: string }> {
  const status = git(["status", "--porcelain"]);
  if (!status) return [];
  const conflicts: Array<{ code: string; path: string }> = [];
  for (const line of status.split("\n")) {
    const code = line.slice(0, 2);
    if (
      code === "UU" ||
      code === "AA" ||
      code === "DD" ||
      code === "DU" ||
      code === "UD" ||
      code === "AU" ||
      code === "UA"
    ) {
      conflicts.push({ code, path: line.slice(3) });
    }
  }
  return conflicts;
}

function main(): void {
  const { branch, dryRun, fromHead } = parseArgs(process.argv.slice(2));

  const dirty = git(["status", "--porcelain"]);
  if (dirty.length > 0) {
    console.error("Working tree is not clean. Commit or stash changes before syncing.");
    process.exit(1);
  }

  console.log("Fetching origin and upstream...");
  git(["fetch", "origin", "--prune"]);
  git(["fetch", "upstream", "--prune"]);

  const baseRef = fromHead ? "HEAD" : "origin/main";
  const behindCount = Number.parseInt(
    git(["rev-list", "--count", `${baseRef}..upstream/main`]),
    10,
  );
  const upstreamSha = git(["rev-parse", "--short", "upstream/main"]);
  const baseSha = git(["rev-parse", "--short", baseRef]);

  if (behindCount === 0) {
    console.log(
      `UP_TO_DATE: ${baseRef} (${baseSha}) already includes upstream/main (${upstreamSha}).`,
    );
    process.exit(0);
  }

  console.log(`Found ${behindCount} new upstream commit(s): ${baseSha}..${upstreamSha}`);
  if (dryRun) {
    console.log(git(["log", "--oneline", "-n", "25", `${baseRef}..upstream/main`]));
    process.exit(0);
  }

  const syncBranch = pickSyncBranchName(branch);
  console.log(`Creating branch ${syncBranch} from ${baseRef}...`);
  git(["checkout", "-b", syncBranch, baseRef]);

  console.log("Running git merge --no-commit --no-ff upstream/main...");
  const merge = gitRun(["merge", "--no-commit", "--no-ff", "upstream/main"]);
  warnUpstreamT3HomePaths(baseRef);
  warnNodeSqliteUsage();
  warnBarrelImports();
  warnClientAnalytics();
  removeUpstreamAddedDeletions(baseRef);
  dedupeMergedImports();

  if (merge.status === 0) {
    console.log("Clean merge with 0 conflicts!");
    process.exit(0);
  }

  const conflicts = listConflicts();
  const resolved: Record<string, Array<string>> = {
    "upstream-workflows": [],
    "intentional-deletions": [],
    "kept-s5-deletions": [],
    "keep-ours-stubs-and-assets": [],
    "i18n-catalogs": [],
    "measured-budgets": [],
    lockfile: [],
  };
  const remaining: Array<{ code: string; path: string }> = [];

  for (const conflict of conflicts) {
    const { code, path: filePath } = conflict;
    if (isUpstreamWorkflow(filePath)) {
      if (code === "UD" || code === "DD") {
        git(["rm", "-f", filePath]);
      } else {
        git(["checkout", "--theirs", filePath]);
        git(["add", filePath]);
      }
      resolved["upstream-workflows"]!.push(filePath);
    } else if (isIntentionalDeletion(filePath) || isUpstreamDeletedTest(code, filePath)) {
      git(["rm", "-f", filePath]);
      resolved["intentional-deletions"]!.push(filePath);
    } else if (code === "DU") {
      // S5 deleted it (e.g. telemetry removal); upstream's edits to it don't bring it back.
      git(["rm", "-f", "--quiet", filePath]);
      resolved["kept-s5-deletions"]!.push(filePath);
    } else if (isKeepOurs(filePath)) {
      git(["checkout", "--ours", filePath]);
      git(["add", filePath]);
      resolved["keep-ours-stubs-and-assets"]!.push(filePath);
    } else if (isI18nCatalog(filePath) && mergeI18nCatalog(filePath)) {
      resolved["i18n-catalogs"]!.push(filePath);
    } else if (MEASURED_BUDGET_FILES.has(filePath)) {
      git(["checkout", "--theirs", filePath]);
      git(["add", filePath]);
      resolved["measured-budgets"]!.push(filePath);
    } else if (filePath === "pnpm-lock.yaml") {
      git(["checkout", "--theirs", filePath]);
      git(["add", filePath]);
      resolved.lockfile!.push(filePath);
    } else {
      remaining.push(conflict);
    }
  }

  console.log("\n=== Auto-resolved conflicts ===");
  for (const [bucket, files] of Object.entries(resolved)) {
    if (files.length > 0) {
      console.log(`  ${bucket}: ${files.length} file(s)`);
    }
  }
  for (const filePath of resolved["kept-s5-deletions"]!) {
    console.log(`  kept deleted: ${filePath}`);
  }

  if (resolved.lockfile!.length > 0) {
    console.log(
      "\nNote: pnpm-lock.yaml conflicted and was reset to upstream; run `vp i` after resolving package.json conflicts.",
    );
  }

  if (resolved["measured-budgets"]!.length > 0) {
    console.log(
      "\nNote: measured budgets were reset to upstream; after `vp i`, run `vp test run src/provider/AgentContextBudget.test.ts` in apps/server and copy the received values into agentContextBudget.json.",
    );
  }

  if (remaining.length === 0) {
    console.log("\nALL_CONFLICTS_RESOLVED: 0 remaining conflicts.");
    console.log(
      "Next: run `vp i` (if package.json changed), `vp run --filter @t3tools/web i18n:generate && vp run --filter @t3tools/mobile i18n:generate && vp fmt apps/web/src/i18n/translations/ apps/mobile/src/i18n/translations/ && vp run i18n:check`, commit, and push.",
    );
    process.exit(0);
  }

  console.log(`\n=== Remaining manual conflicts (${remaining.length}) ===`);
  for (const { code, path: filePath } of remaining) {
    console.log(`  ${code}  ${filePath}`);
  }
  process.exit(2);
}

main();
