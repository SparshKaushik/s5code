import {
  type ServerSetTelemetryTierInput,
  type ServerTelemetryStatus,
  TelemetryLockedError,
} from "@t3tools/contracts/server";
import type { ServerSettingsError } from "@t3tools/contracts/settings";
import * as Context from "effect/Context";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import type * as Scope from "effect/Scope";
import * as Stream from "effect/Stream";

import type { TelemetryOwner } from "./Identify.ts";

export interface AnalyticsErrorReport {
  readonly runtime: "server" | "web" | "desktop";
  readonly source: string;
  readonly errorTag: string;
  readonly appFrames?: ReadonlyArray<string> | undefined;
  readonly provider?: string | undefined;
  readonly rawModel?: string | undefined;
}

/** No-op analytics service: S5 Code never collects or sends telemetry. */
export class AnalyticsService extends Context.Service<
  AnalyticsService,
  {
    readonly status: Effect.Effect<ServerTelemetryStatus>;
    readonly statusChanges: Stream.Stream<ServerTelemetryStatus>;
    readonly record: (
      event: string,
      properties?: Readonly<Record<string, unknown>>,
    ) => Effect.Effect<boolean>;
    readonly recordError: (report: AnalyticsErrorReport) => Effect.Effect<boolean>;
    readonly setTier: (
      input: ServerSetTelemetryTierInput,
    ) => Effect.Effect<ServerTelemetryStatus, TelemetryLockedError | ServerSettingsError>;
    readonly flush: Effect.Effect<void>;
    readonly recordOwners: (
      owners: ReadonlyArray<TelemetryOwner>,
      observedBy: "server" | "client",
    ) => Effect.Effect<void>;
    readonly watchOwners: (
      owners: ReadonlyArray<TelemetryOwner>,
      observedBy: "server" | "client",
    ) => Effect.Effect<void, never, Scope.Scope>;
  }
>()("t3/telemetry/AnalyticsService") {}

const OFF: ServerTelemetryStatus = {
  effectiveTier: "off",
  configuredTier: "off",
  lockedBy: "environment",
  lockDetail: "S5 Code",
};

const notRecorded = Effect.fnUntraced(function* () {
  return yield* Effect.succeed(false);
});
const ignoreOwners = Effect.fnUntraced(function* () {
  yield* Effect.void;
});
const setTier = Effect.fnUntraced(function* () {
  return yield* new TelemetryLockedError({
    lockedBy: "environment",
    lockDetail: "S5 Code",
    effectiveTier: "off",
  });
});

export const layer = Layer.succeed(AnalyticsService, {
  status: Effect.succeed(OFF),
  statusChanges: Stream.make(OFF),
  record: notRecorded,
  recordError: notRecorded,
  setTier,
  flush: Effect.void,
  recordOwners: ignoreOwners,
  watchOwners: ignoreOwners,
});
