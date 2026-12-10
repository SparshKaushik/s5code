import * as Layer from "effect/Layer";

/** No-op browser tracer: S5 Code never collects or sends browser traces. */
export const serviceInstanceId = "disabled";

export const layer = Layer.empty;
