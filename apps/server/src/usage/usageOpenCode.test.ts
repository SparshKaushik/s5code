import * as Effect from "effect/Effect";
import * as NodeServices from "@effect/platform-node/NodeServices";
// Seeds real opencode-shaped databases on disk, mirroring what the reader
// does in production.
// oxlint-disable effecttsgo/node-builtin-import -- test fixture uses Node built-ins directly
import * as NodeFSP from "node:fs/promises";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "@effect/vitest";

import { DatabaseSync } from "../provider/sqliteCompat.ts";
import {
  readOpenCodeUsage,
  resolveOpenCodeDatabasePath,
} from "@t3tools/provider-opencode/server/usage";

let dir: string;

beforeEach(async () => {
  dir = await NodeFSP.mkdtemp(NodePath.join(NodeOS.tmpdir(), "usage-opencode-test-"));
});

afterEach(async () => {
  await NodeFSP.rm(dir, { recursive: true, force: true });
});

function assistantData(overrides: Record<string, unknown> = {}): string {
  return JSON.stringify({
    time: { created: 1_789_000_000_000, completed: 1_789_000_001_000 },
    agent: "build",
    model: { id: "claude-sonnet-5", providerID: "anthropic", variant: "default" },
    finish: "stop",
    cost: 0,
    tokens: { input: 100, output: 20, reasoning: 0, cache: { read: 0, write: 0 } },
    ...overrides,
  });
}

function seedDatabase(
  dbPath: string,
  rows: ReadonlyArray<{
    id: string;
    sessionId: string;
    type?: string;
    seq: number;
    timeUpdated?: number;
    data: string;
  }>,
): void {
  const db = new DatabaseSync(dbPath);
  try {
    db.exec(
      `CREATE TABLE session_message (
        id TEXT PRIMARY KEY,
        session_id TEXT NOT NULL,
        type TEXT NOT NULL,
        seq INTEGER NOT NULL,
        time_created INTEGER NOT NULL,
        time_updated INTEGER NOT NULL,
        data TEXT NOT NULL
      )`,
    );
    const insert = db.prepare(
      `INSERT INTO session_message (id, session_id, type, seq, time_created, time_updated, data)
       VALUES (?, ?, ?, ?, ?, ?, ?)`,
    );
    for (const row of rows) {
      insert.run(
        row.id,
        row.sessionId,
        row.type ?? "assistant",
        row.seq,
        row.timeUpdated ?? 1_789_000_000_000,
        row.timeUpdated ?? 1_789_000_001_000,
        row.data,
      );
    }
  } finally {
    db.close();
  }
}

const readAll = (root: string, sinceMs: number) =>
  readOpenCodeUsage(root, sinceMs).pipe(
    Effect.map((result) => result.files.flatMap((file) => file.records)),
  );

describe("resolveOpenCodeDatabasePath", () => {
  it("honours OPENCODE_DB, then XDG_DATA_HOME, then ~/.local/share", () => {
    expect(
      resolveOpenCodeDatabasePath("/home/u", { OPENCODE_DB: "/custom/opencode.db" }, NodePath),
    ).toBe("/custom/opencode.db");
    expect(resolveOpenCodeDatabasePath("/home/u", { XDG_DATA_HOME: "/data" }, NodePath)).toBe(
      NodePath.join("/data", "opencode", "opencode.db"),
    );
    expect(resolveOpenCodeDatabasePath("/home/u", {}, NodePath)).toBe(
      NodePath.join("/home/u", ".local", "share", "opencode", "opencode.db"),
    );
    // A relative XDG_DATA_HOME is ignored, matching the XDG spec.
    expect(resolveOpenCodeDatabasePath("/home/u", { XDG_DATA_HOME: "data" }, NodePath)).toBe(
      NodePath.join("/home/u", ".local", "share", "opencode", "opencode.db"),
    );
    expect(resolveOpenCodeDatabasePath("/home/u", { OPENCODE_DB: "~/history.db" }, NodePath)).toBe(
      NodePath.join("/home/u", "history.db"),
    );
  });
});

describe("readOpenCodeUsage", () => {
  const SINCE = 1_789_000_000_000 - 36 * 60 * 60 * 1000;

  it.live("parses assistant token payloads into usage records", () =>
    Effect.gen(function* () {
      seedDatabase(NodePath.join(dir, "opencode.db"), [
        {
          id: "msg_1",
          sessionId: "ses_a",
          seq: 1,
          data: assistantData({
            tokens: { input: 100, output: 20, reasoning: 5, cache: { read: 40, write: 10 } },
            cost: 0.0125,
          }),
        },
        {
          id: "msg_2",
          sessionId: "ses_a",
          seq: 2,
          // Older OpenCode messages keep the model and provider at the top level.
          data: assistantData({
            model: undefined,
            modelID: "gpt-5.5",
            providerID: "openai",
            tokens: { input: 50, output: 10, reasoning: 0, cache: { read: 0, write: 0 } },
          }),
        },
      ]);

      const records = yield* readAll(dir, SINCE);
      expect(records).toHaveLength(2);

      const first = records[0]!;
      expect(first.provider).toBe("opencode");
      expect(first.timestampMs).toBe(1_789_000_001_000);
      expect(first.model).toBe("claude-sonnet-5");
      expect(first.apiProvider).toBe("anthropic");
      expect(first.sessionId).toBe("ses_a");
      expect(first.dedupeKey).toBe("opencode:msg_1");
      expect(first.reportedCostUsd).toBe(0.0125);
      expect(first.totals).toEqual({
        uncachedInputTokens: 100,
        cachedInputTokens: 40,
        cacheCreationTokens: 10,
        outputTokens: 25,
        reasoningTokens: 5,
      });

      expect(records[1]!.model).toBe("gpt-5.5");
      expect(records[1]!.apiProvider).toBe("openai");
      // A zero cost is "OpenCode had no rate", not a real $0.
      expect(records[1]!.reportedCostUsd).toBeNull();
    }).pipe(Effect.provide(NodeServices.layer)),
  );

  it.live("skips non-assistant rows and assistant rows without tokens", () =>
    Effect.gen(function* () {
      seedDatabase(NodePath.join(dir, "opencode.db"), [
        { id: "msg_u", sessionId: "ses_a", type: "user", seq: 1, data: "{}" },
        {
          id: "msg_err",
          sessionId: "ses_a",
          seq: 2,
          data: assistantData({ tokens: undefined, finish: "error" }),
        },
        { id: "msg_3", sessionId: "ses_a", seq: 3, data: assistantData() },
      ]);

      const records = yield* readAll(dir, SINCE);
      expect(records).toHaveLength(1);
    }).pipe(Effect.provide(NodeServices.layer)),
  );

  it.live("skips unparseable payloads without failing the read", () =>
    Effect.gen(function* () {
      seedDatabase(NodePath.join(dir, "opencode.db"), [
        { id: "msg_bad", sessionId: "ses_a", seq: 1, data: "not json" },
        { id: "msg_4", sessionId: "ses_a", seq: 2, data: assistantData() },
      ]);

      const records = yield* readAll(dir, SINCE);
      expect(records).toHaveLength(1);
    }).pipe(Effect.provide(NodeServices.layer)),
  );

  it.live("simulates a rolling-prefix cache for Kiro context-style input, in seq order", () =>
    Effect.gen(function* () {
      const kiroData = (input: number, created: number) =>
        assistantData({
          model: { id: "claude-sonnet-5", providerID: "kiro", variant: "default" },
          time: { created, completed: created + 1 },
          tokens: { input, output: 10, reasoning: 0, cache: { read: 0, write: 0 } },
        });
      seedDatabase(NodePath.join(dir, "opencode.db"), [
        { id: "msg_k1", sessionId: "ses_k", seq: 1, data: kiroData(1_000, 1_789_000_000_000) },
        { id: "msg_k2", sessionId: "ses_k", seq: 2, data: kiroData(1_800, 1_789_000_100_000) },
        // Compaction shrinks the context: the whole new input bills as fresh.
        { id: "msg_k3", sessionId: "ses_k", seq: 3, data: kiroData(600, 1_789_000_200_000) },
      ]);

      const records = yield* readAll(dir, SINCE);
      const splits = records.map((record) => ({
        uncached: record.totals.uncachedInputTokens,
        cached: record.totals.cachedInputTokens,
        estimated: record.inputTokensEstimated,
      }));
      expect(splits).toEqual([
        { uncached: 1_000, cached: 0, estimated: true },
        { uncached: 800, cached: 1_000, estimated: true },
        { uncached: 600, cached: 0, estimated: true },
      ]);
    }).pipe(Effect.provide(NodeServices.layer)),
  );

  it.live(
    "keeps Kiro session order across bounded pages even when rows were imported backwards",
    () =>
      Effect.gen(function* () {
        seedDatabase(
          NodePath.join(dir, "opencode.db"),
          Array.from({ length: 130 }, (_, index) => {
            const seq = 130 - index;
            return {
              id: `msg_${seq}`,
              sessionId: "ses_k",
              seq,
              data: assistantData({
                model: { id: "claude-sonnet-5", providerID: "kiro" },
                tokens: { input: seq * 1_000, output: 10, cache: { read: 0, write: 0 } },
              }),
            };
          }),
        );
        const records = yield* readAll(dir, SINCE);
        expect(records).toHaveLength(130);
        expect(
          records.every(
            (record) => record.inputTokensEstimated && record.totals.uncachedInputTokens === 1_000,
          ),
        ).toBe(true);
        expect(
          records.find((record) => record.dedupeKey === "opencode:msg_130")?.totals
            .cachedInputTokens,
        ).toBe(129_000);
      }).pipe(Effect.provide(NodeServices.layer)),
  );

  it.live("only reads messages inside the window", () =>
    Effect.gen(function* () {
      seedDatabase(NodePath.join(dir, "opencode.db"), [
        { id: "msg_new", sessionId: "ses_new", seq: 1, data: assistantData() },
        {
          id: "msg_old",
          sessionId: "ses_old",
          seq: 1,
          timeUpdated: 1_000_000,
          data: assistantData({ time: { created: 1_000_000, completed: 1_000_000 } }),
        },
      ]);

      const records = yield* readAll(dir, SINCE);
      expect(records.map((record) => record.sessionId)).toEqual(["ses_new"]);
    }).pipe(Effect.provide(NodeServices.layer)),
  );

  it.live("reports a missing root as missing rather than an error", () =>
    Effect.gen(function* () {
      const result = yield* readOpenCodeUsage(NodePath.join(dir, "nope"), SINCE);
      expect(result.missing).toBe(true);
      expect(result.error).toBe(false);
    }).pipe(Effect.provide(NodeServices.layer)),
  );

  it.live("reads a database named directly, as an OPENCODE_DB override does", () =>
    Effect.gen(function* () {
      const dbPath = NodePath.join(dir, "opencode.db");
      seedDatabase(dbPath, [{ id: "msg_1", sessionId: "ses_a", seq: 1, data: assistantData() }]);

      const records = yield* readAll(dbPath, SINCE);
      expect(records).toHaveLength(1);
    }).pipe(Effect.provide(NodeServices.layer)),
  );
});
