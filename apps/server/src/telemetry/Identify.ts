import * as Effect from "effect/Effect";

export interface TelemetryOwner {
  readonly source: "connect" | "device";
  readonly ownerId: string;
}

/** Telemetry is disabled in S5 Code; no install owners are collected. */
export const getServerOwners: Effect.Effect<ReadonlyArray<TelemetryOwner>> = Effect.succeed([]);
