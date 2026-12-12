// oxlint-disable effecttsgo/node-builtin-import -- test fixture uses Node built-ins directly
import * as NodeFSP from "node:fs/promises";
import * as NodeModule from "node:module";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeVM from "node:vm";
import { expect, it } from "@effect/vitest";

import { patchStandaloneCursorSdk } from "./standalone-cursor-sdk.ts";

it("resolves the pinned SDK's native helpers from the standalone cache", async () => {
  const directory = await NodeFSP.mkdtemp(
    NodePath.join(NodeOS.tmpdir(), "s5code-cursor-resolver-"),
  );
  try {
    const require = NodeModule.createRequire(
      new URL("../../apps/server/package.json", import.meta.url),
    );
    const source = patchStandaloneCursorSdk(
      await NodeFSP.readFile(require.resolve("@cursor/sdk/bundled"), "utf8"),
    );
    // Run the actual SDK resolver, matching its minified helper bindings by shape so patch bumps don't churn the test.
    const startMatch =
      /function (\w+)\(([\w$]+)\)\{const directory=process\.env\.T3CODE_CURSOR_SDK_PLATFORM_DIR;/.exec(
        source,
      );
    expect(startMatch).not.toBeNull();
    const fnName = startMatch![1]!;
    const endIdx = source.indexOf(`function `, startMatch!.index + startMatch![0].length);
    const resolverSource = source.slice(startMatch!.index, endIdx);
    const joinFn = /let \w+=(\w+)\(\w+,"node_modules",/.exec(resolverSource)?.[1];
    const resolveFn = /startDir:\w+\((\w+)\(process\.argv\[1\]\)\)/.exec(resolverSource)?.[1];
    const dirnameFn = /startDir:(\w+)\(\w+\(process\.argv\[1\]\)\)/.exec(resolverSource)?.[1];
    const parseFn = /=(\w+)\(\w+\)\.root/.exec(resolverSource)?.[1];
    const realpathFn = /;let \w+=(\w+)\(\w+\);if\(/.exec(resolverSource)?.[1];
    const insideFn = /\.some\(\(\w+\)=>(\w+)\(\{candidatePath:/.exec(resolverSource)?.[1];
    const sdkDirVar = /\.sdkModuleDir\?\?(\w+)/.exec(resolverSource)?.[1];
    expect([
      fnName,
      joinFn,
      resolveFn,
      dirnameFn,
      parseFn,
      realpathFn,
      insideFn,
      sdkDirVar,
    ]).not.toContain(undefined);
    const env: NodeJS.ProcessEnv = {
      T3CODE_CURSOR_SDK_PLATFORM_DIR: NodePath.join(directory, "cache"),
    };
    const resolve = NodeVM.runInNewContext(`(${resolverSource})`, {
      process: {
        platform: "linux",
        arch: "x64",
        argv: ["server", NodePath.join(directory, "bin/server")],
        execPath: NodePath.join(directory, "bin/server"),
        env,
      },
      [joinFn!]: NodePath.join,
      [resolveFn!]: NodePath.resolve,
      [dirnameFn!]: NodePath.dirname,
      [parseFn!]: NodePath.parse,
      [realpathFn!]: () => undefined,
      [insideFn!]: () => false,
      [sdkDirVar!]: undefined,
    }) as (input: {
      relativePath: string;
      excludedWorkspaceDirs: string[];
      accept: (path: string) => boolean;
    }) => string | undefined;
    const paths = new Set<string>();
    for (const name of ["bin/rg", "bin/cursorsandbox", "vendor"]) {
      const cached = NodePath.join(env.T3CODE_CURSOR_SDK_PLATFORM_DIR!, name);
      paths.add(cached);
      expect(
        resolve({
          relativePath: name,
          excludedWorkspaceDirs: [],
          accept: (path) => paths.has(path),
        }),
      ).toBe(cached);
    }

    const installed = NodePath.join(directory, "node_modules/@cursor/sdk-linux-x64/bin/rg");
    paths.add(installed);
    // An absent cached helper preserves the SDK's disk-backed lookup.
    env.T3CODE_CURSOR_SDK_PLATFORM_DIR = NodePath.join(directory, "missing");
    expect(
      resolve({
        relativePath: "bin/rg",
        excludedWorkspaceDirs: [],
        accept: (path) => paths.has(path),
      }),
    ).toBe(installed);
    delete env.T3CODE_CURSOR_SDK_PLATFORM_DIR;
    expect(
      resolve({
        relativePath: "bin/rg",
        excludedWorkspaceDirs: [],
        accept: (path) => paths.has(path),
      }),
    ).toBe(installed);
  } finally {
    await NodeFSP.rm(directory, { recursive: true, force: true });
  }
});

it("fails packaging when an SDK update changes native-helper discovery", () => {
  expect(() => patchStandaloneCursorSdk("export class Cursor {}")).toThrow(
    "native-helper resolver changed",
  );
});
