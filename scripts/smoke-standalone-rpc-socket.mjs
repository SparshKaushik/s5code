// Starts a standalone server binary and proves an authenticated client can use the RPC socket.
// Usage: node scripts/smoke-standalone-rpc-socket.mjs <server-binary>
import * as NodeAssert from "node:assert/strict";
import * as NodeChildProcess from "node:child_process";
import * as NodeFSP from "node:fs/promises";
import * as NodeNet from "node:net";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

const binary = process.argv[2];
NodeAssert.ok(binary, "Pass the server binary path.");

const home = await NodeFSP.mkdtemp(
  NodePath.join(process.env.RUNNER_TEMP ?? NodeOS.tmpdir(), "s5code-rpc-socket-smoke-"),
);
const env = {
  ...process.env,
  HOME: home,
  XDG_CONFIG_HOME: NodePath.join(home, ".config"),
  XDG_CACHE_HOME: NodePath.join(home, ".cache"),
};
const listener = NodeNet.createServer();
await new Promise((resolve) => listener.listen(0, "127.0.0.1", resolve));
const { port } = listener.address();
await new Promise((resolve, reject) =>
  listener.close((error) => (error ? reject(error) : resolve())),
);

const child = NodeChildProcess.spawn(
  binary,
  ["serve", "--host", "127.0.0.1", "--port", String(port), "--base-dir", home, "--no-browser"],
  { cwd: home, env, stdio: ["ignore", "pipe", "pipe"] },
);
const exited = new Promise((resolve) => child.once("close", resolve));
let diagnostics = "";
let output = "";
child.stderr.setEncoding("utf8");
child.stderr.on("data", (data) => {
  diagnostics = (diagnostics + data).slice(-10_000);
});
const logs = () => `\nstderr: ${diagnostics}\nstdout: ${output}`;

let deadline;
try {
  await new Promise((resolve, reject) => {
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (data) => {
      output = (output + data).slice(-10_000);
      if (output.includes("T3 Code server is ready.")) resolve();
    });
    child.once("error", reject);
    child.once("exit", (code, signal) =>
      reject(new Error(`Server exited before readiness (${code ?? signal}):${logs()}`)),
    );
    deadline = setTimeout(() => reject(new Error(`Server did not become ready:${logs()}`)), 60_000);
  });
  clearTimeout(deadline);

  const token = NodeChildProcess.execFileSync(
    binary,
    ["auth", "session", "issue", "--base-dir", home, "--token-only"],
    { cwd: home, env, encoding: "utf8" },
  ).trim();
  const ticketResponse = await fetch(`http://127.0.0.1:${port}/api/auth/websocket-ticket`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}` },
    signal: AbortSignal.timeout(10_000),
  });
  NodeAssert.equal(ticketResponse.status, 200, await ticketResponse.clone().text());
  const { ticket } = await ticketResponse.json();
  const descriptor = await fetch(`http://127.0.0.1:${port}/.well-known/t3/environment`, {
    signal: AbortSignal.timeout(10_000),
  }).then((response) => response.json());
  const query = new URLSearchParams({
    wsTicket: ticket,
    orchestrationProtocol: String(descriptor.orchestrationProtocolVersion),
  });

  // Upgrade, then one RPC round trip: the server answers a Ping with a Pong frame.
  const socket = new WebSocket(`ws://127.0.0.1:${port}/ws?${query}`);
  try {
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`No RPC Pong over /ws:${logs()}`)), 15_000);
      socket.addEventListener("error", () => {
        clearTimeout(timer);
        reject(new Error(`The /ws RPC upgrade failed:${logs()}`));
      });
      socket.addEventListener("open", () => socket.send(JSON.stringify({ _tag: "Ping" })));
      socket.addEventListener("message", (event) => {
        if (String(event.data).includes('"_tag":"Pong"')) {
          clearTimeout(timer);
          resolve();
        }
      });
    });
  } finally {
    socket.close();
  }
  console.log(
    "Standalone server accepted an authenticated /ws RPC connection and answered a Ping.",
  );
} finally {
  clearTimeout(deadline);
  if (child.exitCode === null && child.signalCode === null) child.kill("SIGTERM");
  await exited;
  await NodeFSP.rm(home, { recursive: true, force: true });
}
