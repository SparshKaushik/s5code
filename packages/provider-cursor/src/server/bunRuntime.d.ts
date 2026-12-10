// Minimal ambient declarations for Bun APIs used in compiled S5 server binaries.
declare namespace Bun {
  const embeddedFiles: ReadonlyArray<Blob>;

  class Archive {
    constructor(data: ArrayBuffer | Uint8Array);
    files(): Promise<Map<string, File>>;
  }
}
