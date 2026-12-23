import { describe, expect, it } from "@effect/vitest";
import type { UsageSpeed } from "@t3tools/provider-core/server/usage";
import {
  createOverrideRateTable,
  lookupRate,
  parseRateTable,
  priceUsageWithCacheSavings,
  sameRateTable,
  UsagePricer,
  type RateTable,
} from "./usagePricing.ts";
import { parseModelCatalog } from "./usageModelCatalog.ts";
import type { UsageRecord } from "@t3tools/provider-core/server/usage";

const rate = (input: number, cacheRead?: number) => ({
  input_cost_per_token: input,
  output_cost_per_token: input * 5,
  ...(cacheRead === undefined ? {} : { cache_read_input_token_cost: cacheRead }),
});

describe("usage pricing", () => {
  const totals = {
    uncachedInputTokens: 1_000_000,
    cachedInputTokens: 1_000_000,
    cacheCreationTokens: 1_000_000,
    outputTokens: 1_000_000,
    reasoningTokens: 500_000,
  };
  const record = (
    model: string,
    reportedCostUsd: number | null = null,
    speed: UsageSpeed = "standard",
  ) => ({
    model,
    totals,
    reportedCostUsd,
    speed,
  });

  it("keeps cache savings unknown when the cache read price is unpublished", () => {
    const unpublished = parseRateTable({ "example-model": rate(1e-6) });
    const fullPrice = parseRateTable({ "example-model": rate(1e-6, 1e-6) });
    expect(priceUsageWithCacheSavings(unpublished, record("example-model", 2))).toMatchObject({
      costUsd: 2,
      cacheSavingsUsd: null,
    });
    expect(priceUsageWithCacheSavings(unpublished, record("example-model"))).toMatchObject({
      costUsd: 8,
      cacheSavingsUsd: null,
    });
    expect(priceUsageWithCacheSavings(fullPrice, record("example-model")).cacheSavingsUsd).toBe(0);
    expect(sameRateTable(unpublished, fullPrice)).toBe(false);
  });

  it("merges aliases that differ only in whether the cache read price is published", () => {
    for (const document of [
      { "provider-a/mixed": rate(1e-6), "provider-b/mixed": rate(1e-6, 1e-6) },
      { "provider-b/mixed": rate(1e-6, 1e-6), "provider-a/mixed": rate(1e-6) },
    ]) {
      expect(priceUsageWithCacheSavings(parseRateTable(document), record("mixed"))).toMatchObject({
        costUsd: 8,
        costSource: "modelPriced",
        cacheSavingsUsd: null,
      });
    }
  });

  it("uses custom token rates ahead of public and provider-reported costs", () => {
    const table = parseRateTable({ "example-model": rate(1) });
    const overrides = createOverrideRateTable({
      "example-model": {
        inputCostPerMillionTokens: 2,
        outputCostPerMillionTokens: 8,
        cacheReadCostPerMillionTokens: 0.5,
        cacheWriteCostPerMillionTokens: 3,
      },
    });

    for (const reportedCostUsd of [null, 99]) {
      expect(
        priceUsageWithCacheSavings(table, record("example-model", reportedCostUsd), overrides),
      ).toMatchObject({
        costUsd: 13.5,
        costSource: "modelPriced",
      });
    }
    expect(
      priceUsageWithCacheSavings(table, record("example-model"), overrides).cacheSavingsUsd,
    ).toBe(1.5);
  });

  it("falls back to estimates for negative costs but respects a reported zero", () => {
    const table = parseRateTable({ "example-model": rate(1e-6) });
    expect(priceUsageWithCacheSavings(table, record("example-model", -1))).toEqual(
      priceUsageWithCacheSavings(table, record("example-model")),
    );
    expect(priceUsageWithCacheSavings(table, record("unknown-model", -1))).toMatchObject({
      costUsd: 0,
      costSource: "unpriced",
    });
    expect(priceUsageWithCacheSavings(table, record("example-model", 0))).toMatchObject({
      costUsd: 0,
      costSource: "providerReported",
    });
  });

  it("splits cost by category and prices the speed premium", () => {
    const table = parseRateTable({
      "claude-opus-5-5": {
        ...rate(4e-6, 4e-7),
        cache_creation_input_token_cost: 5e-6,
        provider_specific_entry: { fast: 2 },
      },
    });
    const split = (input: number, cacheRead: number, cacheWrite: number, output: number) => ({
      input: expect.closeTo(input),
      cacheRead: expect.closeTo(cacheRead),
      cacheWrite: expect.closeTo(cacheWrite),
      output: expect.closeTo(output),
    });

    expect(priceUsageWithCacheSavings(table, record("claude-opus-5-5", null, "fast"))).toEqual({
      costUsd: expect.closeTo(58.8),
      costSource: "modelPriced",
      categoryCostUsd: split(8, 0.8, 10, 40),
      speedPremiumUsd: expect.closeTo(29.4),
      cacheSavingsUsd: expect.closeTo(7.2),
    });
    expect(priceUsageWithCacheSavings(table, record("claude-opus-5-5", 29.4, "fast"))).toEqual({
      costUsd: 29.4,
      costSource: "providerReported",
      categoryCostUsd: split(4, 0.4, 5, 20),
      speedPremiumUsd: expect.closeTo(14.7),
      cacheSavingsUsd: expect.closeTo(7.2),
    });
    expect(priceUsageWithCacheSavings(table, record("unknown-model", 29.4, "fast"))).toMatchObject({
      costUsd: 29.4,
      categoryCostUsd: null,
      speedPremiumUsd: 0,
    });
  });

  it("prices Codex priority and ultrafast requests at their published tier rates", () => {
    const table = parseRateTable({
      "gpt-6-astra": {
        ...rate(1e-5, 1e-6),
        input_cost_per_token_priority: 2e-5,
        output_cost_per_token_priority: 1e-4,
        cache_read_input_token_cost_priority: 2e-6,
        input_cost_per_token_ultrafast: 6e-5,
        output_cost_per_token_ultrafast: 3e-4,
      },
      "gpt-6-sol": rate(2e-6, 2e-7),
    });
    const savings = (speed: UsageSpeed) =>
      priceUsageWithCacheSavings(table, record("gpt-6-astra", null, speed)).cacheSavingsUsd!;
    const cost = (model: string, speed: UsageSpeed) =>
      priceUsageWithCacheSavings(table, record(model, null, speed)).costUsd;
    const standard = cost("gpt-6-astra", "standard");

    expect(cost("gpt-6-astra", "fast")).toBeCloseTo(2 * standard);
    expect(cost("gpt-6-astra", "ultrafast")).toBeCloseTo(6 * standard);
    expect(savings("ultrafast")).toBeCloseTo(6 * savings("standard"));
    expect(cost("gpt-6-sol", "ultrafast")).toBe(cost("gpt-6-sol", "standard"));
  });

  it("prices a request above the model's long-context threshold at its above-tier rates", () => {
    const table = parseRateTable({
      "claude-haiku-5-5": {
        input_cost_per_token: 1e-6,
        output_cost_per_token: 5e-6,
        cache_read_input_token_cost: 1e-7,
        cache_creation_input_token_cost: 1.25e-6,
        input_cost_per_token_above_100k_tokens: 2e-6,
        output_cost_per_token_above_100k_tokens: 7.5e-6,
        cache_read_input_token_cost_above_100k_tokens: 2e-7,
        cache_creation_input_token_cost_above_100k_tokens: 2.5e-6,
      },
      "gpt-6-sol": {
        ...rate(2e-6, 2e-7),
        input_cost_per_token_priority: 4e-6,
        output_cost_per_token_priority: 2e-5,
        cache_read_input_token_cost_priority: 4e-7,
        input_cost_per_token_above_272k_tokens_priority: 8e-6,
        output_cost_per_token_above_272k_tokens_priority: 3e-5,
        cache_read_input_token_cost_above_272k_tokens_priority: 8e-7,
      },
    });
    const longRequest = (
      model: string,
      speed: UsageSpeed,
      totals: { uncached: number; cacheRead: number; cacheWrite: number; output: number },
    ) => ({
      model,
      speed,
      reportedCostUsd: null,
      totals: {
        uncachedInputTokens: totals.uncached,
        cachedInputTokens: totals.cacheRead,
        cacheCreationTokens: totals.cacheWrite,
        outputTokens: totals.output,
        reasoningTokens: 0,
      },
    });

    // The Claude prompt is input + cache read + cache write: 120K, above the 100K tier.
    expect
      .soft(
        priceUsageWithCacheSavings(
          table,
          longRequest("claude-haiku-5-5", "standard", {
            uncached: 10_000,
            cacheRead: 100_000,
            cacheWrite: 10_000,
            output: 1_000,
          }),
        ).costUsd,
      )
      .toBeCloseTo(10_000 * 2e-6 + 100_000 * 2e-7 + 10_000 * 2.5e-6 + 1_000 * 7.5e-6, 12);
    expect(
      priceUsageWithCacheSavings(
        table,
        longRequest("gpt-6-sol", "fast", {
          uncached: 20_000,
          cacheRead: 280_000,
          cacheWrite: 0,
          output: 1_000,
        }),
      ).costUsd,
    ).toBeCloseTo(20_000 * 8e-6 + 280_000 * 8e-7 + 1_000 * 3e-5, 12);
  });

  it("treats tables as equal only when every key, alias, speed, cache rate and tier matches", () => {
    const opus = {
      ...rate(5e-6, 5e-7),
      cache_creation_input_token_cost: 6.25e-6,
      cache_creation_input_token_cost_above_1hr: 1e-5,
      input_cost_per_token_priority: 1e-5,
      output_cost_per_token_priority: 5e-5,
      input_cost_per_token_above_200k_tokens: 1e-5,
      output_cost_per_token_above_200k_tokens: 3.75e-5,
      input_cost_per_token_above_200k_tokens_priority: 2e-5,
      output_cost_per_token_above_200k_tokens_priority: 7.5e-5,
    };
    const shared = rate(2e-6, 2e-7);
    const base = {
      "anthropic/claude-opus-5-5": opus,
      "vertex_ai/claude-opus-5-5": opus,
      "vertex_ai/shared-model": shared,
      "bedrock/shared-model": shared,
      "gpt-6-sol": rate(2e-6),
    };
    const {
      input_cost_per_token_above_200k_tokens: _input,
      output_cost_per_token_above_200k_tokens: _output,
      input_cost_per_token_above_200k_tokens_priority: _priorityInput,
      output_cost_per_token_above_200k_tokens_priority: _priorityOutput,
      ...untiered
    } = opus;
    const { "vertex_ai/claude-opus-5-5": _vertex, ...withoutVertex } = base;
    const table = parseRateTable(base);

    expect(
      sameRateTable(table, parseRateTable(Object.fromEntries(Object.entries(base).toReversed()))),
    ).toBe(true);
    for (const changed of [
      withoutVertex,
      { ...base, "bedrock/shared-model": rate(2.5e-6, 2e-7) },
      {
        ...base,
        "anthropic/claude-opus-5-5": { ...opus, cache_creation_input_token_cost_above_1hr: 1.2e-5 },
      },
      { ...base, "gpt-6-sol": { ...rate(2e-6), cache_read_input_token_cost: 2e-7 } },
      { ...base, "anthropic/claude-opus-5-5": { ...opus, output_cost_per_token_priority: 6e-5 } },
      {
        ...base,
        "anthropic/claude-opus-5-5": {
          ...opus,
          input_cost_per_token_ultrafast: 3e-5,
          output_cost_per_token_ultrafast: 1.5e-4,
        },
      },
      {
        ...base,
        "anthropic/claude-opus-5-5": {
          ...opus,
          output_cost_per_token_above_200k_tokens_priority: 8e-5,
        },
      },
      {
        ...base,
        "anthropic/claude-opus-5-5": {
          ...untiered,
          input_cost_per_token_above_272k_tokens: 1e-5,
          output_cost_per_token_above_272k_tokens: 3.75e-5,
        },
      },
    ]) {
      expect(sameRateTable(table, parseRateTable(changed))).toBe(false);
    }
  });

  it("prices a bracketed context-tier variant at the base model's rate", () => {
    const table = parseRateTable({ "claude-fable-5-1": rate(1e-5, 2.5e-7) });

    expect(lookupRate(table, "claude-fable-5-1[1m]")).toEqual(
      lookupRate(table, "claude-fable-5-1"),
    );
    expect(lookupRate(table, "anthropic/Claude-Fable-5-1[1m]")).toBeNull();
  });

  it("adds a bare alias when every qualified entry has the same rate", () => {
    const table = parseRateTable({
      "provider-a/example-model": rate(1),
      "provider-b/example-model": rate(1),
    });

    expect(lookupRate(table, "example-model")).toEqual(
      lookupRate(table, "provider-a/example-model"),
    );
  });

  it("prices a name LiteLLM lists only as alias_of at its target's rate", () => {
    const table = parseRateTable({
      "gemini/gemini-4-helium": { alias_of: "gemini/gemini-helium" },
      "gemini/gemini-helium": rate(1.5e-6, 1.5e-7),
    });

    const target = lookupRate(table, "gemini/gemini-helium");
    expect(target).not.toBeNull();
    expect(lookupRate(table, "gemini/gemini-4-helium")).toEqual(target);
    expect(lookupRate(table, "gemini-4-helium")).toEqual(target);
  });

  it("leaves a bare name unpriced when an alias points at one of its conflicting entries", () => {
    const table = parseRateTable({
      "provider-a/example-model": rate(1),
      "provider-b/example-model": rate(2),
      "provider-c/example-model": { alias_of: "provider-a/example-model" },
    });

    expect(lookupRate(table, "provider-c/example-model")).toEqual(
      lookupRate(table, "provider-a/example-model"),
    );
    expect(lookupRate(table, "example-model")).toBeNull();
  });

  it("keeps a priced entry's bare name when aliases of it point at other prices", () => {
    const table = parseRateTable({
      "fireworks_ai/routers/kimi-latest": rate(2e-6),
      "azure_ai/kimi-latest": { alias_of: "azure_ai/kimi-k3" },
      "azure_ai/kimi-k3": rate(3e-6),
      "together_ai/kimi-latest": { alias_of: "together_ai/kimi-k3" },
      "together_ai/kimi-k3": rate(4e-6),
    });

    expect(lookupRate(table, "kimi-latest")).toEqual(
      lookupRate(table, "fireworks_ai/routers/kimi-latest"),
    );
    expect(lookupRate(table, "azure_ai/kimi-latest")).toEqual(
      lookupRate(table, "azure_ai/kimi-k3"),
    );
  });

  it("prices a bare name at the maker's alias_of rate over a reseller's price", () => {
    const resellers = { "fireworks_ai/routers/kimi-latest": rate(2e-6, 2e-7) };
    const makers = {
      "moonshot/kimi-latest": { alias_of: "moonshot/kimi-k3" },
      "moonshot/kimi-k3": rate(3e-6, 3e-7),
      short: { alias_of: "kimi-latest" },
      "moonshot/direct-model": rate(5e-6),
      "zai/direct-model": { alias_of: "moonshot/kimi-k3" },
    };

    for (const document of [
      { ...resellers, ...makers },
      { ...makers, ...resellers },
    ]) {
      const table = parseRateTable(document);
      const maker = lookupRate(table, "moonshot/kimi-k3");
      expect(lookupRate(table, "kimi-latest")).toEqual(maker);
      expect(lookupRate(table, "short")).toEqual(maker);
      expect(lookupRate(table, "direct-model")?.inputCostPerToken).toBe(5e-6);
    }

    // kimi-k3 is corrected first, which makes the makers disagree on kimi-latest: the reseller's price stays.
    const disagreeing = parseRateTable({
      "fireworks_ai/kimi-latest": rate(5e-6),
      "fireworks_ai/kimi-k3": rate(2e-6),
      "moonshot/kimi-v3": rate(3e-6),
      "moonshot/kimi-k3": { alias_of: "moonshot/kimi-v3" },
      "moonshot/kimi-latest": { alias_of: "kimi-k3" },
      "zai/kimi-latest": { alias_of: "fireworks_ai/kimi-k3" },
      short: { alias_of: "kimi-latest" },
    });
    expect(lookupRate(disagreeing, "kimi-k3")?.inputCostPerToken).toBe(3e-6);
    expect(lookupRate(disagreeing, "kimi-latest")?.inputCostPerToken).toBe(5e-6);
    expect(lookupRate(disagreeing, "short")?.inputCostPerToken).toBe(5e-6);

    // Corrections that depend on each other keep the resellers' prices, whatever else the table holds.
    const circular = {
      "fireworks_ai/kimi-latest": rate(5e-6),
      "fireworks_ai/kimi-k3": rate(2e-6),
      "moonshot/kimi-k3": { alias_of: "kimi-latest" },
      "moonshot/kimi-latest": { alias_of: "kimi-k3" },
      "zai/kimi-latest": { alias_of: "fireworks_ai/kimi-k3" },
      short: { alias_of: "kimi-latest" },
    };
    for (const document of [circular, { ...circular, "reseller/unrelated": rate(7e-6) }]) {
      const table = parseRateTable(document);
      expect(lookupRate(table, "kimi-latest")?.inputCostPerToken).toBe(5e-6);
      expect(lookupRate(table, "kimi-k3")?.inputCostPerToken).toBe(2e-6);
      expect(lookupRate(table, "short")?.inputCostPerToken).toBe(5e-6);
    }
  });

  it("prices a bare name at the model maker's rate when a reseller marks it up", () => {
    const reseller = { "kyma/gemini-4-argon": rate(5.4e-6) };
    const makers = {
      "gemini/gemini-4-argon": rate(2e-6, 1e-7),
      "vertex_ai/gemini-4-argon": rate(2e-6, 1e-7),
    };

    for (const document of [
      { ...reseller, ...makers },
      { ...makers, ...reseller },
    ]) {
      const table = parseRateTable(document);
      expect(lookupRate(table, "gemini-4-argon")).toEqual(
        lookupRate(table, "gemini/gemini-4-argon"),
      );
    }
  });

  it("prices Z.AI, Moonshot and MiniMax bare names at the maker's rate when resellers disagree", () => {
    const resellers = {
      "kyma/glm-5.3": rate(1.178e-6),
      "together_ai/zai-org/GLM-5.3": rate(1.26e-6),
      "kyma/kimi-k3.1-pro": rate(2.7e-6),
      "azure_ai/kimi-k3.1-pro": rate(2.3e-6),
      "kyma/minimax-m3.1-flash": rate(2.025e-7),
      "refuseless/minimax-m3.1-flash": rate(5e-8),
    };
    const makers = {
      "zai/glm-5.3": rate(1.4e-6),
      "moonshot/kimi-k3.1-pro": rate(2e-6),
      "minimax/MiniMax-M3.1-Flash": rate(1.5e-7),
    };

    for (const document of [
      { ...resellers, ...makers },
      { ...makers, ...resellers },
    ]) {
      const table = parseRateTable(document);
      expect(lookupRate(table, "glm-5.3")).toEqual(lookupRate(table, "zai/glm-5.3"));
      expect(lookupRate(table, "kimi-k3.1-pro")).toEqual(
        lookupRate(table, "moonshot/kimi-k3.1-pro"),
      );
      expect(lookupRate(table, "minimax-m3.1-flash")).toEqual(
        lookupRate(table, "minimax/MiniMax-M3.1-Flash"),
      );
    }
  });
});

const rates: RateTable = new Map([
  [
    "claude-fable-5",
    {
      inputCostPerToken: 1e-5,
      outputCostPerToken: 5e-5,
      cacheReadCostPerToken: 1e-6,
      cacheCreationCostPerToken: 1.25e-5,
      cacheCreation1hCostPerToken: 2e-5,
      fast: null,
      ultrafast: null,
      contextTiers: [],
    },
  ],
]);

const catalog = parseModelCatalog({
  anthropic: {
    id: "anthropic",
    name: "Anthropic",
    models: {
      "claude-opus-5": {
        name: "Claude Opus 5",
        cost: { input: 5, output: 25, cache_read: 0.5, cache_write: 6.25 },
      },
      "claude-fable-5": {
        name: "Claude Fable 5",
        // Deliberately different from the LiteLLM entry above, so a test can
        // tell which table priced a record.
        cost: { input: 999, output: 999, cache_read: 999, cache_write: 999 },
      },
    },
  },
  "cline-pass": {
    id: "cline-pass",
    name: "Cline Pass",
    models: {
      "cline-pass/deepseek-v4-flash": {
        name: "DeepSeek V4 Flash",
        cost: { input: 0.14, output: 0.28, cache_read: 0.0028 },
      },
    },
  },
  // A reseller of `claude-opus-5` at its own margin. This is what makes the
  // bare name ambiguous, exactly as it is in the real catalog, where eleven
  // providers serve it at three different prices.
  openrouter: {
    id: "openrouter",
    name: "OpenRouter",
    models: {
      "claude-opus-5": {
        name: "Claude Opus 5",
        cost: { input: 6, output: 30, cache_read: 0.6, cache_write: 7.5 },
      },
    },
  },
});

function record(overrides: Partial<UsageRecord> = {}): UsageRecord {
  return {
    provider: "claude",
    timestampMs: 1_786_000_000_000,
    model: "claude-fable-5",
    apiProvider: "",
    speed: "standard",
    sessionId: "session-a",
    totals: {
      uncachedInputTokens: 100,
      cachedInputTokens: 1000,
      cacheCreationTokens: 10,
      outputTokens: 50,
      reasoningTokens: 0,
    },
    inputTokensEstimated: false,
    reportedCostUsd: null,
    dedupeKey: null,
    ...overrides,
  };
}

describe("UsagePricer", () => {
  const pricer = new UsagePricer({ rates, catalog, aliases: [] });

  it("prices Claude and Codex from LiteLLM, not models.dev", () => {
    // Both tables know `claude-fable-5`. Existing providers must keep the
    // numbers they already report, so the models.dev entry must not win.
    expect(pricer.price(record()).costUsd).toBeCloseTo(0.004625, 9);
  });

  it("prices pi from models.dev, scoped to the gateway that served it", () => {
    const priced = pricer.price(
      record({ provider: "pi", apiProvider: "clinepass", model: "cline-pass/deepseek-v4-flash" }),
    );

    // 100*1.4e-7 + 1000*2.8e-9 + 10*1.4e-7 + 50*2.8e-7
    expect(priced.costUsd).toBeCloseTo(0.0000322, 12);
    expect(priced.costSource).toBe("modelPriced");
    // Reported so the UI can show which catalog entry the guess came from.
    expect(priced.pricedAs).toBe("cline-pass/cline-pass/deepseek-v4-flash");
  });

  it("leaves a model no catalog can pin down unpriced", () => {
    const priced = pricer.price(
      record({ provider: "pi", apiProvider: "agentrouter", model: "claude-opus-5" }),
    );

    expect(priced).toMatchObject({ costUsd: 0, costSource: "unpriced", pricedAs: null });
  });

  it("prices simulated Kiro cache at cache-read rates", () => {
    const priced = pricer.price(
      record({
        provider: "pi",
        apiProvider: "anthropic",
        model: "claude-opus-5",
        inputTokensEstimated: true,
        totals: {
          uncachedInputTokens: 1_000,
          cachedInputTokens: 99_000,
          cacheCreationTokens: 0,
          outputTokens: 500,
          reasoningTokens: 0,
        },
      }),
    );

    // 1k fresh input + 99k simulated cache reads + real output.
    expect(priced.costUsd).toBeCloseTo(0.067, 9);
    expect(priced.costSource).toBe("modelPriced");
  });

  it("prefers a reported cost over every table", () => {
    expect(pricer.price(record({ reportedCostUsd: 1.25 }))).toMatchObject({
      costUsd: 1.25,
      costSource: "providerReported",
      pricedAs: null,
    });
  });
});

describe("UsagePricer tagging", () => {
  const tagged = new UsagePricer({
    rates,
    catalog,
    aliases: [
      {
        provider: "pi",
        apiProvider: "agentrouter",
        model: "claude-opus-5",
        catalogModelId: "anthropic/claude-opus-5" as never,
      },
    ],
  });

  it("prices a tagged model at the catalog entry the user chose", () => {
    const priced = tagged.price(
      record({ provider: "pi", apiProvider: "agentrouter", model: "claude-opus-5" }),
    );

    // 100*5e-6 + 1000*5e-7 + 10*6.25e-6 + 50*2.5e-5
    expect(priced.costUsd).toBeCloseTo(0.0023125, 9);
    expect(priced.costSource).toBe("userTagged");
    expect(priced.pricedAs).toBe("anthropic/claude-opus-5");
  });

  it("does not apply a tag to the same model name from a different gateway", () => {
    // Gateways resell at their own margins; tagging one must not speak for all.
    expect(
      tagged.price(record({ provider: "pi", apiProvider: "tokenrouter", model: "claude-opus-5" }))
        .costSource,
    ).toBe("unpriced");
  });

  it("still lets a reported cost win over a tag", () => {
    expect(
      tagged.price(
        record({
          provider: "pi",
          apiProvider: "agentrouter",
          model: "claude-opus-5",
          reportedCostUsd: 2,
        }),
      ).costSource,
    ).toBe("providerReported");
  });

  it("leaves a tag pointing at an unknown catalog entry unpriced, not free", () => {
    const stale = new UsagePricer({
      rates,
      catalog,
      aliases: [
        {
          provider: "pi",
          apiProvider: "agentrouter",
          model: "claude-opus-5",
          catalogModelId: "anthropic/claude-opus-9" as never,
        },
      ],
    });

    expect(
      stale.price(record({ provider: "pi", apiProvider: "agentrouter", model: "claude-opus-5" }))
        .costSource,
    ).toBe("unpriced");
  });
});

describe("UsagePricer.cacheSavingsUsd", () => {
  it("reports what the cached input would have cost at full input rates", () => {
    const pricer = new UsagePricer({ rates, catalog, aliases: [] });

    // 1000 * (1e-5 - 1e-6)
    expect(pricer.cacheSavingsUsd(record())).toBeCloseTo(0.009, 9);
  });

  it("claims no savings for a model it cannot price", () => {
    const pricer = new UsagePricer({ rates, catalog, aliases: [] });

    expect(pricer.cacheSavingsUsd(record({ model: "kimi-k3" }))).toBe(0);
  });
});
