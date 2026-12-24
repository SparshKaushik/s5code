import type { ModelSelection } from "@t3tools/contracts/modelSelection";
import type {
  OrchestrationV2Actor,
  OrchestrationV2CreationSource,
  OrchestrationV2ProviderTurn,
  OrchestrationV2RunAttempt,
} from "@t3tools/contracts/orchestrationV2";
import type { ProviderInteractionMode, RuntimeMode } from "@t3tools/contracts/providerPolicy";
import type { RunId } from "@t3tools/contracts/baseSchemas";
import * as Context from "effect/Context";
import type * as DateTime from "effect/DateTime";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";

import type { ToolCountField } from "./eventProjection.ts";

export interface ProviderTurnOrigin {
  readonly createdBy: OrchestrationV2Actor;
  readonly creationSource: OrchestrationV2CreationSource;
  readonly scheduled: boolean;
  readonly subagent: boolean;
}

type ProviderTurnSegment = OrchestrationV2RunAttempt["reason"] | "continuation" | "native_child";

export interface ProviderTurnAnalyticsContext {
  readonly runId?: RunId;
  readonly modelSelection: ModelSelection;
  readonly runtimeMode?: RuntimeMode;
  readonly interactionMode?: ProviderInteractionMode;
  readonly origin?: ProviderTurnOrigin;
  readonly segment?: ProviderTurnSegment;
  readonly restartContinuation?: boolean;
}

interface ProviderTurnReport {
  readonly driver: string;
  readonly providerTurn: OrchestrationV2ProviderTurn;
  readonly context?: ProviderTurnAnalyticsContext;
  readonly ttftMs?: number;
  readonly toolCounts?: Readonly<Partial<Record<ToolCountField, number>>>;
  readonly toolNameCounts?: Readonly<Record<string, number>>;
}

interface RunSettledReport {
  readonly runId: RunId;
  readonly status: OrchestrationV2ProviderTurn["status"];
  readonly completedAt: DateTime.Utc;
  readonly childrenRunning: boolean;
  readonly failureClass?: string;
  readonly failureCode?: string | null;
}

const noop = Effect.fnUntraced(function* () {
  yield* Effect.void;
});

/** No-op turn analytics: S5 Code never collects or sends telemetry. */
export class ProviderTurnAnalytics extends Context.Reference<{
  readonly runStarted: (input: {
    readonly runId: RunId;
    readonly driver: string;
    readonly context: ProviderTurnAnalyticsContext;
  }) => Effect.Effect<void>;
  readonly turnCompleted: (report: ProviderTurnReport) => Effect.Effect<void>;
  readonly runSettled: (report: RunSettledReport) => Effect.Effect<void>;
}>("t3/telemetry/ProviderTurnAnalytics", {
  defaultValue: () => ({
    runStarted: noop,
    turnCompleted: noop,
    runSettled: noop,
  }),
}) {}

export const layer = Layer.succeed(ProviderTurnAnalytics, {
  runStarted: noop,
  turnCompleted: noop,
  runSettled: noop,
});
