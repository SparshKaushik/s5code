import * as NodeAssert from "node:assert/strict";
import * as NodeChildProcess from "node:child_process";
import * as NodeFSP from "node:fs/promises";
import * as NodeModule from "node:module";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import { build } from "vite-plus/pack";
import { isExternalCliDependency, shouldBundleCliDependency } from "./lib/cli-external-packages.ts";

const require = NodeModule.createRequire(new URL("../apps/server/package.json", import.meta.url));
const packageDirectory = NodePath.dirname(require.resolve("playwright-core/package.json"));
const browsers = JSON.parse(
  await NodeFSP.readFile(NodePath.join(packageDirectory, "browsers.json"), "utf8"),
).browsers;
const chromeVersion = browsers.find(
  ({ name }) => name === "chromium-headless-shell",
)?.browserVersion;
NodeAssert.ok(chromeVersion, "Missing Chromium Headless Shell version");
const executable = require("playwright-core/lib/coreBundle")
  .registry.registry.findExecutable("chromium-headless-shell")
  .executablePath();
const directory = await NodeFSP.mkdtemp(NodePath.join(NodeOS.tmpdir(), "s5-standalone-browser-"));
try {
  const archive = NodePath.join(directory, "playwright-core-runtime.tgz");
  NodeChildProcess.execFileSync("tar", [
    "-czf",
    archive,
    "--exclude=node_modules",
    "-C",
    packageDirectory,
    ".",
  ]);
  const entry = NodePath.join(directory, "browser.mjs");
  const contextsModule = NodeURL.fileURLToPath(
    new URL("../apps/server/src/preview/ServerBrowserContexts.ts", import.meta.url),
  );
  const streamFixture = NodeURL.fileURLToPath(
    new URL("../apps/server/src/preview/testing/ServerBrowserStream.fixture.ts", import.meta.url),
  );
  await NodeFSP.writeFile(
    entry,
    `
      import * as NodeAssert from "node:assert/strict";
      import ${JSON.stringify(streamFixture)};
      import { ServerBrowserContexts } from ${JSON.stringify(contextsModule)};
      const pool = new ServerBrowserContexts({
        profilesDir: process.env.SMOKE_PROFILES_DIR,
        chrome: { version: ${JSON.stringify(chromeVersion)}, platform: process.platform },
        executable: async () => process.env.SMOKE_CHROMIUM_EXECUTABLE,
        env: { ...process.env, T3CODE_SERVER_BROWSER_SANDBOX: "0" },
      });
      try {
        for (const isolationKey of ["agent", undefined]) {
          const context = await pool.contextFor("smoke", isolationKey);
          const page = await context.newPage();
          await page.setContent(${JSON.stringify("<button onclick=\"this.textContent='Clicked'\">Click me</button>")});
          await page.getByRole("button", { name: "Click me" }).click();
          NodeAssert.equal(await page.getByRole("button").textContent(), "Clicked");
        }
      } finally {
        await pool.close();
      }
      // The stream fixture owns ephemeral HTTP servers in this child process.
      process.exit(0);
    `,
  );
  const binary = NodePath.join(directory, "browser");
  // Match the server bundle's native-package boundary and SQLite shim.
  const sqliteShim = NodeURL.fileURLToPath(
    new URL("../apps/server/src/provider/sqliteCompat.ts", import.meta.url),
  );
  const bundleDirectory = NodePath.join(directory, "bundle");
  // Browser and auth services are mocked in the stream fixture, so it must
  // never start a provider SDK. Fail explicitly if one is reached accidentally.
  const cursorFixture = NodePath.join(directory, "unused-cursor-sdk.mjs");
  const isCursorSdk = (id) => id === "@cursor/sdk" || id === "@cursor/sdk/sqlite";
  await NodeFSP.writeFile(
    cursorFixture,
    `
      const unavailable = () => { throw new Error("The stream fixture must not call Cursor"); };
      export const Agent = new Proxy(unavailable, { get: unavailable });
      export const Cursor = Agent;
      export const InMemoryCredentialStore = Agent;
      export const createAgentPlatform = unavailable;
      export class AuthenticationError extends Error {}
      export class CursorSdkError extends Error {}
      export const SqliteLocalAgentStore = Agent;
    `,
  );
  const fixtureExternals = new Set();
  // Match apps/server/vite.config.ts: a compiled binary has no source tree for rawAsset() to read.
  const serverSourceDirectory = NodeURL.fileURLToPath(
    new URL("../apps/server/src/", import.meta.url),
  );
  const serverAssets = Object.fromEntries(
    await Promise.all(
      (
        await Array.fromAsync(
          NodeFSP.glob("**/*.raw.{html,js,mjs,cjs}", { cwd: serverSourceDirectory }),
        )
      )
        .sort()
        .map(async (file) => [
          file.replaceAll("\\", "/"),
          await NodeFSP.readFile(NodePath.join(serverSourceDirectory, file), "utf8"),
        ]),
    ),
  );
  await build({
    config: false,
    entry: [entry],
    outDir: bundleDirectory,
    platform: "node",
    format: "esm",
    shims: true,
    dts: false,
    logLevel: "error",
    define: { __T3CODE_SERVER_ASSETS__: JSON.stringify(serverAssets) },
    alias: {
      "node:sqlite": sqliteShim,
      "@cursor/sdk/sqlite": cursorFixture,
      "@cursor/sdk": cursorFixture,
    },
    deps: {
      alwaysBundle: (id) => isCursorSdk(id) || shouldBundleCliDependency(id),
      neverBundle: (id) => !isCursorSdk(id) && isExternalCliDependency(id),
      onlyBundle: false,
    },
    outputOptions: {
      // The stream fixture's unrelated provider imports stay disk-backed.
      // Playwright still loads from the embedded runtime archive.
      paths(id) {
        if (!isExternalCliDependency(id)) return id;
        let resolved = id;
        try {
          resolved = require.resolve(id);
        } catch {}
        fixtureExternals.add(resolved);
        return resolved;
      },
    },
  });
  const compileScript = `
    const result = await Bun.build({
      entrypoints: ${JSON.stringify([NodePath.join(bundleDirectory, "browser.mjs"), archive])},
      compile: { outfile: ${JSON.stringify(binary)} },
      splitting: true,
      external: ${JSON.stringify([...fixtureExternals])},
    });
    if (!result.success) throw new AggregateError(result.logs, "Browser smoke compilation failed");
  `;
  NodeChildProcess.execFileSync("bun", ["--eval", compileScript], {
    cwd: directory,
    stdio: "inherit",
  });
  NodeChildProcess.execFileSync(binary, [], {
    cwd: directory,
    env: {
      ...process.env,
      XDG_CACHE_HOME: NodePath.join(directory, "cache"),
      SMOKE_PROFILES_DIR: NodePath.join(directory, "profiles"),
      SMOKE_CHROMIUM_EXECUTABLE: executable,
    },
    stdio: "inherit",
    timeout: 60_000,
  });
  NodeAssert.ok(
    (await NodeFSP.readdir(NodePath.join(directory, "cache", "s5code", "browser"))).some((name) =>
      name.startsWith("playwright-core-runtime-"),
    ),
    "Compiled browser did not extract its embedded Playwright runtime",
  );
  console.log(
    "Standalone browser opened isolated and persistent previews and clicked page controls.",
  );
} finally {
  await NodeFSP.rm(directory, { recursive: true, force: true });
}
