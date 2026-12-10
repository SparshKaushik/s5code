import * as Context from "effect/Context";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";

import type { TelemetryOwner } from "./Identify.ts";

/** No-op analytics service: S5 Code never collects or sends telemetry. */
export class AnalyticsService extends Context.Service<
  AnalyticsService,
  {
    readonly record: (
      event: string,
      properties?: Readonly<Record<string, unknown>>,
      options?: { readonly anonymous?: boolean },
    ) => Effect.Effect<boolean>;
    readonly flush: Effect.Effect<void>;
    readonly recordOwners: (
      owners: ReadonlyArray<TelemetryOwner>,
      observedBy: "server" | "client",
    ) => Effect.Effect<void>;
  }
>()("t3/telemetry/AnalyticsService") {}

const record = Effect.fnUntraced(function* () {
  return yield* Effect.succeed(false);
});
const recordOwners = Effect.fnUntraced(function* () {
  yield* Effect.void;
});

export const layer = Layer.succeed(AnalyticsService, {
  record,
  flush: Effect.void,
  recordOwners,
});
