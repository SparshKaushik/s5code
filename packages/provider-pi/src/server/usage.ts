/** Native Pi usage, including auxiliary costs, gateway pricing and estimated Kiro context. */
import type { PiSettings } from "../settings.ts";
import {
  parseTimestampMs,
  tokenCount,
  totalTokens,
  type UsageRecord,
  type TranscriptUsageFormat,
  type ProviderUsageReader,
} from "@t3tools/provider-core/server/usage";
import type { UsageTokenTotals } from "@t3tools/contracts/usage";
import { expandHomePath } from "@t3tools/provider-core/server/pathExpansion";
import * as HostProcess from "@t3tools/shared/HostProcess";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as Option from "effect/Option";
import * as Path from "effect/Path";
import * as Schema from "effect/Schema";
import { PI_ARGUMENTS_WITH_VALUES, resolvePiLaunchArgs } from "./mcpInjection.ts";

/** pi-ai's scripted provider for tests and demos: its usage is made up and never billed. */
export const PI_FAUX_PROVIDER = "faux";

function finitePositive(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : null;
}

export interface PiScanState {
  sessionId: string;
  /** Last estimated Kiro context by model, used for rolling-prefix cache simulation. */
  kiroContextTokensByModel: Record<string, number>;
}

export function initialPiScanState(): PiScanState {
  return { sessionId: "", kiroContextTokensByModel: {} };
}

/**
 * Parses one pi session line. pi token fields are disjoint and `reasoning` is a
 * subset of `output`. A zero cost total means pi lacked rates, so our pricing estimates it.
 */
export function parsePiLine(line: string, state: PiScanState): UsageRecord | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(line);
  } catch {
    return null;
  }
  return parsePiRecord(parsed, state);
}

function parsePiRecord(parsed: unknown, state: PiScanState): UsageRecord | null {
  if (typeof parsed !== "object" || parsed === null) return null;

  const record = parsed as Record<string, unknown>;

  if (record["type"] === "session") {
    if (typeof record["id"] === "string") state.sessionId = record["id"];
    return null;
  }
  const type = record["type"];
  if (type !== "message" && type !== "usage" && type !== "compaction" && type !== "branch_summary")
    return null;

  const message = type === "message" ? record["message"] : record;
  if (typeof message !== "object" || message === null) return null;
  const messageRecord = message as Record<string, unknown>;
  if (
    type === "message" &&
    messageRecord["role"] !== "assistant" &&
    messageRecord["role"] !== "toolResult"
  )
    return null;
  const auxiliary =
    type === "compaction" || type === "branch_summary" || messageRecord["role"] === "toolResult";

  const usage = messageRecord["usage"];
  if (typeof usage !== "object" || usage === null) return null;
  const usageRecord = usage as Record<string, unknown>;

  const timestampMs = parseTimestampMs(record["timestamp"]);
  if (timestampMs === null) return null;

  const model = auxiliary
    ? "Tools/summaries"
    : typeof messageRecord["responseModel"] === "string" &&
        messageRecord["responseModel"].length > 0
      ? messageRecord["responseModel"]
      : typeof messageRecord["model"] === "string"
        ? messageRecord["model"]
        : "";
  if (model.length === 0) return null;

  const outputTokens = tokenCount(usageRecord["output"]);
  const apiProvider =
    typeof messageRecord["provider"] === "string" ? messageRecord["provider"] : "";
  if (apiProvider === PI_FAUX_PROVIDER) return null;
  const reportedInputTokens = tokenCount(usageRecord["input"]);
  const reportedCachedInputTokens = tokenCount(usageRecord["cacheRead"]);
  const reportedCacheCreationTokens = tokenCount(usageRecord["cacheWrite"]);
  const inputTokensEstimated =
    apiProvider === "kiro" &&
    reportedInputTokens > 0 &&
    reportedCachedInputTokens === 0 &&
    reportedCacheCreationTokens === 0;

  let uncachedInputTokens = reportedInputTokens;
  let cachedInputTokens = reportedCachedInputTokens;
  if (inputTokensEstimated) {
    // Kiro reports context utilisation as `usage.input`. Simulate a rolling-prefix
    // cache: a non-shrinking context reuses its prior prefix; a smaller one is fresh.
    const previousContextTokens = state.kiroContextTokensByModel[model] ?? 0;
    cachedInputTokens = reportedInputTokens >= previousContextTokens ? previousContextTokens : 0;
    uncachedInputTokens = reportedInputTokens - cachedInputTokens;
    state.kiroContextTokensByModel[model] = reportedInputTokens;
  }

  const totals: UsageTokenTotals = {
    uncachedInputTokens,
    cachedInputTokens,
    cacheCreationTokens: reportedCacheCreationTokens,
    outputTokens,
    reasoningTokens: Math.min(outputTokens, tokenCount(usageRecord["reasoning"])),
  };
  const cacheCreation1hTokens = Math.min(
    totals.cacheCreationTokens,
    tokenCount(usageRecord["cacheWrite1h"]),
  );

  const cost = usageRecord["cost"];
  const reportedCostUsd =
    typeof cost === "object" && cost !== null
      ? finitePositive((cost as Record<string, unknown>)["total"])
      : null;

  if (totalTokens(totals) === 0 && reportedCostUsd === null) return null;

  const responseId =
    typeof messageRecord["responseId"] === "string" ? messageRecord["responseId"] : null;

  return {
    provider: "pi",
    timestampMs,
    model,
    apiProvider,
    sessionId: state.sessionId,
    totals,
    ...(cacheCreation1hTokens > 0 ? { cacheCreation1hTokens } : {}),
    inputTokensEstimated,
    reportedCostUsd,
    speed: "standard",
    // The upstream response id survives a session fork, which copies messages
    // into a new file. pi's own message ids are short and only unique per file.
    dedupeKey:
      responseId ??
      (typeof record["id"] === "string"
        ? JSON.stringify(["pi", record["id"], record["timestamp"], apiProvider, model])
        : null),
  };
}

const orEmpty = (record: UsageRecord | null): readonly UsageRecord[] =>
  record === null ? [] : [record];
export const piUsageFormat: TranscriptUsageFormat<PiScanState> = {
  selectFields: {
    type: true,
    id: true,
    timestamp: true,
    provider: true,
    model: true,
    usage: true,
    message: {
      role: true,
      model: true,
      responseModel: true,
      provider: true,
      usage: true,
      responseId: true,
    },
  },
  usageMarkers: ['"usage"', '"session"'],
  parseLine: (line, state) => orEmpty(parsePiLine(line, state)),
  parseProjected: (projected, state) => orEmpty(parsePiRecord(projected, state)),
  state: {
    initial: initialPiScanState,
    schema: Schema.Struct({
      sessionId: Schema.String,
      kiroContextTokensByModel: Schema.Record(Schema.String, Schema.Number),
    }),
  },
};

export type PiUsageReaderEnv = FileSystem.FileSystem | Path.Path;

export const piUsageReader: ProviderUsageReader<PiSettings, PiUsageReaderEnv> = {
  kind: "transcripts",
  provider: "pi",
  format: piUsageFormat,
  // T3 Code stores a Pi thread by its file, which Pi names `<timestamp>_<session id>.jsonl`.
  sessionIdOf: (file) => /(?:^|[\\/])[^\\/_]*_([^\\/]+)\.jsonl$/u.exec(file)?.[1],
  // Pi model IDs are `<provider>/<rate model>`.
  rateModel: (model) => model.slice(model.indexOf("/") + 1),
  directories: Effect.fn("piUsageReader.directories")(function* ({ config, environment }) {
    const path = yield* Path.Path;
    const home = yield* HostProcess.HomeDirectory;
    const platform = yield* HostProcess.Platform;
    const launchHome = piHome(environment, home, platform);
    const sessionDirArg = config === undefined ? undefined : piLaunchSessionDir(config.launchArgs);
    const launchDir =
      sessionDirArg === undefined ? undefined : expandHomePath(sessionDirArg, launchHome);
    // --session-dir moves only T3-launched sessions; terminal sessions stay in Pi's own directory.
    return [
      ...(launchDir !== undefined && path.isAbsolute(launchDir)
        ? [{ dir: path.resolve(launchDir) }]
        : []),
      { dir: yield* resolvePiSessionsDir(environment, launchHome) },
    ];
  }),
};

export function piLaunchSessionDir(launchArgs: string): string | undefined {
  const resolved = resolvePiLaunchArgs(launchArgs);
  if (!resolved.ok) return undefined;
  let sessionDir: string | undefined;
  for (let index = 0; index < resolved.args.length; index += 1) {
    const arg = resolved.args[index];
    if (arg === undefined || !PI_ARGUMENTS_WITH_VALUES.has(arg)) continue;
    index += 1;
    if (arg === "--session-dir") sessionDir = resolved.args[index] || undefined;
  }
  return sessionDir;
}

/** The home Pi resolves `~` against: the instance's HOME (USERPROFILE on Windows), else the host's. */
export function piHome(
  environment: NodeJS.ProcessEnv,
  hostHome: string,
  platform: NodeJS.Platform,
): string {
  return (platform === "win32" ? environment.USERPROFILE : environment.HOME) || hostHome;
}

const decodePiSessionDirSetting = Schema.decodeUnknownOption(
  Schema.fromJsonString(Schema.Struct({ sessionDir: Schema.optional(Schema.String) })),
);

/** Where Pi stores session JSONL files for a provider environment, matching Pi's own lookup. */
export const resolvePiSessionsDir = Effect.fn("resolvePiSessionsDir")(function* (
  environment: NodeJS.ProcessEnv,
  home: string,
) {
  const path = yield* Path.Path;
  const sessionDir = environment.PI_CODING_AGENT_SESSION_DIR;
  if (sessionDir) return path.resolve(expandHomePath(sessionDir, home));
  const agentDirEnv = environment.PI_CODING_AGENT_DIR;
  const agentDir = path.resolve(
    agentDirEnv ? expandHomePath(agentDirEnv, home) : path.join(home, ".pi", "agent"),
  );
  const settings = yield* (yield* FileSystem.FileSystem)
    .readFileString(path.join(agentDir, "settings.json"))
    .pipe(Effect.orElseSucceed(() => ""));
  const configured = Option.getOrUndefined(decodePiSessionDirSetting(settings))?.sessionDir;
  // A relative global sessionDir follows each launch's cwd, so only an absolute one names one folder.
  const settingsDir = configured ? expandHomePath(configured, home) : undefined;
  if (settingsDir !== undefined && path.isAbsolute(settingsDir)) return path.resolve(settingsDir);
  return path.join(agentDir, "sessions");
});
