import * as Layer from "effect/Layer";

/** No-op delegated-task analytics: S5 Code never collects or sends telemetry. */
export const layer = Layer.empty;
