# T3 Connect Relay

The [relay](../../docs/internals/06_t3-connect.md) brokers access and delivers notifications.
Regular API and WebSocket traffic goes through the tunnel to the host. Check the
[authorization boundaries](../../docs/internals/04_environment-auth.md) before changing
credentials. Change the [database schema](src/persistence/schema.ts) and migrations together.

## Working Locally

After `vp i` at the repository root, run `vp test run` in `infra/relay` or focus on one story:

```sh
vp test run stories/AuthAndLinking.story.ts
```

Story suites (`stories/*.story.ts`) boot the real relay runtime (`src/runtime.ts`) via
`testkit/story/Story.ts` against migrated in-memory Postgres (`PGlite`) and real SQLite
`HookInboxStore`, faking only external boundaries (`IdentityProvider`, Cloudflare,
APNs/FCM/T3 Chat HTTP).

Use your own user, never the one the deploy workflow uses: a tunnel your run leaves behind counts
against that user's limit and can block deploys. Local runs all link the same environment, so run one
at a time per user and stage.

## Deployment

The relay deploys with the Alchemy CLI (`vp run --filter t3code-relay deploy` is `alchemy deploy`
in this directory):

```sh
vp run --filter t3code-relay deploy
```

The stack provisions the Cloudflare Worker and queues, managed environment endpoints, a Cloudflare
Hyperdrive into the configured Postgres database, and relay tracing resources. Copy
[`infra/relay/.env.example`](./.env.example) to `infra/relay/.env` and fill in the deployment-specific
values before deploying. Alchemy loads that file from the relay directory. Runtime secrets include
Clerk, APNs, and optional FCM credentials. Set `APNS_ENABLED=false` for an Android-only development deployment without Apple credentials. Production adopts the configured API and tunnel DNS zones
as retained Cloudflare resources. Personal stages reference the production-owned zones.

### Database (Neon, not PlanetScale)

The `prod` Alchemy stage owns the retained database and is the shared hosted relay for stable and
nightly clients. Every other stage references that same database rather than provisioning an isolated
branch — with Neon you supply a single `DATABASE_URL` in `infra/relay/.env` (a pooled or direct
standard Postgres string) and the relay points a Cloudflare Hyperdrive at its origin, so the Worker
talks to Neon through the edge instead of the public internet:

```sh
vp run --filter t3code-relay deploy -- --stage prod
vp run --filter t3code-relay deploy -- --env-file .env.local
```

**Run migrations out-of-band.** Alchemy no longer applies `./migrations/postgres` for you (that was
PlanetScale provider behavior). Apply them against the same `DATABASE_URL` once, before or right after
the first deploy, using drizzle-kit from the relay directory:

```sh
drizzle-kit migrate --dialect=postgres --url="$DATABASE_URL" --out=./migrations/postgres
```

`DATABASE_URL` belongs in the deploy environment (or `infra/relay/.env`), not in the repository.
Keep schema changes in `src/persistence/schema.ts` together with generated migrations as before.

### Optional APNs

Apple push credentials (`APNS_ENVIRONMENT`, `APNS_TEAM_ID`, `APNS_KEY_ID`, `APNS_BUNDLE_ID`,
`APNS_PRIVATE_KEY`) are optional. When any of them is absent the relay still deploys and links
then serves remote connections; only iOS mobile push notifications and Live Activities are disabled.
The worker logs `Neither APNs nor FCM configured; mobile notifications and Live Activities disabled`
when both providers are absent, and skips only the disabled provider's queue when one is configured.

### Optional FCM

Firebase Cloud Messaging credentials (`FCM_PROJECT_ID`, `FCM_CLIENT_EMAIL`, `FCM_PRIVATE_KEY`) are
optional and mirror APNs: when any of them is absent, Android mobile push notifications are disabled
while the relay still deploys normally. Get the values from the Firebase console under Project
settings -> Service accounts -> Generate new private key; use the `project_id`, `client_email`, and
`private_key` fields from the downloaded JSON.

Alchemy defaults personal deployments to the `dev_$USER` stage. Relay custom domains apply the same
DNS-safe sanitization as Alchemy physical resource names, so `prod` uses
`relay.<RELAY_API_ZONE_NAME>` and `dev_julius` uses
`relay-dev-julius.<RELAY_API_ZONE_NAME>`. Managed environment endpoints are provisioned below
`RELAY_TUNNEL_ZONE_NAME`, which may be a different Cloudflare zone. Production tunnel hostnames use
`prod-<digest>.<RELAY_TUNNEL_ZONE_NAME>`; personal stages use
`<stage>-<digest>.<RELAY_TUNNEL_ZONE_NAME>`. `RELAY_DOMAIN` remains available as an explicit API
domain override.

The stack's `PublishClientConfig` action ([`src/clientConfig.ts`](./src/clientConfig.ts)) writes the
deployed relay URL and tracing configuration into the repository-root `.env`, so subsequent source
builds point at the relay that was just deployed without copying values manually. It runs only when
one of those outputs changed, and `T3CODE_RELAY_CLIENT_CONFIG_ENV` redirects it to another file.

### Deployment CI

The relay is versioned separately from client releases. `.github/workflows/deploy-relay.yml` plans
the `prod` stage on every push to `main`; when Alchemy detects changes (or `force` is set on
`workflow_dispatch`), it deploys the persistent `staging` stage (using the un-gated `relay-staging`
GitHub environment) and runs `test:live` against it before deploying `prod`. Stable and nightly
release builds both resolve their static public config from the `production` GitHub environment.
Labeling a same-repository PR `relay:preview` deploys a `pr-<number>` stage, verifies it with
`test:live`, and the cleanup workflow tears it down; see
[`relay-preview.yml`](../../.github/workflows/relay-preview.yml). Developers can deploy personal
non-production stages locally with any stage name other than `prod`.

The repository must define these Actions variables shared by relay deployments:

- `CLOUDFLARE_ACCOUNT_ID`
- `PLANETSCALE_ORGANIZATION`
- `AXIOM_ORG_ID`

The repository must define these Actions secrets shared by relay deployments:

- `CLOUDFLARE_API_TOKEN`
- `AXIOM_TOKEN`

The relay `DATABASE_URL` is supplied per-deploy (from `infra/relay/.env` or the deploy environment); it
is a Postgres connection string and should not be committed. `APNS_*` and `FCM_*` are optional (see above).

The `production` GitHub environment must define these Actions variables:

- `RELAY_API_ZONE_NAME`
- `RELAY_TUNNEL_ZONE_NAME`
- `RELAY_DOMAIN` if overriding the derived production relay domain
- `RELAY_ALERT_NOTIFIER_ID`, the Axiom notifier that relay alerts page. Without it the deployment
  creates no monitors or health dashboard. See
  [Relay alerts](../../docs/operations/05_relay-observability.md#alerts).
- `RELAY_WARNING_NOTIFIER_ID`, optional, the Axiom notifier for relay warnings
- `CLERK_PUBLISHABLE_KEY`
- `CLERK_JWT_AUDIENCE`
- `CLERK_JWT_TEMPLATE`
- `APNS_ENVIRONMENT`
- `APNS_TEAM_ID`
- `APNS_KEY_ID`
- `APNS_BUNDLE_ID`
- `FCM_PROJECT_ID`
- `FCM_CLIENT_EMAIL`

The `production` GitHub environment must define these Actions secrets:

- `CLERK_SECRET_KEY`
- `APNS_PRIVATE_KEY`
- `FCM_SERVICE_ACCOUNT` or `FCM_PRIVATE_KEY` (with `FCM_PROJECT_ID` and `FCM_CLIENT_EMAIL`) when Android push is enabled
- `T3CHAT_LINK_SECRET`, optional, shared with T3 Chat's `T3CODE_LINK_SECRET`. Without it the
  T3 Chat account link is off. Local and preview stages can set `T3CHAT_URL` to point
  at another T3 Chat deployment; production uses `https://t3.chat`.

The account-scoped repository credentials are consumed by Alchemy while provisioning relay stages; they
are not bound into the relay Worker. The production deployment uses an Axiom personal access token,
so `AXIOM_ORG_ID` must accompany `AXIOM_TOKEN`. The release workflow reads the production relay's
derived public URL and Clerk publishable key from the same environment for downstream desktop, CLI,
and hosted web builds.

See:

- [T3 Connect setup](../../docs/operations/02_connect-setup.md) for Clerk keys, JWT templates, and sign-up restrictions.
- [Relay Observability](../../docs/operations/05_relay-observability.md) for deployment tracing and diagnostics.
- [T3 Connect architecture](../../docs/internals/06_t3-connect.md) for environment linking and trust boundaries.
