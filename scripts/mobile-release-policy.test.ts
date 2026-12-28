// oxlint-disable effecttsgo/node-builtin-import -- This static policy test reads repository source files as fixtures.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { describe, expect, it } from "@effect/vitest";

const repoRoot = NodePath.resolve(import.meta.dirname, "..");
const readRepoFile = (relativePath: string) =>
  NodeFS.readFileSync(NodePath.join(repoRoot, relativePath), "utf8");

describe("mobile release policy", () => {
  it("releases the Nitro Android app and never builds the Expo app", () => {
    const releaseWorkflow = readRepoFile(".github/workflows/s5-release.yml");

    expect(releaseWorkflow).toContain("uses: ./.github/workflows/s5-mobile-nitro-android.yml");
    expect(releaseWorkflow).toContain("needs.mobile_nitro.result == 'success'");
    expect(releaseWorkflow).toContain("release-assets/mobile-nitro/s5code-nitro-*.apk");
    expect(releaseWorkflow).toContain("release_version: ${{ needs.preflight.outputs.version }}");
    expect(releaseWorkflow).not.toMatch(/\beas\b|EXPO_TOKEN|fingerprint\.txt/);
  });
});
