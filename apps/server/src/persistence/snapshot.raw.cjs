const { workerData } = require("node:worker_threads");
// The compiled S5 server runs on Bun, which lacks node:sqlite and has bun:sqlite instead.
let DatabaseSync = process.getBuiltinModule("node:sqlite")?.DatabaseSync;
if (DatabaseSync === undefined) {
  const { Database } = require("bun:sqlite");
  // `new` on a function that returns an object yields that object.
  DatabaseSync = function (path) {
    return new Database(path, { readonly: true });
  };
}
const database = new DatabaseSync(workerData.sourcePath, { readOnly: true });
try {
  if (database.prepare("PRAGMA auto_vacuum").get().auto_vacuum === 0) {
    database.exec("PRAGMA auto_vacuum = INCREMENTAL");
  }
  database.prepare("VACUUM INTO ?").run(workerData.snapshotPath);
} finally {
  database.close();
}
