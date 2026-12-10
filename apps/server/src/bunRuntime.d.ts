// Minimal ambient declarations for Bun APIs used in compiled S5 server binaries and
// `@effect/platform-bun`. Redirecting `"bun"` here via `tsconfig.json` keeps `bun-types`
// from polluting `globalThis.fetch` (`.preconnect`) and `TextDecoder`.
declare module "bun" {
  export interface ServerWebSocket<T = undefined> {
    readonly data: T;
    send(message: string | ArrayBufferView | ArrayBuffer, compress?: boolean): number;
    close(code?: number, reason?: string): void;
  }
}

declare namespace Bun {
  const embeddedFiles: ReadonlyArray<Blob>;

  interface Terminal {
    write(data: string | Uint8Array): void;
    resize?(cols: number, rows: number): void;
  }

  interface Subprocess {
    readonly pid: number;
    readonly exited: Promise<number>;
    readonly signalCode: NodeJS.Signals | number | null;
    readonly terminal?: Terminal | undefined;
    kill(signal?: NodeJS.Signals | number): void;
  }

  interface SpawnOptions {
    readonly cwd?: string | undefined;
    readonly env?: Record<string, string | undefined> | undefined;
    readonly terminal?: {
      readonly cols: number;
      readonly rows: number;
      readonly data: (terminal: Terminal, data: Uint8Array) => void;
    };
  }

  function spawn(command: ReadonlyArray<string>, options?: SpawnOptions): Subprocess;

  class Archive {
    constructor(data: ArrayBuffer | Uint8Array);
    files(): Promise<Map<string, File>>;
  }

  interface WebSocketHandler<T = undefined> {
    data?: T;
    binaryType?: "nodebuffer" | "arraybuffer" | "uint8array";
    maxPayloadLength?: number;
    idleTimeout?: number;
    backpressureLimit?: number;
    closeOnBackpressureLimit?: boolean;
    perMessageDeflate?: boolean | Record<string, unknown>;
    sendPings?: boolean;
    publishToSelf?: boolean;
    open?: (ws: import("bun").ServerWebSocket<T>) => void;
    message?: (ws: import("bun").ServerWebSocket<T>, message: string | Buffer) => void;
    close?: (ws: import("bun").ServerWebSocket<T>, code: number, reason: string) => void;
    drain?: (ws: import("bun").ServerWebSocket<T>) => void;
    ping?: (ws: import("bun").ServerWebSocket<T>, data: Buffer) => void;
    pong?: (ws: import("bun").ServerWebSocket<T>, data: Buffer) => void;
  }

  namespace Serve {
    interface BaseServeOptions<T = undefined> {
      idleTimeout?: number;
      maxRequestBodySize?: number;
      development?: boolean;
      websocket?: WebSocketHandler<T>;
      fetch?: (request: Request, server: unknown) => Response | Promise<Response> | undefined;
      [key: string]: unknown;
    }
    interface HostnamePortServeOptions<T = undefined> extends BaseServeOptions<T> {
      hostname?: string;
      port?: number | string;
    }
    interface UnixServeOptions<T = undefined> extends BaseServeOptions<T> {
      unix: string;
    }
    type Routes<T = undefined, R extends string = string> = Record<R, unknown> & {
      readonly __brand?: T;
    };
  }
}
