import { createClerkBridge } from "@clerk/electron";
import * as NodeURL from "node:url";
import { storage } from "@clerk/electron/storage";
import * as Context from "effect/Context";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as Layer from "effect/Layer";
import * as Option from "effect/Option";
import * as Path from "effect/Path";
import * as Ref from "effect/Ref";
import * as Schema from "effect/Schema";
import * as Scope from "effect/Scope";
import * as Electron from "electron";
import { msg } from "gt-i18n";

import { codexAuthDeliveryUrl, readCodexAuthHandoff } from "@t3tools/shared/codexAuthHandoff";
import { receiveCodexAuthCallback, CodexAuthCallbackError } from "./CodexAuthCallback.ts";
import * as ElectronDialog from "../electron/ElectronDialog.ts";
import * as ElectronShell from "../electron/ElectronShell.ts";
import { m } from "../i18n/messages.ts";
import { providerAuthReturnUrl } from "@t3tools/shared/providerAuthReturnUrl";
import { promptLinkAppPath } from "@t3tools/shared/promptLinks";
import { readPairingAppLink } from "@t3tools/shared/remote";
import * as HostProcess from "@t3tools/shared/HostProcess";
import { isExecutableFileWithNode } from "@t3tools/shared/shell";
import { clerkFrontendApiHostnameFromPublishableKey } from "@t3tools/shared/relayAuth";
import * as ElectronApp from "../electron/ElectronApp.ts";
import * as ElectronProtocol from "../electron/ElectronProtocol.ts";
import * as ElectronWindow from "../electron/ElectronWindow.ts";
import * as DesktopUserData from "./DesktopUserData.ts";
import * as DesktopEnvironment from "./DesktopEnvironment.ts";
import * as DesktopPreReadyPlatform from "./DesktopPreReadyPlatform.ts";
import * as DesktopState from "./DesktopState.ts";
import * as DesktopWebLinks from "./DesktopWebLinks.ts";

declare const __T3CODE_BUILD_CLERK_PUBLISHABLE_KEY__: string | undefined;

export class DesktopClerkBridgeInitializationError extends Schema.TaggedError<DesktopClerkBridgeInitializationError>()(
  "DesktopClerkBridgeInitializationError",
  {
    stateDir: Schema.String,
    isDevelopment: Schema.Boolean,
    cause: Schema.Defect(),
  },
) {
  override get message(): string {
    return `Failed to initialize the desktop Clerk bridge for state directory "${this.stateDir}" (development: ${this.isDevelopment}).`;
  }
}

export class DesktopClerkBridgeCleanupError extends Schema.TaggedError<DesktopClerkBridgeCleanupError>()(
  "DesktopClerkBridgeCleanupError",
  {
    stateDir: Schema.String,
    isDevelopment: Schema.Boolean,
    cause: Schema.Defect(),
  },
) {
  override get message(): string {
    return `Failed to clean up the desktop Clerk bridge for state directory "${this.stateDir}" (development: ${this.isDevelopment}).`;
  }
}

export class DesktopClerk extends Context.Service<
  DesktopClerk,
  {
    readonly configure: (options?: {
      readonly relaunch?: (
        reason: string,
        execPath: string,
        reportFailure: Effect.Effect<void>,
      ) => Effect.Effect<void>;
      readonly awaitLanguageReady?: Effect.Effect<void>;
    }) => Effect.Effect<
      void,
      never,
      | ElectronApp.ElectronApp
      | ElectronDialog.ElectronDialog
      | ElectronWindow.ElectronWindow
      | DesktopState.DesktopState
      | DesktopWebLinks.DesktopWebLinks
      | Scope.Scope
    >;
  }
>()("@t3tools/desktop/app/DesktopClerk") {}

export function resolveDesktopClerkFrontendApiHostname(
  publishableKey: string | undefined,
): string | undefined {
  const normalizedKey = publishableKey?.trim();
  if (!normalizedKey) return undefined;

  try {
    return clerkFrontendApiHostnameFromPublishableKey(normalizedKey);
  } catch {
    return undefined;
  }
}

export const desktopClerkFrontendApiHostname = resolveDesktopClerkFrontendApiHostname(
  typeof __T3CODE_BUILD_CLERK_PUBLISHABLE_KEY__ === "undefined"
    ? undefined
    : __T3CODE_BUILD_CLERK_PUBLISHABLE_KEY__,
);

const decodeLaunchInstanceMetadata = Schema.decodeUnknownOption(
  Schema.Struct({
    stageLabel: Schema.Literals(["Dev", "Beta", "Nightly"]),
    execPath: Schema.String,
  }),
);

const CLERK_TOKENS_FILE = "clerk-tokens.json";
const CLERK_INSTANCE_FILE = "clerk-instance.json";
const ClerkInstanceFile = Schema.Struct({
  publishableKey: Schema.String,
});
const decodeClerkInstanceFile = Schema.decodeUnknownEffect(
  Schema.fromJsonString(ClerkInstanceFile),
);
const encodeClerkInstanceFile = Schema.encodeEffect(Schema.fromJsonString(ClerkInstanceFile));

const readStoredPublishableKey = Effect.fn("desktop.clerk.readStoredPublishableKey")(function* (
  instancePath: string,
) {
  const fileSystem = yield* FileSystem.FileSystem;
  if (!(yield* fileSystem.exists(instancePath))) {
    return null;
  }
  const raw = yield* fileSystem.readFileString(instancePath);
  const parsed = yield* decodeClerkInstanceFile(raw).pipe(Effect.option);
  if (Option.isNone(parsed)) {
    return null;
  }
  return parsed.value.publishableKey.trim() || null;
});

export const discardIncompatibleClerkTokens = Effect.fn("desktop.clerk.discardIncompatibleTokens")(
  function* (input: { readonly stateDir: string; readonly publishableKey: string | undefined }) {
    const publishableKey = input.publishableKey?.trim() ?? "";
    if (!publishableKey) {
      return;
    }

    const fileSystem = yield* FileSystem.FileSystem;
    const path = yield* Path.Path;
    // Tokens live in the private `clerk` directory; older installs kept them beside it.
    const tokenPaths = [
      path.join(input.stateDir, "clerk", CLERK_TOKENS_FILE),
      path.join(input.stateDir, CLERK_TOKENS_FILE),
    ];
    const instancePath = path.join(input.stateDir, CLERK_INSTANCE_FILE);
    const storedKey = yield* readStoredPublishableKey(instancePath);
    if (storedKey === publishableKey) {
      return;
    }

    for (const tokensPath of tokenPaths) {
      if (!(yield* fileSystem.exists(tokensPath))) continue;
      yield* fileSystem.remove(tokensPath, { force: true });
      yield* Effect.log("Discarded Clerk tokens from a different Clerk instance").pipe(
        Effect.annotateLogs({ stateDir: input.stateDir }),
      );
    }

    yield* fileSystem.writeFileString(
      instancePath,
      yield* encodeClerkInstanceFile({ publishableKey }),
    );
  },
);

export function clerkSatelliteHttpsOriginFromFrontendApiHostname(
  hostname: string | undefined,
): string | undefined {
  const satellite = hostname?.replace(/^clerk\./, "");
  if (!satellite || satellite === hostname) {
    return undefined;
  }
  return `https://${satellite}`;
}

export function rewriteCustomSchemeOriginHeader(
  requestHeaders: Record<string, string>,
  allowedHttpsOrigin: string,
): Record<string, string> {
  const originKey = Object.keys(requestHeaders).find((key) => key.toLowerCase() === "origin");
  if (originKey === undefined) {
    return requestHeaders;
  }
  const origin = requestHeaders[originKey];
  if (origin === undefined || origin.startsWith("http://") || origin.startsWith("https://")) {
    return requestHeaders;
  }
  const authorizationKey = Object.keys(requestHeaders).find(
    (key) => key.toLowerCase() === "authorization",
  );
  if (authorizationKey !== undefined && requestHeaders[authorizationKey]) {
    const next = { ...requestHeaders };
    delete next[originKey];
    return next;
  }
  return { ...requestHeaders, [originKey]: allowedHttpsOrigin };
}

export function rewriteClerkCorsOrigin(
  responseHeaders: Record<string, string[]>,
  rendererOrigin: string,
): Record<string, string[]> {
  const next = { ...responseHeaders };
  const existingKey = Object.keys(next).find(
    (key) => key.toLowerCase() === "access-control-allow-origin",
  );
  if (existingKey !== undefined) {
    delete next[existingKey];
  }
  next["Access-Control-Allow-Origin"] = [rendererOrigin];
  return next;
}

function installClerkDesktopOriginFilter(
  session: Electron.Session,
  clerkFrontendApiHostname: string | undefined,
) {
  const allowedHttpsOrigin =
    clerkSatelliteHttpsOriginFromFrontendApiHostname(clerkFrontendApiHostname);
  if (!clerkFrontendApiHostname || !allowedHttpsOrigin) {
    return;
  }

  const urls = [`https://${clerkFrontendApiHostname}/*`];
  const rewrittenOrigins = new Map<number, string>();

  session.webRequest.onBeforeSendHeaders({ urls }, (details, callback) => {
    const originKey = Object.keys(details.requestHeaders).find(
      (key) => key.toLowerCase() === "origin",
    );
    const origin = originKey === undefined ? undefined : details.requestHeaders[originKey];
    if (origin !== undefined && !origin.startsWith("http://") && !origin.startsWith("https://")) {
      rewrittenOrigins.set(details.id, origin);
    }
    callback({
      requestHeaders: rewriteCustomSchemeOriginHeader(details.requestHeaders, allowedHttpsOrigin),
    });
  });

  session.webRequest.onHeadersReceived({ urls }, (details, callback) => {
    const rendererOrigin = rewrittenOrigins.get(details.id);
    rewrittenOrigins.delete(details.id);
    if (rendererOrigin === undefined || details.responseHeaders === undefined) {
      callback({});
      return;
    }
    callback({
      responseHeaders: rewriteClerkCorsOrigin(details.responseHeaders, rendererOrigin),
    });
  });
}

export function createDesktopClerkBridge(tokenDirectory: string, isDevelopment: boolean) {
  // main.ts registers scheme privileges before `ready`. Clerk re-registers the
  // scheme when `renderer` is passed, after `ready`, which throws and kills
  // startup, so suppress the duplicate.
  const protocol = (
    Electron as unknown as {
      protocol?: {
        registerSchemesAsPrivileged: (...args: ReadonlyArray<unknown>) => unknown;
      };
    }
  ).protocol;
  if (typeof protocol?.registerSchemesAsPrivileged !== "function") {
    return createClerkBridge({
      storage: storage({ path: tokenDirectory }),
      manageSingleInstanceLock: false,
      passkeys: true,
      renderer: {
        scheme: ElectronProtocol.getDesktopScheme(isDevelopment),
        host: ElectronProtocol.DESKTOP_HOST,
      },
    });
  }
  const originalRegisterSchemesAsPrivileged = protocol.registerSchemesAsPrivileged;
  protocol.registerSchemesAsPrivileged = () => undefined;
  try {
    return createClerkBridge({
      storage: storage({ path: tokenDirectory }),
      manageSingleInstanceLock: false,
      passkeys: true,
      renderer: {
        scheme: ElectronProtocol.getDesktopScheme(isDevelopment),
        host: ElectronProtocol.DESKTOP_HOST,
      },
    });
  } finally {
    protocol.registerSchemesAsPrivileged = originalRegisterSchemesAsPrivileged;
  }
}

// Matches devSupervisedLaunchFlag in apps/desktop/scripts/dev-electron.mjs.
const DEV_SUPERVISED_LAUNCH_FLAG = "--t3code-dev-supervised";

/** @public */
export const make = Effect.gen(function* () {
  const environment = yield* DesktopEnvironment.DesktopEnvironment;
  const electronApp = yield* ElectronApp.ElectronApp;
  const shell = yield* ElectronShell.ElectronShell;
  const path = yield* Path.Path;
  const preReady = yield* DesktopPreReadyPlatform.DesktopPreReadyElectronOptions;
  yield* discardIncompatibleClerkTokens({
    stateDir: environment.stateDir,
    publishableKey:
      typeof __T3CODE_BUILD_CLERK_PUBLISHABLE_KEY__ === "undefined"
        ? undefined
        : __T3CODE_BUILD_CLERK_PUBLISHABLE_KEY__,
  }).pipe(
    Effect.catch((error) =>
      Effect.logWarning("Could not reconcile Clerk token instance").pipe(
        Effect.annotateLogs({ error: String(error) }),
      ),
    ),
  );

  // The single-instance lock is profile-scoped, so resolve the S5 profile first.
  const userDataPath = yield* DesktopUserData.resolveUserDataPath(environment);
  yield* electronApp.setPath("userData", userDataPath);
  yield* Effect.try({
    try: () =>
      installClerkDesktopOriginFilter(
        Electron.session.defaultSession,
        desktopClerkFrontendApiHostname,
      ),
    catch: () => undefined,
  }).pipe(Effect.ignore);

  const env = yield* HostProcess.Environment;
  const execPath =
    (environment.platform === "linux" ? env.APPIMAGE?.trim() : undefined) ||
    (yield* HostProcess.ExecutablePath);
  const { baseName, stageLabel } = environment.branding;
  // Clerk skips the profile lock on macOS. Interrupt before runtime construction because quit is asynchronous.
  if (!(yield* electronApp.requestSingleInstanceLock({ stageLabel, execPath }))) {
    yield* preReady.completeForwardedLaunch;
    yield* electronApp.quit;
    return yield* Effect.interrupt;
  }
  yield* DesktopPreReadyPlatform.configureAfterSingleInstanceLock();
  // Chromium opens these caches at the first event-loop turn, before ready.
  yield* DesktopUserData.clearStaleGpuCaches({
    userDataPath,
    electronVersion: process.versions.electron,
  });

  const pendingSecondInstances: Array<readonly [readonly string[], unknown]> = [];
  let handleSecondInstance = (argv: readonly string[], additionalData?: unknown) => {
    pendingSecondInstances.push([argv, additionalData]);
  };
  yield* electronApp.on(
    "second-instance",
    (_event: unknown, argv: readonly string[], _cwd?: string, additionalData?: unknown) => {
      handleSecondInstance(argv, additionalData);
    },
  );
  // macOS hands a launch link to open-url, which can fire before configure runs.
  const pendingOpenUrls: Array<string> = [];
  let handleOpenUrl = (url: string) => {
    pendingOpenUrls.push(url);
    return true;
  };
  yield* electronApp.on("open-url", (event: { preventDefault: () => void }, url: string) => {
    if (handleOpenUrl(url)) event.preventDefault();
  });
  // open-file can too, and a remote managed policy can hold configure back for seconds.
  const pendingOpenFiles: Array<string> = [];
  let handleOpenFile = (file: string): void => {
    pendingOpenFiles.push(file);
  };
  yield* electronApp.on("open-file", (event: { preventDefault: () => void }, file: string) => {
    if (!DesktopWebLinks.isWebPageFile(file)) return;
    event.preventDefault();
    handleOpenFile(file);
  });

  yield* Effect.acquireRelease(
    Effect.try({
      try: () =>
        createDesktopClerkBridge(
          path.resolve(environment.stateDir, "clerk"),
          environment.isDevelopment,
        ),
      catch: (cause) =>
        new DesktopClerkBridgeInitializationError({
          stateDir: environment.stateDir,
          isDevelopment: environment.isDevelopment,
          cause,
        }),
    }),
    (bridge) =>
      Effect.try({
        try: () => bridge.cleanup(),
        catch: (cause) =>
          new DesktopClerkBridgeCleanupError({
            stateDir: environment.stateDir,
            isDevelopment: environment.isDevelopment,
            cause,
          }),
      }).pipe(Effect.orDie),
  );

  return DesktopClerk.of({
    configure: Effect.fn("desktop.clerk.configure")(function* (options) {
      const electronApp = yield* ElectronApp.ElectronApp;
      const electronDialog = yield* ElectronDialog.ElectronDialog;
      const electronWindow = yield* ElectronWindow.ElectronWindow;
      const webLinks = yield* DesktopWebLinks.DesktopWebLinks;
      const { quitClosedWindows } = yield* DesktopState.DesktopState;
      const context = yield* Effect.context<ElectronWindow.ElectronWindow>();
      const runPromise = Effect.runPromiseWith(context);
      let channelSwitchPromptOpen = false;

      const promptChannelSwitch = (additionalData: unknown) => {
        const incoming = decodeLaunchInstanceMetadata(additionalData);
        if (
          Option.isNone(incoming) ||
          incoming.value.stageLabel === stageLabel ||
          !path.isAbsolute(incoming.value.execPath)
        )
          return false;
        if (channelSwitchPromptOpen) return true;
        channelSwitchPromptOpen = true;
        const requestedApp = `${baseName} (${incoming.value.stageLabel})`;
        const runningApp = environment.displayName;
        const targetExecPath = incoming.value.execPath;
        let switching = false;
        void runPromise(
          Effect.gen(function* () {
            yield* electronApp.whenReady;
            if (options?.awaitLanguageReady) yield* options.awaitLanguageReady;
            const mainWindow = yield* electronWindow.currentMainOrFirst;
            if (Option.isSome(mainWindow)) yield* electronWindow.reveal(mainWindow.value);
            const { response } = yield* electronDialog.showMessageBox(
              {
                type: "question",
                message: m(msg`Switch to ${{ requestedApp }}?`),
                detail: m(
                  msg`Switching will close ${{ runningApp }}. Commands in local terminals will stop, and running agents may be interrupted.`,
                ),
                buttons: [m(msg`Switch to ${{ requestedApp }}`), m(msg("Cancel"))],
                defaultId: 1,
                cancelId: 1,
              },
              Option.getOrUndefined(mainWindow),
            );
            if (response !== 0 || !options?.relaunch) return;
            const cannotSwitch = m(msg`Can't switch to ${{ requestedApp }}`);
            if (!(yield* Effect.promise(() => isExecutableFileWithNode(targetExecPath)))) {
              return yield* electronDialog.showErrorBox(
                cannotSwitch,
                m(msg("Check that the app is still installed and you have permission to open it.")),
              );
            }
            switching = true;
            yield* options.relaunch(
              `switch channel to ${requestedApp}`,
              targetExecPath,
              electronDialog.showErrorBox(
                cannotSwitch,
                m(
                  msg`${{ runningApp }} will close after this message. Open ${{ requestedApp }} yourself to continue.`,
                ),
              ),
            );
          }).pipe(
            Effect.catchCause((cause) =>
              Effect.logWarning("Could not prompt to switch desktop channel", cause),
            ),
            Effect.ensuring(
              Effect.sync(() => {
                if (!switching) channelSwitchPromptOpen = false;
              }),
            ),
          ),
        );
        return true;
      };

      const startProviderAuthHandoff = (value: string | undefined) => {
        if (!value) return false;
        const request = readCodexAuthHandoff(value, environment.isDevelopment);
        if (!request) return false;
        void runPromise(
          Effect.gen(function* () {
            yield* electronApp.whenReady;
            yield* Effect.tryPromise({
              try: (signal) =>
                receiveCodexAuthCallback(
                  request.authorizationUrl,
                  (url) => runPromise(shell.openExternal(url)),
                  (callbackUrl) => codexAuthDeliveryUrl(request, callbackUrl),
                  signal,
                ),
              catch: () =>
                new CodexAuthCallbackError({
                  detail:
                    "Could not receive hosted web ChatGPT sign-in. Retry or use the redirect URL in the web app.",
                }),
            });
          }).pipe(
            Effect.catch(() => Effect.logWarning("Could not complete ChatGPT desktop handoff.")),
          ),
        );
        return true;
      };
      const resumeProviderAuth = (value: string | undefined) => {
        const destination = providerAuthReturnUrl(value);
        const expectedOrigin = `${ElectronProtocol.getDesktopScheme(environment.isDevelopment)}://app`;
        if (!destination?.startsWith(`${expectedOrigin}/`)) return false;
        void runPromise(
          Effect.gen(function* () {
            const mainWindow = yield* electronWindow.currentMainOrFirst;
            if (Option.isNone(mainWindow)) return;
            yield* Effect.promise(() => mainWindow.value.loadURL(destination));
            yield* electronWindow.reveal(mainWindow.value);
          }).pipe(
            Effect.catchCause((cause) =>
              Effect.logWarning("Could not return to provider setup", cause),
            ),
          ),
        );
        return true;
      };
      const openAppLink = (value: string | undefined) => {
        if (!value || (promptLinkAppPath(value) === null && readPairingAppLink(value) === null))
          return false;
        void runPromise(webLinks.receive(value));
        return true;
      };
      const args = yield* HostProcess.Arguments;
      args.some((value) => startProviderAuthHandoff(value) || openAppLink(value));
      const openWebLink = (url: string) => {
        if (!DesktopWebLinks.isWebLink(url)) return false;
        void runPromise(webLinks.receive(url));
        return true;
      };
      handleOpenUrl = (url) =>
        startProviderAuthHandoff(url) ||
        resumeProviderAuth(url) ||
        openWebLink(url) ||
        openAppLink(url);
      for (const url of pendingOpenUrls.splice(0)) handleOpenUrl(url);
      handleOpenFile = (file) => {
        void runPromise(webLinks.receive(NodeURL.pathToFileURL(file).href));
      };
      for (const file of pendingOpenFiles.splice(0)) handleOpenFile(file);
      const appSchemePrefix = `${ElectronProtocol.getDesktopScheme(environment.isDevelopment)}://`;
      let relaunchAfterQuit = false;
      handleSecondInstance = (argv, additionalData) => {
        // dev-electron.mjs tags its launches. One that lost the single-instance lock to a
        // window still running must not pull that window forward.
        if (argv?.includes(DEV_SUPERVISED_LAUNCH_FLAG)) return;
        // Quit has closed every window but still holds the lock, so this launch already quit.
        // Electron starts it again once this process exits.
        if (Ref.getUnsafe(quitClosedWindows)) {
          if (relaunchAfterQuit) return;
          relaunchAfterQuit = true;
          const incoming = decodeLaunchInstanceMetadata(additionalData);
          void runPromise(
            electronApp.relaunch({
              execPath:
                Option.isSome(incoming) && path.isAbsolute(incoming.value.execPath)
                  ? incoming.value.execPath
                  : execPath,
              args: argv?.slice(1) ?? [],
            }),
          );
          return;
        }
        if (
          argv?.some(
            (value) =>
              startProviderAuthHandoff(value) || resumeProviderAuth(value) || openAppLink(value),
          )
        )
          return;
        // Clerk handles its own app-scheme OAuth callbacks; never treat them as a channel switch.
        const hasAppSchemeUrl = argv?.some((value) =>
          value.toLowerCase().startsWith(appSchemePrefix),
        );
        if (!hasAppSchemeUrl && promptChannelSwitch(additionalData)) return;
        void runPromise(
          Effect.gen(function* () {
            const mainWindow = yield* electronWindow.currentMainOrFirst;
            if (Option.isSome(mainWindow)) yield* electronWindow.reveal(mainWindow.value);
          }),
        );
      };
      for (const [argv, additionalData] of pendingSecondInstances.splice(0)) {
        handleSecondInstance(argv, additionalData);
      }
    }),
  });
});

export const layer = Layer.effect(DesktopClerk, make);
