import * as Layer from "effect/Layer";

/** No-op process group metrics: S5 Code never exports OTLP metrics. */
export const layer = Layer.empty;
