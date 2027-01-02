---
name: s5-sync
description: Sync the S5 Code fork (`SparshKaushik/s5code`) with `upstream/main` (`pingdotgg/t3code`), verify S5 CI, fast-forward `main`, and optionally cut a patch release.
---

# S5 Code Upstream Sync

Use this skill when syncing `SparshKaushik/s5code` with `pingdotgg/t3code` (manual or scheduled).

## Prerequisites & Guardrails

- Always pass `-R SparshKaushik/s5code` to every `gh` command (the repo has both `origin` and `upstream` remotes).
- Never run repo-wide `vp check`, `vp run -r typecheck`, or `vp run -r test` on small local hosts; run targeted single-package typechecks/tests locally and rely on **S5 CI** (`s5-ci.yml`) for the full matrix.
- Never poll CI in a loop or run `sleep`; use the `schedule` tool to wait for GitHub Actions runs.
- Preserve zero telemetry: never re-introduce outbound PostHog, Axiom, Sentry, crash reporting, or OTLP export. Telemetry leaf stubs must stay pure no-ops.

## Step 1: Run the sync helper

```bash
node scripts/s5-sync-upstream.ts
```

- If output starts with `UP_TO_DATE:` (exit code `0` with no merge started), report that `origin/main` already includes `upstream/main` and stop (do not cut a release).
- Otherwise the script creates `upstream-sync/YYYY-MM-DD`, merges `upstream/main` with `--no-commit --no-ff`, and auto-resolves upstream workflows, intentional S5 deletions, files S5 deleted that upstream edited (`DU`, listed as `kept deleted`), no-op telemetry leaf stubs, brand assets, and i18n catalogs.

## Step 2: Resolve remaining manual conflicts (if exit code `2`)

Follow [docs/operations/upstream-sync.md](../../../docs/operations/upstream-sync.md) and preserve:

- **Identity & storage**: package/app IDs (`club.touchtech.s5code*`), `~/.s5code` home dir (`packages/shared/src/serverHome.ts`), `s5code://` Clerk redirect scheme, visible logos/wordmarks, and self-hosted endpoints (`relay.s5code.dpdns.org`, `app.s5code.touchtech.club`, `SparshKaushik/s5code`).
- **S5 features**: usage model tagging (`packages/shared/src/usageTags.ts`, `UsageModelTagDialog.tsx`, Pi/OpenCode usage), Bun standalone server binary (`sqliteCompat`, `BunPtyAdapter`, `binaryUpdate`, `bunRuntime.d.ts` — keep `@types/bun` removed from `apps/server` and `packages/provider-cursor`), unsigned macOS update support (`MacUnsignedUpdateInstall.ts`), self-hosted relay (`infra/relay/src/db.ts`, `observability.ts`, no unused `pg` dep and no `@alchemy.run/axiom`/`planetscale`/`aws` deps in `infra/relay/package.json`; the relay `worker.ts` cron list must not regain PlanetScale/Hyperdrive `DatabaseHealth` sampling), and Nitro Android release config (`apps/mobile-nitro/android/app/build.gradle.kts`, `s5-mobile-nitro-android.yml`).
- **node:sqlite**: if the helper prints `node:sqlite in server code`, switch those files to `provider/sqliteCompat.ts` (the Bun binary has no `node:sqlite`). Raw worker assets (`*.raw.cjs`/`*.raw.mjs`, e.g. `persistence/snapshot.raw.cjs`) can't import it; give them a `bun:sqlite` fallback via `process.getBuiltinModule("node:sqlite")`.
- **Bun launcher & test config**: keep `apps/server/src/bin.ts` loading `node:sea` through `process.getBuiltinModule` (a static import kills the Bun binary). S5's vitest `server.deps.inline: [/@opencode-ai\//]` lives in `vite.package.config.ts`, the shared test base that the root `vite.config.ts` spreads.
- **Lazy Playwright**: S5 loads Playwright lazily (`loadPlaywright()`, so the Bun binary starts without it), which makes `ServerBrowserContexts.chromium()` async. New upstream callers in `apps/server/src/preview/` must `await this.chromium()`.
- **Barrel imports**: `@t3tools/contracts` has no root export and Effect barrels (`effect`, `effect/http`, …) are banned. If the helper prints `Barrel imports`, rewrite them to `@t3tools/contracts/<module>` and `import * as X from "effect/<dir>/X"`. When an import-only conflict mixes S5 names with upstream's new paths, keep the union and drop names nothing uses (lint-staged fails on unused imports).
- **Home paths**: if the helper prints `New upstream ~/.t3 path literals`, switch those to `~/.s5code` (new upstream tests such as `packages/ssh/src/tunnel.test.ts` otherwise fail in S5 CI). The helper sees new `~/.t3/...` and bare `".t3"` literals, but not ones that only change in a conflict or sit in older code: if a server test that overrides `HomeDirectory` fails in CI with the wrong error (e.g. `UserError` instead of `DesktopAppUnreachableError` in `cli/app.test.ts`), its `join(root, ".t3")` fixture needs `.s5code`. Desktop userData fixtures (`/tmp/app-data/t3code-v2`) become `s5code`.
- **Hosted thread links**: if the helper prints `New upstream app.t3.codes thread links in tests`, switch those fixtures to `https://app.s5code.touchtech.club/threads/` (S5's `DEFAULT_HOSTED_APP_URL`).
- **Deep links**: if the helper prints `New upstream t3code:// / t3nitro:// links`, switch them to `s5code://` / `s5nitro://` (widgets and notifications must open the S5 app).
- **Wrapped**: `apps/server/src/wrapped/` imports `listsVendorModels`/`modelIdCandidates` from S5's `wrapped/modelCatalog.ts`, not the deleted `telemetry/ProviderDimensions.ts`; port upstream changes to those two helpers there.
- **Update confirm**: S5 confirms desktop update installs with the native `bridge.confirm` (`confirmDesktopUpdateInstall`). Upstream tests that expect the in-app `ConfirmDialogHost` for install (e.g. `SidebarUpdatePill.browser.test.tsx`) should stub `desktopBridge.confirm` and assert it was called.
- **Usage fixtures**: new upstream usage tests/stories need S5's usage fields (`modelAliases: []` on inputs; Pi scan state needs `kiroContextTokensByModel: {}` and Pi's faux provider goes in `apiProvider`, not a `faux/` model prefix; `apiProvider: ""`, `inputTokensEstimated: false`, `pricedAs: null` on buckets), e.g. in `packages/client-runtime/testkit/story/Server.ts`.
- **Usage service**: S5 buckets key on `apiProvider` and price via `UsagePricer` (`options.pricer`, not `rates`); when upstream changes `usageAggregation.ts`/`UsageService.ts`, keep both and port new upstream tests to `pricer`.
- **Agent context budget**: the helper resets `apps/server/src/provider/agentContextBudget.json` to upstream; after `vp i`, run `vp test run src/provider/AgentContextBudget.test.ts` in `apps/server` and copy the received values in.
- **Agent feedback**: S5 deletes the feedback service, toolkit, and `t3 feedback` CLI. Drop upstream feedback hunks (e.g. in `binCli.ts`, `McpHttpServer.test.ts`, `evals/mcp-tool-use/run.ts`) and keep the `agentFeedback.mode` default `"off"` in `packages/contracts/src/settings.ts`. `ProviderSessionManager` always sends `"off"`, so upstream tests expecting another feedback mode on turns must expect `"off"`.
- **Telemetry tiers**: keep `apps/server/src/telemetry/AnalyticsService.ts` a no-op that matches upstream's service interface (status always `off`, `setTier` fails with `TelemetryLockedError`), and keep the report types in the `ProviderUsageAnalytics.ts` stub in step with upstream, so upstream callers like `HealthTelemetry` and `ws.ts` compile unchanged. Don't advertise `telemetryTiers` or `agentFeedback` in `ServerEnvironment.ts` capabilities. Keep S5's `client-runtime` `authorization/remote.ts` and `connection/resolver.ts`: clients send no analytics or owner params (S5's `appendClientConnectionParams` stays, without analytics IDs). If the helper prints `Upstream analytics IDs/params/tests`, remove them even in files that merged cleanly (e.g. the mobile analytics device ID in `mobile-storage.ts` and `connection/platform.ts`), and delete new upstream tests that await analytics events or provide `ClientCapabilities.AnalyticsDevice` (e.g. in `mcp/toolkits/core.test.ts`, `ConnectionLifecycle.story.ts`). The helper deletes upstream's new web telemetry files (`TelemetrySettings`, `clientErrorReporting`, `telemetryFleet`) and lists the files that still import them. Remove those imports by hand. S5 also deletes `@t3tools/shared/telemetryScrub` and keeps `DefectReporter.ts` log-only. S5 mobile has no `expo-observe`: drop upstream's `import "expo-observe"` in `apps/mobile/index.ts` and `Observe.reportError` calls (the helper flags them). Mark upstream's telemetry-only exports that S5 leaves unused (tier helpers in `contracts/settings.ts`, `projectEvent`) `@public` so knip passes.
- **Migrations**: never renumber or insert fork SQLite migrations in `apps/server/src/persistence/Migrations/`.

## Step 3: Lockfile, i18n, and local sanity checks

1. If `package.json` or `pnpm-lock.yaml` changed during the merge, run `vp i` (only when `.t3/setup-running` is absent) and confirm `@types/bun` was not re-added to `apps/server/package.json` or `packages/provider-cursor/package.json`.
2. If any `apps/web` or `apps/mobile` files changed, regenerate and check i18n catalogs:
   ```bash
   vp run --filter @t3tools/web i18n:generate
   vp run --filter @t3tools/mobile i18n:generate
   vp fmt apps/web/src/i18n/translations/ apps/mobile/src/i18n/translations/
   vp run i18n:check
   ```
3. Run targeted typechecks for packages where you manually resolved conflicts (e.g., `vp run --filter t3 typecheck`).
4. Commit the merge:
   ```bash
   git add -A
   git commit -m "merge: sync with upstream pingdotgg/t3code ($(date -u +%Y-%m-%d))"
   ```

## Step 4: Verify S5 CI on `upstream-sync/**`

1. Push the sync branch:
   ```bash
   git push -u origin HEAD
   ```
   Pushing to `upstream-sync/**` automatically triggers `.github/workflows/s5-ci.yml`.
2. Check for any newly added upstream workflows under `.github/workflows/` that trigger on `push`/`pull_request` and disable them on the fork:
   ```bash
   gh workflow list -R SparshKaushik/s5code
   ```
3. Wait for the **S5 CI** run to finish using `schedule` timers (check with `gh run list -R SparshKaushik/s5code --workflow s5-ci.yml --branch "$(git branch --show-current)" --limit 3`).
4. If any CI job fails, inspect with `gh run view <run-id> -R SparshKaushik/s5code --log-failed`, fix on the sync branch, push, and wait until **all S5 CI jobs are green**.

## Step 5: Fast-forward `main` and clean up

Once **S5 CI** is 100% green:

```bash
BRANCH="$(git branch --show-current)"
git push origin HEAD:main
git checkout --detach origin/main
git branch -D "$BRANCH"
git push origin --delete "$BRANCH"
```

## Step 6: Cut a release (only when requested)

When a release is requested and new upstream commits were landed on `main`:

1. Determine the next patch version from the latest `v0.2.*` tag on `origin`:
   ```bash
   git fetch origin --tags
   git tag -l 'v0.2.*' --sort=-v:refname | head -n 5
   ```
2. Tag `origin/main` with the next patch version (`v0.2.(N+1)`) and push it:
   ```bash
   git tag "v0.2.<next>" origin/main
   git push origin "v0.2.<next>"
   ```
3. Confirm the **S5 Release** workflow (`s5-release.yml`) starts for that tag (`gh run list -R SparshKaushik/s5code --workflow s5-release.yml --limit 3`) and monitor to completion if requested.
