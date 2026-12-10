import * as Layer from "effect/Layer";

/** No-op relay tracing broker: S5 Code never exports telemetry or traces. */
export const layerServerRelayBroker = Layer.empty;
