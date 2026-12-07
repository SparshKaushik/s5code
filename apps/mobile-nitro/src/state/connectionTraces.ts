// Telemetry and outbound connection traces are permanently disabled in S5 Code.
export function connectionTracesEnabled(): boolean {
  return false;
}

export function applyLoadedConnectionTraces(_enabled: boolean): void {}

export function setConnectionTracesEnabled(_enabled: boolean): void {}
