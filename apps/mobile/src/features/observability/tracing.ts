import * as Layer from "effect/Layer";

/** No-op mobile tracing: S5 Code mobile never exports connection traces. */
export const layer = Layer.empty;
