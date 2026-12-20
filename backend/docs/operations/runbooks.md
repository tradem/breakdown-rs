# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4-flash (opencode-go)
# Co-authored-by: omen-alpha (opencode-go)
# Co-authored-by: deepseek-v4.1-flash (opencode-go)

# Breakdown RS operations runbooks

> **Releasing a crate or the `api` image?** See
> [release-runbook.md](release-runbook.md) — per-crate semver flow, `api-v*`
> image tags, the 8-week API deprecation window, and the read-model
> additivity rule (ADR-020 / ADR-021).
>
> **Provisioning or patching the VPS host?** See
> [host-hardening.md](host-hardening.md) — LUKS2 at-rest encryption (ADR-023),
> nftables/sshd/auditd baseline, Docker daemon hardening and the manual
> patching SLA (ADR-026, issue #158).

Runtime tiers (ADR-015 / ADR-016 / ADR-025 / ADR-024):

| Tier           | Image                                  | Port      | Role                                            | Volume               |
|----------------|----------------------------------------|-----------|-------------------------------------------------|----------------------|
| Postgres       | `postgres:16-alpine`                   | 5432      | CQRS read-model projections (native TLS)        | `postgres_data`      |
| SierraDB       | `tqwewe/sierradb:0.3.1`                | 9090      | RESP3 event store (write model), internal-only  | `sierradb_data`      |
| stunnel        | `dweomer/stunnel` (digest-pinned)      | 9091      | TLS sidecar fronting SierraDB (ADR-024)         | —                    |
| step-ca        | `smallstep/step-ca:0.28.4` (digest)    | 9000      | Internal CA, short-TTL certs (ADR-024)          | `step_ca_data`       |
| tls-provision  | `smallstep/step-ca:0.28.4` (digest)    | —         | Cert provision loop for the internal mesh       | `tls_data` (shared)  |
| Garage         | `dxflrs/garage:v1.0.1`                 | 3900      | S3 photo storage, internal-only (TLS via Caddy) | `garage_data`        |
| Caddy          | `caddy:2.9.1-alpine` (digest)          | 80 / 443  | HTTPS edge / ACME (ADR-025) + internal :9443    | `caddy_data`         |
| Vault          | `hashicorp/vault:1.20.4` (digest)      | 8200      | Internal Transit + KV-v2 credential vault       | `vault_data`         |
| Vault bootstrap | same Vault image (one-shot)             | —         | Unseal + engines + least-privilege app token    | `vault_unseal`, `vault_app_token` |

Runtime compose files:

- `backend/docker-compose.dev.yml` — minimal dev surface (no `api` service).
- `backend/docker-compose.prod.yml` — production (digest-pinned images,
  loopback-only Postgres publish per [host-hardening.md](host-hardening.md),
  adds the `api` service, restart
  policies, OTEL env, `depends_on` health gating, the `caddy` HTTPS edge, and
  the internal TLS mesh: `step-ca` + `tls-provision` + `stunnel` sidecar,
  ADR-024).
- `backend/docker-compose.caddy.yml` — dev-only HTTPS edge overlay (ADR-025);
  pairs with `backend/Caddyfile.dev` (prod edge: `backend/Caddyfile`).
- `backend/docker-compose.idp.yml` — dev-only OIDC overlay (ADR-010).

## 0. In-transit TLS (ADR-024 / issue #156)

Every DB / event-store / object-store link is TLS-encrypted and pinned to the
internal `step-ca` root:

| Link                | Mechanism                                                                                 |
|---------------------|-------------------------------------------------------------------------------------------|
| API ↔ Postgres      | native TLS (`ssl=on`), `sslmode=verify-full` + `sslrootcert=/certs/root_ca.crt`           |
| migrator ↔ Postgres | same URL params on `MIGRATOR_DATABASE_URL` (validated at startup)                          |
| API ↔ SierraDB      | `rediss://stunnel:9091` — stunnel sidecar terminates TLS, plaintext RESP3 only to SierraDB |
| API ↔ Garage (S3)   | `https://caddy:9443` — Caddy internal site terminates TLS, OpenDAL pins the root           |

First boot bootstraps the CA automatically from `STEP_CA_PASSWORD` (the one
allowed `.env` bootstrap secret, ADR-027); `tls-provision` then issues 24h
leaf certs (postgres, stunnel, caddy) into the `tls_data` volume and renews
them every 12h. Old certs stay valid until their TTL, so rotating servers
never break clients; Postgres picks up the renewed server cert on
`pg_ctl reload` / restart (a documented ops step — clients keep trusting the
old cert until its TTL either way).

The API refuses plaintext prod URLs when `REQUIRE_IN_TRANSIT_TLS=true` (set by
`docker-compose.prod.yml`): missing `sslmode=verify-full`, a `redis://`
`SIERRADB_URL`, or an `http://` `S3_ENDPOINT` fail startup fast.

## 1. Boot / shutdown

```bash
# Production (DOMAIN + STEP_CA_PASSWORD are required — see §0 and § HTTPS edge below)
POSTGRES_PASSWORD=... STEP_CA_PASSWORD=... DOMAIN=api.breakdown.example \
  docker compose -f docker-compose.prod.yml up -d
docker compose -f docker-compose.prod.yml down       # keep volumes
docker compose -f docker-compose.prod.yml down -v    # DESTROY volumes (incl. CA key!)
```

Boot order: `step-ca` (CA bootstrap) → `tls-provision` (issues certs) →
`postgres`/`sierradb`/`garage` healthy (garage config rendered by the
`garage-config` one-shot) → `stunnel` → `vault` + the independent
`vault-bootstrap` one-shot (unseal, Transit/KV-v2, app policy/token) → `api`
binary starts (migrations via `sqlx::migrate!` at boot over TLS) → `caddy`
starts. The API does not depend on successful Vault bootstrap: it remains
available while credential routes report `503` and the settings projection
reports `unreachable`.

The `api` container is **Docker-internal only** — it publishes no host port
(issue #155 / ADR-025). The only host-published ports are Caddy's `:80`
(HTTP→HTTPS redirect + ACME HTTP-01 challenge) and `:443` (TLS). The public
internet cannot reach Postgres, SierraDB, Garage, or the API directly.

## 2. Backups

### Postgres
Logical backup (recommended for v1):
```bash
docker compose -f docker-compose.prod.yml exec postgres \
  pg_dump -U postgres breakdown > backups/postgres_$(date +%F).sql
```
Restore:
```bash
cat backups/postgres_YYYY-MM-DD.sql | \
  docker compose -f docker-compose.prod.yml exec -T postgres psql -U postgres breakdown
```

### SierraDB
SierraDB stores events under `--dir /app/data` (the `sierradb_data` volume).
Take a filesystem-level snapshot / copy while the service is stopped or quiesced
(event-store appends are immutable; a consistent copy of the dir is a valid
backup):
```bash
docker run --rm -v sierradb_data:/data -v "$PWD/backups":/backup alpine \
  tar czf /backup/sierradb_$(date +%F).tgz -C /data .
```
Restore:
```bash
docker compose -f docker-compose.prod.yml stop sierradb
docker run --rm -v sierradb_data:/data -v "$PWD/backups":/backup alpine \
  tar xzf /backup/sierradb_YYYY-MM-DD.tgz -C /data
docker compose -f docker-compose.prod.yml start sierradb
```
Projector idempotency (ADR-015) makes it safe to replay events into a restored
Postgres projection from a restored/older SierraDB checkpoint.

#### Slow writes / append latency

If command latency looks bimodal (a few ms for some writes, ~50 ms for many),
SierraDB is waiting for its next sync poll, not working harder: an append is only
acked after it is fsynced, and the poll's **idle** backoff defaults to
`10 × sync.interval_ms` = 50 ms. Both compose files therefore set
`SIERRA_SYNC.IDLE_INTERVAL_MS=4` (ADR-016 §6, issue #901) — it shortens the wait
and does **not** touch durability. Re-measure with
`scripts/bench-sierradb-append.py` against a throwaway container before and after
any change to the tag or the `sync.*` settings; the recorded baseline and its
root cause (one data fsync + one confirmation fsync per event) are in ADR-016 §6.

#### Replaying pre-#404 invariant-violating events

Deployments that ran a build older than the #404 fix may hold gift events that
violated a cross-aggregate uniqueness invariant (scene-shoot pair,
series numbering) — the pre-#404 projector crashed on them and its
`sierradb_event_checkpoints` checkpoint never advanced past the poison event.

Procedure (no manual checkpoint reset required):

1. Deploy the #404 fix (or later).
2. Restart the API. The projector re-processes the stuck event, classifies the
   permanent 23505 on the authoritative constraint, skips it with a
   `tracing::warn!` (message contains `skipped invariant-violating event`),
   and advances its checkpoint.
3. Verify catch-up:
   - Each skipped event is logged exactly once per projector pass. Repeated
     identical warn lines across restarts mean the checkpoint is still stuck —
     investigate before assuming catch-up.
   - The projection must contain the authoritative row (from the *first*
     event) for the violating pair/number; the duplicate stream's row stays
     absent. Later events of the duplicate stream are harmless by
     construction (`UPDATE ... WHERE id` affects 0 rows, cannot create rows).

No durable poison/dead-letter record is written by the #404 skip path itself —
violations *outside* the four authoritative constraints reach the generic #37
dead-letter path (see "Projector dead-letter health (issue #37)" below).
Physically deleting duplicate event streams is not part of this procedure.

### Caddy (ACME state)
`caddy_data` holds the ACME account key and issued certificates. Losing it is
not data loss, but re-issuing every cert from scratch risks hitting Let's
Encrypt rate limits, so back it up alongside the databases:
```bash
docker compose -f docker-compose.prod.yml stop caddy
docker run --rm -v caddy_data:/data -v "$PWD/backups":/backup alpine \
  tar czf /backup/caddy_data_$(date +%F).tgz -C /data .
docker compose -f docker-compose.prod.yml start caddy
```

### step-ca / tls_data (internal PKI, ADR-024)
`step_ca_data` holds the CA key material — **the** high-blast-radius volume
(compromise = the whole internal PKI). Back it up alongside the databases and
keep the offline copy separated (ADR-023):
```bash
docker compose -f docker-compose.prod.yml stop step-ca
docker run --rm -v step_ca_data:/data -v "$PWD/backups":/backup alpine \
  tar czf /backup/step_ca_data_$(date +%F).tgz -C /data .
docker compose -f docker-compose.prod.yml start step-ca
```
`tls_data` holds only short-TTL leaf certs (re-issuable) — no backup needed.

## 3. Version pinning

All tiers are pinned (ADR-016 / ADR-024):

- `postgres:16-alpine`
- `tqwewe/sierradb:0.3.1`
- `dxflrs/garage:v1.0.1`
- `dweomer/stunnel` — pinned **by digest** in `docker-compose.prod.yml`
  (issue #156); upstream publishes only `latest`, the digest is the pin.
- `smallstep/step-ca:0.28.4` — pinned **by digest** (issue #156).
- `alpine:3.20` — `garage-config` renderer, pinned **by digest** (issue #156).
- `caddy:2.9.1-alpine` — pinned **by digest** in `docker-compose.prod.yml`
  (issue #155); the dev overlay may use the plain tag.

To upgrade SierraDB:

1. Bump the tag in `docker-compose.dev.yml`, `docker-compose.prod.yml`, and the
   testcontainers helper image in `crates/integration-tests`.
2. Re-pin `kameo_es` / `sierradb-client` in `Cargo.toml` if the SierraDB release
   requires a client revision bump; run `cargo update -p kameo_es`.
3. Run the Tier-4 round-trip suite (`cargo test -p integration-tests`) against the
   new tag before merging.
4. Update ADR-016's pinned-tag line.

## 4. Healthchecks

- Postgres: `pg_isready -U postgres` (10s interval).
- SierraDB: RESP3 `PING` over raw TCP via a bash script
  (``task dev:sierradb-healthcheck``, 10s interval; the image ships no
  `redis-cli` — the historical `redis-cli -3 PING` check never worked, fixed
  in issue #156). **Must speak RESP3**; SierraDB does not answer RESP2 `PING`.
- stunnel: `nc -z 127.0.0.1 9091` (TLS listener reachable).
- step-ca: `curl -kfsS https://127.0.0.1:9000/health` (the CA cert has DNS
  SANs only — no IP SAN — so `-k` is required).
- tls-provision: certificate files exist in the `tls_data` volume
  (`root_ca.crt`, `postgres.*`, `stunnel.*`, `caddy.*`).
- Garage: `garage -c /etc/garage/config.toml status` in exec form (the image
  is a bare static binary — no shell, so `CMD-SHELL` healthchecks cannot
  work; fixed in issue #156).
- Caddy: no healthcheck configured. A malformed Caddyfile makes Caddy exit on
  startup (visible in `docker compose logs caddy`; `restart: unless-stopped`
  keeps retrying), so `docker compose config` + a `caddy validate` pass in CI
  are the primary gates (see `.github/workflows/ci.yml`).
- API: served at `https://<host>/` via the Caddy edge. The API exposes a
  public, unauthenticated readiness surface at `GET /v1/health` (issue #637):
  a .NET-style report with a `postgres`, `sierradb`, `vault` and `garage`
  entry. `200` for `Healthy`/`Degraded`, `503` for `Unhealthy`. Use it as the
  container/k8s probe — it needs no OIDC token.

### Vault app token (issue #637)

``task dev:vault-bootstrap`` creates a 24 h **periodic** `breakdown-app` token.
A periodic token stays valid indefinitely only if it is renewed before its
TTL; the one-shot bootstrap renews it on a re-run, and the API itself now
renews it in-process (`VaultClient::spawn_token_renewal`, cadence
`VAULT_TOKEN_RENEW_INTERVAL_SECS`, default 12 h, clamped `60`–`82800` (23 h)).

If the token ever lapses (API down past the TTL, or the token revoked), Vault
KV reads answer `403`, which is now classified as
`dependency.auth-failed` — non-retryable — and `GET /v1/health` reports the
`vault` entry `Unhealthy` ("Vault app token is invalid or expired"). Repair by
re-running the bootstrap one-shot — prod: `docker compose -f
./docker-compose.prod.yml run --rm vault-bootstrap`; dev:
`task dev:enable-dev-vault`. Vault never revives an expired token, so the
bootstrap always *issues a new* one; the administrative credential comes from
the first source that works:

1. the root token of this run's `operator init` (first boot only);
2. `VAULT_BOOTSTRAP_TOKEN`, when that seed is genuinely a valid admin token
   (prod may supply one there as an operator recovery credential);
3. `vault operator generate-root` from the persisted unseal share — the normal
   repair path, because the bootstrapped root token is revoked by design and a
   repair therefore has no administrative credential left. The dev overlay's
   seed is random bytes that were never a Vault token, so only this fallback
   repairs a dev Vault. The share goes through a 600 request file (never argv),
   and a minted root token is revoked again at the end of the run.

A repair preserves Vault state: KV-v2 secrets and Transit keys (including the
`photo-sse-c` DEK) survive, so stored provider credentials and already uploaded
photo objects stay usable. A `down -v` reset does **not** — it is a last resort,
not the repair path. The API reads the token file per request, so it picks up
the new token without a restart; a restart is harmless and merely re-arms the
in-process renewal immediately instead of at the next cadence. Jobs that were
dead-lettered on the auth failure can be re-enqueued; they were not retried
against the dead dependency.

## 5. HTTPS edge & certificates (ADR-025)

Caddy is the sole public entry point:

- **Automatic ACME (HTTP-01 by default):** on first boot Caddy obtains a
  Let's Encrypt/ZeroSSL certificate for `$DOMAIN` and rotates it automatically
  in memory — no cert-touching step, no operator action, no restart.
- **HTTP→HTTPS:** plain HTTP on `:80` is redirected; only the ACME challenge
  is answered on `:80`.
- **HSTS:** `Strict-Transport-Security: max-age=31536000; includeSubDomains` on
  all responses (`backend/Caddyfile`).
- **Request-body limit:** the edge rejects uploads above `PHOTO_MAX_SIZE_MB`
  (same default as the API, 20 MB) before they reach Axum.
- **Default-deny:** Caddy serves no static content; unknown Host/SNI gets 404
  from Caddy, unknown paths get 404 from the API's fallback.

Prerequisites before first prod boot:

1. **Vault bootstrap token** — provide `VAULT_BOOTSTRAP_TOKEN` only as the
   Docker secret consumed by the one-shot `vault-bootstrap` service. It is not
   placed in a container environment and is never passed to `api`. The
   generated app token is stored separately in `vault_app_token` with
   restrictive file permissions. The API runtime image uses uid 1000 to read
   only this separate token volume; it never receives `vault_data`.
2. **Domain + DNS** — point the A/AAAA record(s) of `$DOMAIN` at the VPS and
   open `:80`/`:443` in the host firewall (ADR-026). HTTP-01 requires both
   ports reachable from the internet.
3. **Persistent, encrypted volume** — `caddy_data`/`caddy_config`,
   `vault_data`, `vault_unseal`, and `vault_app_token` must live on the
   LUKS-protected volume (ADR-023), like the DB volumes and `step_ca_data`
   (the CA key). `vault_unseal` must be excluded from routine Vault data
   snapshots and handled as separate encrypted/offline key custody; losing it
   intentionally requires an operator recovery/unseal procedure.
4. **`STEP_CA_PASSWORD`** — the internal CA bootstraps on first boot from this
   env var (the one allowed `.env` bootstrap secret, ADR-027). Rotating it
   later requires re-initialising the CA; keep it in the secrets store.
5. **Swagger UI lockdown** — `/swagger-ui` remains reachable via the edge;
   gating it (basic-auth / allowlist) is a separate deployment concern
   (ADR-025) and not part of this transport change.

### Vault internal TLS and credential custody (ADR-027)

Vault listens on `https://vault:8200` with a short-TTL certificate issued by
`step-ca`; the API pins `/certs/root_ca.crt` through `VAULT_TLS_ROOT_CERT`.
The bootstrap container uses the same pinned root via `VAULT_CACERT`. The
bootstrap seed is mounted as a Docker secret, while the generated unseal key
and app token are stored in separate volumes. The unseal volume is not part of
ordinary Vault data backups.

### Garage photo SSE-C key (Issue #159 / ADR-023)

Photo storage uses one stable 256-bit DEK for the `costume-photos` bucket. The
DEK is generated through Vault Transit key `photo-sse-c`; only its wrapped form
is stored at KV-v2 path `kv/data/photo-sse-c`. The API unwraps it at boot and
passes it to OpenDAL in memory. Never put the plaintext key in `.env`, a shell
argument, a log, an event, a projection, or Garage metadata. The API starts
without photo storage when Vault is unavailable and photo operations return
503; it never falls back to plaintext S3.

#### Initial provisioning and verification

1. Start `vault` and `vault-bootstrap` and verify that the bootstrap job
   completed successfully; do not print the app token or any Vault response.
2. Start the API and inspect only redacted startup status/logs. A healthy photo
   adapter reports configuration state, not key material.
3. In staging, upload one test photo through the API and verify the round trip
   through the API. A direct S3 GET/HEAD using a valid Garage access-key and
   secret-key pair, but omitting all SSE-C headers, must fail with
   `InvalidRequest`/`InvalidArgument`; do not dump the object or key.
4. Keep the Garage volume on the LUKS-protected data volume. SSE-C is defense
   in depth, not a replacement for the LUKS control.

#### Two-key bucket rotation

Changing the bucket DEK before rewriting existing objects makes those objects
unreadable. Perform rotation in a maintenance window with all API/photo
workers stopped or quiesced, and explicitly verify operator release before any
key destruction:

1. Generate a candidate datakey through the Vault Transit `photo-sse-c` key
   and store its wrapped ciphertext at
   `kv/data/photo-sse-c-rotation/<rotation-id>/candidate`. Copy the current
   active wrapped DEK and KV version to
   `kv/data/photo-sse-c-rotation/<rotation-id>/rollback`; this is the rollback
   custody record used to recreate the old operator after promotion. The
   least-privilege app policy permits only these rotation paths. Keep the
   current `kv/data/photo-sse-c` record active. Never export or print either
   plaintext DEK.
2. Create a durable rollback copy of every old original/thumb/medium ciphertext
   plus a manifest mapping canonical keys to rollback objects. Then use two S3
   operators to read old objects and write candidate ciphertext under a staging
   prefix. Read each staged object back with the candidate operator and verify
   content length and digest. Do not rely on retaining the old key alone: the
   old ciphertext must remain recoverable if canonical objects are overwritten.
3. Cut over the canonical objects from the verified staging prefix while the
   rollback copy and manifest remain intact. If cutover fails partway, restore
   canonical objects from the rollback copy and keep the old KV record active.
   After every canonical object is verified with the candidate operator, read
   the active KV-v2 version immediately before promotion and write the candidate
   wrapped DEK to `kv/data/photo-sse-c` with
   `options.cas=<expected-active-version>`. A successful CAS write promotes the
   candidate; restart the API workers and confirm new uploads, thumbnail
   generation, downloads, deletion, and GC all succeed.
4. If the CAS write conflicts, do not overwrite the winner: re-read the active
   record, stop the migration, and reconcile against the winner's manifest. If
   the migration is not accepted, load the old wrapped DEK from the rollback
   KV record, ask Transit to unwrap it, restore canonical objects from the
   durable rollback copy, then restore the old wrapped DEK to
   `kv/data/photo-sse-c` with `options.cas=<promoted-candidate-version>`. Verify
   that CAS write; if it conflicts, stop and reconcile before serving photo
   operations. Keep the staging objects, rollback copy, manifest, candidate
   record, and rollback DEK record until the outcome is known. Delete both KV metadata records and object
   artifacts only after the migration outcome and rollback window are complete.
   Before cleanup, a Vault operator creates a short-lived cleanup policy/token
   with `delete` only on
   `kv/metadata/photo-sse-c-rotation/<rotation-id>/candidate` and
   `/rollback` (never a wildcard), uses it for the two metadata deletes, and
   revokes the token and policy immediately afterward. The long-lived
   `breakdown-app` token cannot delete rotation metadata.
5. Before intentional crypto-shredding, stop the API, photo sagas, and GC
   scheduler and explicitly verify that every OpenDAL operator clone has been
   released. Destroy the active `photo-sse-c` Transit key, restart the API, and
   verify that it cannot reload the DEK and photo operations return 503. Never
   destroy the active key for ordinary rotation.

The repository supplies the SSE-C operator and contract tests; the staging
backfill job must be exercised and signed off before production rotation.
Per-photo/per-season key rotation is not supported until OpenDAL provides a
safe per-request SSE-C header seam.

### Internal TLS mesh (ADR-024)

- The `caddy` service also fronts the Garage S3 API on `:9443`
  (`https://caddy:9443` — see `backend/Caddyfile`, internal site); the `api`
  pins the step-ca root via `S3_TLS_ROOT_CERT` and `S3_ENDPOINT` is the Caddy
  TLS URL. Garage's plaintext `:3900` is never published to the host.
- SierraDB is **not published** in the prod compose; the `stunnel` sidecar is
  the only TLS entry point (`rediss://stunnel:9091`). The upstream image has
  **no native TLS listener** (verified against the upstream sources in
  issue #156 — ADR-024's "assume" is resolved).
- Cert rotation is automatic (24h TTL, 12h renewal loop in `tls-provision`);
  clients reconnect transparently. Postgres serves the renewed server cert
  after `docker compose exec postgres pg_ctl reload` (or a restart) — a
  documented ops step, never a breaking one.

DNS-01 (wildcard certs, or when the hoster firewall blocks HTTP-01) is a
**documented follow-up**, not part of this change: it requires a Caddy DNS
provider plugin image and an API token sourced from the vault per ADR-027
(never from `.env`).

## 6. OpenTelemetry hooks (ADR-011)

The production compose exports the standard OTEL environment contract into the
`api` service (scope of this change is runtime-compose-level wiring per
ADR-016's design; full in-process exporter integration is a separate ADR-011
change):

| Var                              | Default          | Purpose                              |
|----------------------------------|------------------|--------------------------------------|
| `OTEL_SERVICE_NAME`              | `breakdown-rs`   | Service identity for traces/metrics  |
| `OTEL_EXPORTER_OTLP_ENDPOINT`    | _(empty = off)_  | OTLP collector endpoint              |
| `OTEL_EXPORTER_OTLP_PROTOCOL`    | `http/protobuf`  | OTLP transport                       |
| `OTEL_TRACES_EXPORTER`           | `otlp`           | Traces exporter                      |
| `OTEL_METRICS_EXPORTER`          | `otlp`           | Metrics exporter                     |
| `RUST_LOG`                       | `info`           | `tracing` filter                     |

When `OTEL_EXPORTER_OTLP_ENDPOINT` is empty, the API binary falls back to the
`tracing_subscriber::fmt` stdout subscriber (current v1 behaviour). A future
ADR-011 change will add a `tracing-opentelemetry` layer that consumes these env
vars to export spans/metrics for both tiers' traffic.

## 7. SierraDB RESP3 ≠ Redis caveats (ADR-015 / ADR-016)

- SierraDB speaks **RESP3 only** (`HELLO 3` / `protocol=resp3`). It does **not**
  negotiate down to RESP2.
- It is **not** a Redis Cluster node: do not point Redis-cluster clients or
  `redis-cli --cluster` tooling at it. Use a plain RESP3 `redis::Client`.
- The supported command surface is the event-store subset (`XADD`-style appends,
  `ESCAN`, subscriptions, `PING`, `HELLO`); arbitrary Redis commands (e.g.
  `SET`/`GET`/`EVAL`) are **not** implemented.
- Connection strings MUST include `?protocol=resp3`
  (e.g. `rediss://stunnel:9091/?protocol=resp3` in production, ADR-024; dev:
  `redis://127.0.0.1:9090/?protocol=resp3`).

## 8. Projector dead-letter health (issue #37)

When a projector cannot process an event *permanently* (Postgres SQLSTATE
class 23 integrity-constraint or class 22 data-exception errors, or an event
deserialization failure — e.g. a costume assigned to a never-created
character violating `projection_costume_character_id_fkey`), the projector
worker retries it 5× within the epoch, then **dead-letters** it instead of
restart-looping forever:

1. The event is recorded durably in `projection_dead_letter` (migration
   `20260815000001_projection_dead_letter`) with stream id, event name,
   SQLSTATE, constraint name and error message.
2. In the *same* transaction the projector's checkpoint row in
   `sierradb_event_checkpoints` is advanced past the poison event.
3. The projector continues with the next event; each dead-letter is logged
   with `tracing::error!` (message contains `dead-lettered unprocessable
   event (issue #37)`).
4. Replays of the same event bump the row's `attempts` / `last_seen_at`
   instead of duplicating it.

The same path covers Sierra messages whose payload/metadata cannot be decoded
at all (corruption): the stream layer dead-letters the raw message (DLQ row
with `sqlstate`/`constraint_name` NULL, error text from the CBOR decoder) and
acknowledges the subscription cursor, so a malformed message cannot stall the
category either.

### The read-model exception: no FK across two projectors (ADR-042, issue #1074)

A 23503 does **not** always mean "unprocessable event". Where two *different*
projectors write the two tables of a foreign key, the child event can legitimately
arrive before its parent row exists, and the retry budget only decides how long the
parent has to catch up — past it the event is dead-lettered and the child row is
gone. Measured: **76** such violations in one 40-scene import (42 ×
`projection_scene_shoot_scene_id_fkey`, 26 ×
`projection_scene_shooting_day_shooting_day_id_fkey`, 8 ×
`projection_scene_shoot_shooting_day_id_fkey`), all recovered by the backoff, i.e.
latent loss rather than observed loss.

Since migration `20261128000001_projection_cross_projector_fks` those four
constraints are **gone**, so this class no longer reaches the DLQ at all. Two
consequences for operating the read model:

- **A 23503 from a projector is now a real bug**, not lag: everything remaining is
a relation ONE projector owns both sides of (`projection_scene_character`,
`projection_scene_outfit_assignment`, `projection_scene_shooting_day.scene_id`,
the `projection_piece*`/`projection_outfit*` joins,
`projection_continuity_photo.photo_id`). Treat it exactly as before — the dead
letter names the constraint. One deliberate exception stays: the deferred
`report_ops.report_job.shooting_day_id → projection_shooting_day`
(`ON DELETE RESTRICT`, `report_job_shooting_day_fk`) is a **job-queue** row the
API writes against an existing day, not a projection row a projector writes. The
`ShootingDayDeleted` handler deletes the day's jobs first, in the same transaction
(`crates/infra/src/projectors/shooting_day.rs`), so a job that is merely attached
does **not** produce 23503 — but the relation still spans owners: a job created
for that day between that cleanup and the day delete, or a day removed by hand
outside the handler (`dev_reset`, a manual `DELETE`), legitimately answers 23503
on that constraint. Clean the jobs first, or let the deletion fail closed — do not
drop the FK to silence it.
- **A missing child row is detected by counting, not by the database.** A child row
that never reached the projection is in neither table, so no orphan query can see
it — the expected-versus-actual comparison is the only check that catches it. Count
all three ways after settle, on the applied episode:

```sql
-- (1) EXPECTED vs ACTUAL — the check that sees a row that was never written.
-- expected = `planned_scene_shoots` of that apply's own summary document
-- (the counter `ScheduleApplyResult` reports and
-- `crates/api/tests/ai_import_corpus_live` asserts against after settle):
SELECT count(*) AS actual
  FROM projection_scene_shoot ss
  JOIN projection_scene s ON s.id = ss.scene_id
 WHERE s.episode_id = '<episode-id>';
-- actual < expected ⇒ a planned shoot row is missing from the read model.

-- (2) Every scene on exactly ONE shooting day:
SELECT count(*) AS scenes_not_on_exactly_one_day
  FROM projection_scene s
 WHERE s.episode_id = '<episode-id>'
   AND (SELECT count(*) FROM projection_scene_shooting_day l WHERE l.scene_id = s.id) <> 1;

-- (3) Child rows whose parent is absent (possible lag OR a permanent orphan):
SELECT count(*) FROM projection_scene_shoot ss
 WHERE NOT EXISTS (SELECT 1 FROM projection_scene s WHERE s.id = ss.scene_id)
    OR NOT EXISTS (SELECT 1 FROM projection_shooting_day d WHERE d.id = ss.shooting_day_id);

SELECT count(*) FROM projection_scene_shooting_day l
 WHERE NOT EXISTS (SELECT 1 FROM projection_shooting_day d WHERE d.id = l.shooting_day_id);
```

**Checkpoint inactivity alone never authorizes a delete.** A frozen checkpoint is
ambiguous: it means "caught up" only if the parent projector is still running and
has nothing left to apply. A supervisor stops a projector once its restart budget
is exhausted (`projector subscription budget exhausted, stopping` in the log) and
the checkpoint then freezes *at the poison event* — indistinguishable, from
`sierradb_event_checkpoints` alone, from a healthy caught-up projector. And an
*advancing* checkpoint does not prove that this particular missing parent will
arrive: it only proves that some event was applied for that projection. Before any
row is deleted, all three conditions must hold:

1. **The parent projector is alive.** Grep the logs for `projector subscription
   budget exhausted, stopping` and `restarting projector subscription after
   error`; a stopped projector is the repair target, not the justification for a
   delete. Restart/fix it and re-check before anything else.
2. **Nothing is left to apply or stuck for that partition.** Compare the parent
   partition's `sierradb_event_checkpoints.sequence` with the event store itself:
   caught up means the checkpoint sits at the last event that partition's stream
   carries (read it with `ESCAN`, §7). Reading the checkpoint twice a minute
   apart is **not** proof — a *running* projector that keeps failing one event
   holds its checkpoint without a dead letter until its retry budget runs out
   (5 attempts with jitter, `event handler failed; retrying` in the log), and the
   supervisor's inter-attempt backoff looks the same from the table
   (`restarting projector subscription after error`). So require all three: no
   event beyond the checkpoint, no retry/backoff line for that projector in the
   window, and no `projection_dead_letter` row for its `projection_id` (a
   dead-lettered parent event will never become a row without reprocessing).
3. **The parent event genuinely does not exist.** Only the event store answers
   that: read the parent stream with `ESCAN` through a plain RESP3 client (see §7 —
   `redis-cli` cluster tooling does not work against SierraDB). No such event ⇒
   the reference can never heal by waiting, and the row is a permanent orphan.

Only then may the row be re-emitted (preferred — re-emit the parent event) or
deleted (last resort), and never "fixed" with a new FK.

The #404 savepoint-skip for the four authoritative uniqueness constraints is
unchanged and takes precedence (it keeps the authoritative projection row and
never reaches the retry budget / DLQ).

### Inspecting the dead-letter queue (no log grepping)

```sql
-- Recent poison events, newest first:
SELECT projection_id, partition_id, sequence, stream_id, event_name,
       sqlstate, constraint_name, attempts, first_seen_at, last_seen_at
FROM projection_dead_letter
ORDER BY last_seen_at DESC
LIMIT 50;

-- Total count (health signal):
SELECT count(*) FROM projection_dead_letter;

-- Checkpoint progress per projection/partition ("is the projector advancing?"):
SELECT projection_id, partition_id, sequence
FROM sierradb_event_checkpoints
ORDER BY projection_id, partition_id;
```

The same queries are available programmatically via
`infra::projectors::ProjectorHealthRepository` (`list_dead_letters`,
`dead_letter_count`, `checkpoint_progress`) and over HTTP via
`GET /v1/ops/projector-health` (issue #409), which returns the DLQ count, the
latest dead-letter entries (`limit` query param, 1–500, default 100) and the
per-partition checkpoint progress in one document.

### Who may call `GET /v1/ops/projector-health`

The endpoint is deployment-scoped, not block-scoped: the caller must hold an
active `ops_admin` membership in **any** block (`Role::OpsAdmin`, issue #409)
or be listed in the `OPS_ADMIN_SUBS` bootstrap allowlist (comma-separated
trusted OIDC subs, read once at API start; empty by default). Ops roles can
only be granted by existing ops holders (the `invite_member` / `grant_role`
handlers enforce this with an API-edge escalation guard), so the cold-start
flow is: set `OPS_ADMIN_SUBS=<your sub>`, start the API, grant yourself
`ops_admin` via the normal membership API (or keep relying on the allowlist),
then remove the env var.

### Reprocessing a dead-lettered event

Dead-lettering is a *skip with a durable trace*: the event stays in SierraDB
but is not applied to the projection. **Note that later events of the same
stream can already have advanced the projection** (e.g. a `CostumeCreated`
(v1) → poison `CostumeAssignedToCharacter` (v2) → `CostumeNotesUpdated` (v3)
sequence ends with the row at v3 — the skipped v2 assignment is *not*
re-applied by later events). Reprocessing is therefore **projector-specific**:

- Projectors using version guards (`WHERE version < $N`) skip replayed events
  whose version is not higher than the row's current version — the replayed
  poison event is a no-op if a later event already advanced the version.
- Handlers without version guards (e.g. the costume projector's `UPDATE ...
  WHERE id` statements) re-apply the event on replay. Idempotent upserts
  converge, but a *skipped* effect (like the dead-lettered assignment) is
  only re-applied if the replayed event itself succeeds.

Procedure (conservative — works for all projectors):

1. **Stop the projector first** (restart the API down; the projector caches
   checkpoints in memory, so editing the table under a live projector has no
   effect and may be overwritten).
2. Fix the root cause so the event can process (e.g. create the missing
   parent row), or decide the skip is final.
3. Reset the projector's checkpoint to *before* the poison event:
   `UPDATE sierradb_event_checkpoints SET sequence = $before
    WHERE projection_id = $cat AND partition_id = $part;`
4. Restart the API — the projector reloads the edited checkpoint and
   re-processes from the reset point (the DLQ row's `attempts` bumps on each
   pass).
5. Reconcile projection state the skipped/later events left inconsistent:
   either emit a **current-version compensating event** through the normal
   command path (preferred — the projector applies it like any other event),
   or rebuild the affected projection from before the poison event. Do not
   assume the replay alone converges the row (see the projector-specific
   semantics above).
6. Once the projection is correct, clear the DLQ row (or leave it as audit
   trail):
   `DELETE FROM projection_dead_letter WHERE projection_id = $cat AND
    partition_id = $part AND sequence = $seq;`

**Do not delete events from SierraDB** — a dead-lettered event is inert for
the projection *by the checkpoint skip*, but later events of the same stream
may still modify the affected row; physical stream cleanup, if ever needed,
is a separate design decision, not an ad-hoc operation.

## 9. GDrive test-credential rotation (issue #427)

The `GDRIVE_REFRESH_TOKEN` GitHub secret feeds the live GDrive smoke tests
(`ai_gdrive_fixture_test` in the trusted-push/PR lane and the nightly AI-import
ingestion run, plus the `gdrive_contract` archival test). The backing Google
OAuth client currently has its consent screen in **Testing** publishing
status — Google expires such refresh tokens **7 days after the last
interactive consent grant**, so the tests periodically fail with
`GDrive document operation failed` / `invalid_grant` (observed 2026-09-15,
token regenerated 2026-09-15; recurrence window ~2026-09-22 and weekly
thereafter).

**Why rotation cannot be automated end-to-end:** Google requires one
interactive browser consent per grant lifecycle, so the loopback script
(`backend/scripts/gdrive-refresh-token.py`) cannot run headless/unattended —
a human performs the rotation, the tooling does everything else (code
exchange, CSRF-checked redirect, secret update via `gh secret set`).

### Detection (automated)

`.github/workflows/gdrive-token-rotation-reminder.yml` probes Google's token
endpoint daily at 05:00 UTC (`grant_type=refresh_token`, no build, no
checkout). Behaviour:

- **Probe green** → nothing happens; an *open* rotation reminder issue is
  closed automatically with a confirmation comment.
- **Probe red with `invalid_grant`** → an actionable reminder issue
  ("chore: rotate GDRIVE_REFRESH_TOKEN — Google reports invalid_grant") is
  created; if one is already open it is left alone (no daily spam). Only
  this error kind signals the 7-day Testing-mode expiry — the reminder is
  **not** created for anything else.
- **Probe red with any other error** (transient Google 5xx, network
  failure, `invalid_client` credentials, non-JSON body) → **no reminder**;
  the workflow run itself fails (red X) so the anomaly is visible without
  producing a false "rotate the token" signal. Persistent red runs point
  at the `GDRIVE_*` secrets or Google status, not at token expiry.
- The probe **never prints token material**: the success response carries a
  fresh access token and is discarded unopened; failures surface only the
  secret-free `error`/`error_description` fields (the same sanitization the
  smoke-test error path got in PR #426).
- The probe does **not** extend the token's life — in Testing mode the
  expiry is fixed at consent time.

The nightly/PR smoke failures carry the `invalid_grant` detail in their logs
(`gdrive_source::map_opendal_error`, PR #426), so the diagnosis needs no
secret archaeology.

### Rotation procedure (human, ~2 minutes)

```bash
cd backend
set -a; source .env.gdrive-bootstrap.local; set +a   # local-only env file
python3 scripts/gdrive-refresh-token.py --update-secret
```

- The script opens the Google consent screen in the default browser (one
  manual login is unavoidable — Google's anti-bot gate), catches the
  `http://localhost:8080/` redirect (CSRF-checked via `state`), exchanges the
  code and prints the fresh refresh token.
- `--update-secret` writes it to the `GDRIVE_REFRESH_TOKEN` GitHub secret
  via stdin (never the process list / shell history).
- Re-run the reminder workflow afterwards — the next green probe closes the
  open reminder issue. The nightly/PR smoke tests recover on their next run.
- The client's OAuth client type and credentials live in
  `.env.gdrive-bootstrap.local` (git-ignored); if they are missing, pass
  `--client-id`/`--client-secret` explicitly or re-export the env file from
  Console → APIs & Services → Credentials.

### Non-expiring credentials — options and audience caveat

Three mutually exclusive paths, depending on whether a public audience is
acceptable for this client:

1. **Publish as In production** (Console → APIs & Services → OAuth consent
   screen → Publish app) — refresh tokens then no longer auto-expire
   weekly; no further rotation cadence is needed. The app stays
   **unverified**, which is acceptable for a test fixture (Google shows an
   "unverified app" warning during consent).
   **Audience caveat (important):** for an *External* project the
   **Test users** allowlist applies **only while the project is in
   Testing**. After publishing, **any Google Account can authorize this
   client** — and the client requests `https://www.googleapis.com/auth/drive`,
   i.e. a consenting user grants access to *their* Drive data. The
   unverified-app warning does **not** restore the test-user restriction.
   Choose this path only if a public audience is acceptable.
2. **Internal project / separate test project** — if non-expiring
   credentials are needed *without* a public audience, use an eligible
   **Internal** project (Google Workspace) or a dedicated test
   project/client instead of publishing this one.
3. **Keep Testing + weekly rotation** — for a strictly test-only client
   this is the safest default: retain the Testing status (and thus the
   test-user allowlist) and follow the rotation procedure above with the
   reminder workflow.

Caveats:

- Switching the consent screen *back* to Testing **resets the test-users
  list**, so afterwards the account must be re-added under Test users
  (otherwise the script fails with `access_denied`).
- In production, the client becomes subject to Google verification and
  Workspace controls; an unverified, published client keeps working for
  consenting users with the already-granted Drive scope.

---

## 10. Credential-binding owner backfill (issue #552, extended by #555)

`projection_settings` carries an `owner` column (the principal that bound the
credential). Every owner pre-check **fails closed** on an unknown owner, so
bindings projected before this column existed deny until their owner is
backfilled. Recovery is **re-projection only** — rotation deliberately does
not backfill: rotation itself is an owner-scoped operation (issue #555), so
a `COALESCE` backfill on rotate would still let any credential-role member
claim a legacy NULL-owner binding (issue #552 review). Affected denials:

| Surface | Denial on a NULL-owner row |
|---|---|
| `POST`/`PATCH /ai-import/config` (key) | 403 `ai-config.vault-key-forbidden` (issue #552) |
| `GET`/`DELETE /settings/{id}`; `PATCH /settings/{id}/gdrive` | 403 `settings.binding-forbidden` (issue #555) |

### Re-projection procedure

The projector guards every write with a version condition
(`WHERE version < $N`), so replayed events **at or below a row's current
version are rejected** — the bind event has version 1 and can never
overwrite an existing row. A checkpoint reset alone therefore does NOT
backfill owners of any binding that was ever rotated (the bind event is not
the last event of its stream). Clear the rows first, then replay:

```sql
-- 0. STOP the API (no projector may write while the table is cleared).

-- 1. back up the current checkpoint value, then reset it:
SELECT * FROM sierradb_event_checkpoints WHERE projector = 'settings';
-- 2. clear the materialized rows (owner is re-derived from event metadata):
TRUNCATE projection_settings;

-- 3. restart the API; the settings projector replays the settings streams
--    from the beginning and re-materializes every row, recovering `owner`
--    from each bind event's actor metadata (all settings events have carried
--    actor metadata since ADR-027).
```

**Verification** (after the replay has caught up):

```sql
-- every legacy owner must now be filled:
SELECT count(*) FROM projection_settings WHERE owner IS NULL;  -- expect 0
-- row counts must match the pre-truncate state (bind events are authoritative):
SELECT binding_state, count(*) FROM projection_settings GROUP BY binding_state;
```

**Detection:** a user reporting `403 ai-config.vault-key-forbidden` on a key
that used to work, or `403 settings.binding-forbidden` on a credential they
used to be able to read/rotate/revoke, is the symptom of a stale NULL owner.
Check with:

```sql
SELECT id, provider, vault_key_id, binding_state, owner
FROM projection_settings
WHERE owner IS NULL
ORDER BY updated_at DESC;
```

## 11. Costume-category backfill (issue #543)

`projection_costume` carries the costume's single category
(`category_id`/`category_name`, nullable). The columns are populated by the
costume projector from event data — a `CostumeCategorySet` event explicitly,
or the first-wins derivation rule from legacy `CostumeCreated`/`DetailAdded`
events that carry a categorized detail. **There is no SQL backfill and none
is possible**: the costume events live in SierraDB, so a Postgres migration
cannot fold a stream in event order, and a detail-row-only backfill would
violate the category contract twice (detail-ID ordering instead of event
order; re-adopting categories from detail rows that survive an explicit
`CostumeCategorySet(category_id = NULL)` clear).

Affected state after deploying migration `20261002000001`: every
`projection_costume` row that existed before the migration reads
`category_id = NULL` — the costume shows as "uncategorised" until a user sets
a category or the deployment replays. This is a benign cosmetic state (no
wrong category is ever shown), so the replay is optional per deployment.

### Replay procedure (fills the derived categories for legacy costumes)

```sql
-- 0. STOP the API (no projector may write while the table is truncated).

-- 1. back up the current checkpoint value, then reset it:
SELECT * FROM sierradb_event_checkpoints WHERE projector = 'costume';

-- 2. truncate the costume materialization (children first — FK CASCADE
--    also works, but the explicit order documents intent):
TRUNCATE projection_costume_detail;
TRUNCATE projection_costume_photo;
TRUNCATE projection_costume_season;
TRUNCATE projection_costume;
-- NOTE: projection_costume_category is NOT truncated — the vocabulary rows
-- are authoritative for the category-name resolution during the replay, and
-- their own projector checkpoint stays untouched.

-- 3. restart the API; the costume projector replays every costume stream
--    from the beginning and folds each stream in event order:
--    `CostumeCreated` writes the derived category (lowest detail_id within
--    the event), later `DetailAdded` events adopt while the category is
--    still empty, and every `CostumeCategorySet` applies its explicit
--    Some/None value — exactly the aggregate's `apply` rule, so aggregate
--    and projection stay in parity (issue #543 obstacle 2).
```

**Verification** (after the replay has caught up):

```sql
-- rows whose LEGACY stream carried a categorized detail must be filled:
-- (spot-check a costume you know has a categorized legacy detail)
SELECT id, category_id, category_name FROM projection_costume
WHERE character_id IS NOT NULL
ORDER BY updated_at DESC
LIMIT 20;
-- an explicitly cleared costume must read NULL even if its details carry
-- category_id (the event stream is authoritative, not the detail rows).
```

**Detection:** legacy costumes showing "uncategorised" although their details
carried categories is the symptom of a not-yet-replayed deployment; run the
procedure above (or leave the state if uncategorised tiles are acceptable).

## 12. Reservation claim health (ADR-036 / issue #586)

Since ADR-036 the four cross-aggregate uniqueness invariants (episode/season/
block numbering `(project_id, number)` and scene_shoot pair-uniqueness) are
additionally protected at the write boundary: each create command atomically
claims a synthetic `reservation-*` SierraDB stream before appending to its
aggregate stream, so the protection closes the advisory-pre-check race window
before it can produce an unprojectable 2xx aggregate:

- Registers covered by reservation claims: `reservation-epnum-*`,
  `reservation-seasnum-*`, `reservation-blocknum-*` (tenant-scoped compact
  series id + number) and `reservation-sspair-*` (96-bit truncated
  SHA-256 of the pair, 24 hex chars). The authoritative claim state lives
  in SierraDB;
  `projection_number_reservation` (migration `20261007000001`) is an
  observability/candidate mirror ONLY.
- The API composition root spawns the `reservation` projector alongside the
  domain projectors and the reaper worker once per API process.

### What can block a key (and who resolves it)

| Situation | Stream state | Resolution |
|---|---|---|
| Normal create | `Reserved` then reaper marks `Consumed` once the aggregate stream exists AND its persisted create event's key matches the claim key | none — number owned forever (matches #533 semantics: numbers are historical identity) |
| Mismatched re-drive (a re-driven attempt claimed a different key under the same derived aggregate id; the aggregate's create event carries a different key) | `Reserved`, aggregate stream exists but does not realize the claim key | reaper RELEASES the phantom claim — the key becomes claimable again (consuming would block a number no aggregate owns); logged as warn |
| Aggregate create rejected BEFORE any append (domain handle error) | `Reserved` → command appends `Released` inline (CAS) | key claimable again immediately |
| Crash between reserve and aggregate append | `Reserved`, aggregate stream absent | reaper (claim TTL, default 600 s) appends `Released`; key claimable again |
| Unknown append state (database error / version conflict) after reserve | `Reserved` | reaper decides by probing the aggregate stream — exists ⇒ `Consumed`, absent ⇒ `Released`; NEVER released by the command itself |

Race semantics: every resolution append is CAS-guarded on the observed
stream version; a lost CAS is a no-op. The reaper is advisory-lock
single-flight (`pg_try_advisory_lock('RESERVATION_REAPER')`).

### Health checks

```sql
-- Claims currently held (candidate view; TTL default 600 s):
SELECT kind, count(*) FILTER (WHERE state = 'reserved') AS reserved,
       count(*) FILTER (WHERE state = 'consumed') AS consumed,
       count(*) FILTER (WHERE state = 'released') AS released
FROM projection_number_reservation GROUP BY kind;

-- A claim that has been reserved FAR past the TTL may hint at a missing or
-- stuck reaper (reaper disabled? reaper pass crashing?):
SELECT reservation_key, aggregate_id, reserved_at
FROM projection_number_reservation
WHERE state = 'reserved'
    AND reserved_at < now() - interval '1 hour'
ORDER BY reserved_at;
```

Environment: `RESERVATION_REAPER_ENABLED` (default `true`),
`RESERVATION_REAPER_INTERVAL_SECS` (default `300`),
`RESERVATION_CLAIM_TTL_SECS` (default `600`),
`RESERVATION_REAPER_BATCH_SIZE` (default `200`).

**Risk note:** running a production API with
`RESERVATION_REAPER_ENABLED=false` means a crash between reserve and append
blocks that key (e.g. episode number 3 of a series) until the reaper runs —
don't disable it without a written plan for manual `Released` appends.

The four #404 projection unique indexes stay the last authority; the
projector savepoint-skips continue to log the same warn as before (they are
now expected to see approximately zero duplicates because the claim closes
the pre-check-to-append race at the write boundary).

## 13. Dev data reset (issue #770)

**Dev only.** This section describes how to reset the *data set* of a local
development stack while keeping the *configuration* — the AI config (provider,
assistant/image/decision model, prompts), the credential bindings and the roles
— so AI script imports can be replayed for integration verification.

Why it is needed: the upload dedup (`ai_import.ai_import_job` is unique on
`(user_id, dedup_key)`) turns a re-upload of the same document into a no-op
(`200` + the existing job), and the import target is the ambient
`X-Active-Block`, so "create a new season" does not scope an import. Replaying
imports therefore requires deleting the job rows — and, for a clean slate,
the business data.

The tooling is a maintenance **binary**, never an HTTP route:

- `crates/api/src/bin/reset-dev-data.rs` — CLI (parse, render, exit code)
- `crates/infra/src/dev_reset/` — the engine (plan, guards, export/replay)
- `scripts/devtool/reset.py` (`task dev:reset --`) — wrapper that owns the container/volume steps

### Levels

| Level | What it does | Keeps |
|---|---|---|
| `imports` | Deletes the AI job rows (dedup blocker), purges the payload objects, removes the aggregates the imports created **through real domain commands** (children first: `scene_shoot` → `scene` → `shooting_day` → `outfit` → `piece` → `character` → `episode`) | all other business aggregates, `ai_config`, `settings`, `membership`, Vault |
| `business` | Exports the keep-list streams verbatim, wipes every business projection + the operational bookkeeping + the business buckets, then replays the keep-list | `ai_config`, `settings`, `membership` (replayed), `ai_model_pricing`, Vault |

### Plan first (always)

```bash
task dev:reset -- plan --level imports
task dev:reset -- plan --level business
```

`plan` is `--dry-run`: it prints every keep/reset category with its row count,
the operational tables, the object-storage buckets and the level's notes, and
writes no **data**.

The plan counts the schema **by name** (every projection table and every
operational table), so all four phases first apply the PostgreSQL migrations the
database is missing — via `MIGRATOR_DATABASE_URL` when set, else
`DATABASE_URL`; `--dry-run` included, and the applied versions are printed as
the first report line. Without that step a dev database that fell behind
`crates/infra/migrations` failed with a bare `relation "…" does not exist`
(e.g. `ai_import.ai_import_job_chunk`, migration `20261110000002`): the API is
stopped during `business`, and `main.rs` is otherwise the only caller of
`sqlx::migrate!`.

### Level `imports` (the usual re-import case)

The API must be **running** — the delete events are projected by the running
projectors.

```bash
task dev:reset -- imports            # prompts for the target name
task dev:reset -- imports --yes      # non-interactive
```

Backups are on by default (`backups/reset-<timestamp>/imports.json`, holding
the job rows and the provenance mapping); `--no-backup` must be typed
explicitly. Afterwards:

1. let the API catch up: `curl localhost:3000/v1/ops/projector-health` (port = `BIND_ADDR`);
2. re-upload a previously imported document — it must answer **202 with a new
   job id** (the dedup reset proof).

Known provenance limit: `ai_import.projection_ai_import_mapping` does not record
`episode` (episode groups only report a count, #763), so import-created episodes
are resolved **heuristically** from the job's `block_id` plus `created_at`
recency. The report states how many episodes the heuristic attributed.

Because that heuristic reads the job rows, the tool writes an `episode`
provenance row for every episode whose delete **failed** before it deletes the
job rows — otherwise the target would be undiscoverable on a re-run. Those
retained rows are consumed by the next run and removed once the delete succeeds.

**Retired event variants make a stream unreplayable.** A dev store written
before a domain cut can hold events the current code cannot deserialize (the
pre-split `CostumeBeatAdded` on a `scene` stream, the retired `costume` photo
variant). The aggregate actor panics while resyncing such a stream and takes the
shared command service with it; the tool rebuilds the service, records the
aggregate as a **failure** and continues, so the rest of the reset still runs —
but that aggregate stays in the read model and the run exits non-zero with
"the reset is PARTIAL". Re-run after the store is cleaned, or use
`--level business` (which wipes the store instead of replaying it).

### Level `business` (full business reset, configuration preserved)

SierraDB 0.3.1 has **no** delete command (`FLUSHALL`, `FLUSHDB`, `KEYS`, `SCAN`,
`EDELETE` all answer `-INVALIDARG unknown command`), so a selective "delete the
business streams, keep the configuration" is impossible at the store level. The
event store is emptied by dropping its data volume, and the configuration is
exported → wiped → replayed around that:

```bash
# 1. stop the API (the script refuses to run while /v1/health answers)
task dev:reset -- business        # export → pg_dump + volume tarball
                                            # → drop volume → wipe → replay
# 2. start the API again
set -a; . ./.env.local; set +a; cargo run -p api
# 3. assert the post-conditions (fails unless the API is reachable and the
#    projector health is green — set OPS_ADMIN_SUBS=<sub> if the ops endpoint
#    answers 403 for your dev user, see below)
task dev:reset -- verify
```

The script's phases map onto the binary one-to-one:

| Step | Command |
|---|---|
| export keep-list + pricing + manifest | `reset-dev-data --level business --phase export --env dev` |
| database backup | `docker compose -f docker-compose.dev.yml exec -T postgres pg_dump -U postgres breakdown` |
| event-store backup | `docker run --rm -v <volume>:/data:ro -v <backup>:/backup alpine:3.20 tar czf /backup/sierradb-data.tgz -C /data .` |
| empty the event store | `docker compose stop sierradb && docker volume rm <volume> && docker compose up -d sierradb` |
| wipe read model + buckets | `reset-dev-data --level business --phase wipe --env dev` |
| replay keep-list | `reset-dev-data --level business --phase replay --env dev` (asserts the count and writes `replay-report.json`) |
| verify | `reset-dev-data --level business --phase verify --env dev` |

`--skip-volume-reset` re-runs the wipe/replay half without dropping the volume
(e.g. after a failed wipe).

Two details the script handles for you, both learned the hard way:

- **A stopped container still references its volume.** `docker compose stop
  sierradb` is not enough — Docker refuses to remove a volume that *any*
  container references, so the script removes the stopped container
  (`docker compose rm -f sierradb`) before `docker volume rm`, and reports the
  referencing containers if one is left.
- **The replay needs a genuinely empty store.** SierraDB runs in strict
  versioning mode and rejects `EXPECTED_VERSION any` (`-INVALIDARG`), so every
  replayed event is appended with an explicit expected version (`EMPTY` for the
  first event of a stream, `EXACT(n-1)` afterwards). Replaying into a store that
  still holds events therefore fails loudly instead of duplicating history.

`--skip-payload-purge` continues when the AI payload objects cannot be purged.
Without it a failed purge **aborts** the run before the job rows are deleted:
those rows are the only place the object handles are recorded, so deleting them
would leave unreachable garbage. The wrapper forwards the flag to the `business`
wipe phase (where the purge happens) and to the `imports` run.

#### An empty keep-list is refused, and the destructive window restores itself (issue #810)

On 2026-11-03 this level destroyed the AI configuration (the Decision Model and
the credential binding included) and **both runs exited successfully**. Two
independent defects combined; all four guards that close them are below.

- **An export may not be empty while the projections hold rows.** When a keep
  category (`ai_config`, `settings`, `membership`) holds projection rows but its
  streams carry **no** events, the export aborts *before* anything is dropped:
  that combination is only explainable by an already-emptied event store, and
  replaying it would append nothing. The check runs **per category** — an
  eventless `ai_config` next to a non-empty `settings` is refused just as well.
  The override is explicit —
  `task dev:reset -- business --allow-empty-keep-list` — and an
  **interactive** run then asks for the stricter phrase `business-empty`
  instead of `business` (`--yes` skips every prompt, by design).
- **An export never overwrites a keep-list that still holds events.** After a
  failed replay *plus* a failed automatic restore the keep projections are empty
  too, so a re-run would export `0 events` straight over the only remaining copy
  of the configuration; the export refuses that and asks the operator to move the
  file aside (or pass `--allow-empty-keep-list`).
- **The pre-drop output names the event counts, not just the row counts.**
  `plan --level business` (best effort — it still works with SierraDB stopped),
  the export phase, and the wrapper (which re-reads `<backup>/keep-list.json`
  right before the volume goes) print `keep ai_config … 0 event(s)` plus a
  `WARNING` line when every count is zero.
- **The replay asserts its own result.** `--phase replay` compares what it
  appended against the export, re-reads every keep stream, and writes
  `<backup>/replay-report.json` (per stream `expected`/`appended`, the totals,
  a timestamp and the consuming export's `created_at`). A mismatch is a
  `FAILURES` entry, a non-zero exit and a printed recovery command naming the
  backup path.
- **`verify` compares against that receipt.** A missing, stale (belonging to a
  different export) or short `replay-report.json` fails the run, so a *later*
  post-loss export can no longer pass as the original one.
- **The wrapper restores the keep-list itself.** From the volume drop until the
  replay succeeded, any non-zero exit — including **SIGTERM/SIGHUP** (`kill`, a CI
  timeout, a closed terminal; the script turns them into exit 143/129 so the EXIT
  trap actually sees a failure) — triggers one automatic restore: the volume is
  recreated, the keep-list is replayed again, and the script still exits non-zero
  telling the operator the reset did **not** complete. An empty event store is
  never a state `task dev:reset -- business` leaves behind silently.

#### Manual fallback: replay `<backup>/keep-list.json` by hand

If the automatic restore itself fails (no docker, a stuck volume, a missing
backup directory), the wrapper prints the exact recovery commands. They are:

```bash
cd backend
set -a; . ./.env.local; set +a    # DATABASE_URL / SIERRADB_URL — the guard refuses without them
docker compose -f docker-compose.dev.yml stop sierradb
docker volume rm backend_sierradb_dev_data      # or: docker volume ls | grep sierradb
docker compose -f docker-compose.dev.yml up -d sierradb
cargo run --quiet -p api --bin reset-dev-data -- \
  --level business --phase replay --env dev --yes \
  --backup-dir backups/reset-<timestamp>        # holds keep-list.json
```

The replay needs a **genuinely fresh** store (strict versioning rejects a stream
that already has events), so drop the volume again if a partial replay already
appended something. Starting the API afterwards rebuilds the keep projections
from the replayed events, and
`task dev:reset -- verify --backup-dir backups/reset-<timestamp>`
asserts the post-conditions — including the comparison against the recorded
`replay-report.json`.

**What survives:** the `ai_config`, `settings` and `membership` streams (same
stream ids, same events, replayed verbatim), the `ai_model_pricing` rows
(exported for the backup but deliberately never deleted — the cost snapshot
depends on them), and **Vault** (never touched: the `settings` → Vault
credential bindings stay resolvable because the settings stream keeps its id).
The keep projections are not restored by hand: the projector checkpoints are
cleared too, so the replayed events rebuild them exactly like a fresh boot.

**The membership rows survive, their blocks do not.** `membership` is in the
keep-list, but it is block-scoped and the blocks are business data — after a
`business` reset the replayed membership rows point at block ids that no longer
exist. They keep the dev user's *credential role* gate satisfied, but an import
still needs a real block: create a season + block (or re-run
`task dev:bootstrap-dev-credential-role` once a block exists) before
uploading. Membership for a *new* block has to be granted again.

`--phase verify` is read-only and never prompts. It **fails** (non-zero exit)
when a business projection still holds rows, a keep stream is missing events, the
replay receipt (`replay-report.json`) is missing or does not match the export and
the store, a keep projection was not rebuilt, `ai_model_pricing` is empty, the API
is unreachable, or the projector health is not green — a reset is only "done" when
all of that holds. The projector-health endpoint is the deployment-scoped ops
surface (#409), so a dev user needs `OPS_ADMIN_SUBS=<sub>` (or an `ops_admin`
membership) to let `verify` assert it.

**Post-conditions** (asserted by `--phase verify`, plus the API checks in step 3):

- every business projection count is 0;
- every keep stream still holds its exported events;
- `<backup>/replay-report.json` matches the export (same `created_at`, same
expected/appended counts) and the store;
- `ai_model_pricing` is non-empty;
- `GET /v1/ai-import/config/{id}` still returns the provider/model/decision
  triple (the worker resolves the same config);
- re-uploading a previously imported PDF answers 202 with a new job id;
- `GET /v1/ops/projector-health` is green, no lag.

### Safety envelope

- **No HTTP route** — a reset endpoint would be a footgun even behind dev-auth.
- **Prod refusal:** the binary aborts unless `--env dev` is passed, `APP_ENV` is
  `development`/`dev` (or unset), `REQUIRE_IN_TRANSIT_TLS` is not `true`, and
  `DATABASE_URL`, `SIERRADB_URL` **and the object-storage endpoints**
  (`AI_PAYLOAD_S3_ENDPOINT`, `S3_ENDPOINT` — the reset deletes objects there, so
  a local database with a shared bucket would purge someone else's data) resolve
  to a loopback host. The script additionally refuses a non-local docker daemon
  (context **and** `DOCKER_HOST`) and a running API.
- **`--dry-run`** prints the plan; **`--yes`** or retyping the target
  (`host/database`) is required before any write.
- **Backup by default**, `--no-backup` must be typed.
- **Closed keep-list:** `infra::dev_reset::classification` classifies every
  aggregate category as keep or reset in an exhaustive `match`; a new aggregate
  fails the suite until it is classified (a unit test scans the workspace for
  `Entity::category()` literals).
- **Audit line:** every run logs `reset-dev-data audit: … | backup: … |
  failures: …` with mode, target, counts and the backup path.

### Client-side reset (Flutter)

The server reset does not touch the app's local state. **What survives on the
server** — and therefore must survive on the client too — is the AI
configuration: the `ai_config` stream, its id and the credential bindings in
`settings` are exported and replayed by both levels, so the remembered AI-config
id and the remembered provider credentials stay valid. Do **not** clear them.

What goes stale:

- the persisted **business scope** (season/block/episode ids) — and after a
  `business` reset the production structure itself, which has to be created
  again;
- any remembered **import job id** (the job rows are deleted).

The **active-season anchor** (`shell_state.active_season_id@<sub>`), the
persisted **per-season block scopes** and the persisted **per-season episode
scopes** (`breakdown.active_episode_scopes`) all repair themselves: once the
seasons projection has loaded without a referenced season, the client evicts
that season's anchor, its block scope and its episode scope on its own. The
active season's remembered episode is additionally checked against its own
block-scoped episode projection (issue #879, C5 of #809): an episode the loaded
projection does not serve is evicted and its in-memory scope is dropped, so the
chip and the quick-create entries stop pointing at a deleted episode. Every
removal is a compare-and-remove, so a pick made in the meantime survives, and
nothing is evicted while a fetch is loading or has failed.

Nothing in the business scope has to be cleared by hand anymore. Clear the
**Drift** database (projections cache) via `adb shell pm clear <applicationId>`
or a reinstall of the dev build.

`pm clear` and a reinstall wipe **all** app-local state, so they also drop the
locally remembered **AI-config id**: the client keeps that reference in the
secure-storage document `breakdown.ai_import_handoff` (identity-scoped), not in
Drift and not on the server. What survives is the configuration itself — the
`ai_config` stream, its id and the credential bindings live in the backend and
are replayed by the server reset — so recover the reference by re-opening
**Settings → KI** and selecting the existing configuration from the list; no API
key has to be typed again (re-entering it is only needed for a NEW
configuration). A dev-only "clear local cache" action in the app settings,
which would clear Drift and leave secure storage alone, is a possible
follow-up.

The one residual case: a persisted episode whose season STILL exists but whose
block the backend no longer serves answers the episode list with an error (403
/ 404) rather than an empty list, and a failed read is not evidence of absence —
the entry then waits for a later successful read (or a full `pm clear`).

## 14. Decision Model live smoke test (issue #808)

A configured Decision Model `(decision_provider, decision_model)` is scored
through one HTTP call per script chunk against the provider's **System One**
surface (`POST /v1/systemone` on Neuralwatt, `/api/v1/systemone` on EURouter,
`/api/alpha/decisions` on OpenRouter). Issue #803 fixed the route; issue #808
fixed the request and response bodies — both had been wrong, so every scoring
call answered `400 Invalid request` and the job's `decision_telemetry` read
`{"outcome":"scoring_failed","failed_rows":N}` while the configuration was
perfectly resolvable.

The unit suite pins **our** side of the contract (checked-in provider fixtures
plus request goldens under
`crates/infra/src/ai/testdata/decision_wire/`). Only the live smoke test detects
a **provider-side** schema change, which is exactly the class of failure that
survived a green CI for months.

### Running it

It is `#[ignore]`-gated, needs the network and spends a few hundred input
tokens (a decision model bills **zero** output tokens), so it never runs in the
PR gate. It runs in `.github/workflows/ai-import-nightly.yml` (step "Live
Decision Model smoke", 04:00 UTC, credential from the `DECISION_LIVE_KEY`
secret with `AI_LLM_API_KEY` as the fallback, provider/model from the
`DECISION_LIVE_PROVIDER` / `DECISION_LIVE_MODEL` repository variables), and it
can be run by hand:

```bash
cd backend
# The variables must be part of the cargo process's environment — a plain
# `DECISION_LIVE_KEY=…` on its own line is a shell variable the test never sees,
# and the test would then print its skip line and pass without calling anything.
DECISION_LIVE_KEY=… \
DECISION_LIVE_PROVIDER=eurouter \
DECISION_LIVE_MODEL=clef-flash \
  cargo test -p infra --lib \
    ai::decision_client::decision_client_tests::live_systemone \
    -- --ignored --nocapture
```

`DECISION_LIVE_MODEL` defaults to the selected provider's first **curated** ID
(`clef-flash` for EURouter/Neuralwatt, `cloudflare/clef-flash` for OpenRouter —
its decision models are provider-qualified). An unrecognized
`DECISION_LIVE_PROVIDER` is a hard error, never a silent fallback to EURouter:
with the EURouter key configured a fallback would pass and read as "that
provider was verified". The test prints one line per answer kind; a `400` fails
it with the provider's own `details[].path`.

Without `DECISION_LIVE_KEY` the test prints a skip line and returns: a CI job
that wires the variable conditionally can therefore run the command
unconditionally.

### What it asserts, and what a failure means

It posts one question of each kind (`noul`, `score` with the canonical
5-level ladder, `choice` with the continuity options) in one body and requires:

- `200` with a parsed envelope — a `400` fails the test **with the provider's
  own `details[].path`**, which names the offending field;
- a finite `noul` probability;
- one `score` probability per ladder level (the mass comes from
  `probabilities`, not from the scalar mean);
- a non-empty `choice` distribution.

A failure means the provider's contract moved. Capture the failing body, add it
to `crates/infra/src/ai/testdata/decision_wire/`, fix the adapter, and note the
new probe date in the `decision_client` module docs — do **not** relax the
assertions.

### Cross-provider status

EURouter proxies the System One surface Neuralwatt hosts, and the three bodies
above were probed against EURouter on 2026-11-03. Neuralwatt and OpenRouter are
**not** verified against these bodies in this change: if a provider answers with
a different envelope, the adapter grows **one shape per provider** rather than a
lowest-common-denominator body. Run the smoke test per provider with the matching
`DECISION_LIVE_PROVIDER` before relying on that provider's Decision Model.

### Reading a failed import

`ai_import.ai_import_job.decision_telemetry` is the honest signal (issue
#767): `outcome = scoring_failed` plus `failed_rows` counts the rows the pass
could not score. The scoring pass is deliberately **non-fatal** — the extraction
job still succeeds and the preview rows simply carry no stars — so a red
telemetry field is the only place this shows up. The worker log line to grep is
`ai-decision: scoring pass failed after the bounded quick retry`.

## 15. AI import answers `ai-import.target-missing` (issue #829)

An AI import job may legitimately exist **without** a target block: an upload
that sends `X-Declared-Season` and no `X-Active-Block` starts a block-less job
whose target season is known (it is the upload's authorization scope) while the
block is attached later — from the block the script states, or by hand on the
preview screen (ADR-039).

An apply on such a job is refused with `409 ai-import.target-missing` (S1
extension `season_id`), and that refusal is **correct**, not an outage:

1. Open the job's preview. The block-scope line carries the attach actions
   ("Aus Skript übernehmen – Block N", "Block N anlegen", "Zielblock wählen").
2. Attaching calls `PUT /v1/ai-import/jobs/{id}/target` with `{block_id}`. It is
   set-once: the same block repeated is an idempotent `200`, so a retry after a
   timeout is safe and must not be "fixed" by clearing the column.
3. Then apply.

Diagnose a stranded job with SQL (read-only):

```sql
SELECT id, status, block_id, target_season_id, target_season_number,
       target_block_number, accept_as_is IS NOT NULL AS applied,
       updated_at
FROM ai_import.ai_import_job
WHERE id = '<job-id>';
```

- `block_id IS NULL AND applied = false` → the target is simply not chosen yet;
  the preview action attaches it.
- `409 ai-import.target-immutable` with `existing_block_id` → a block is already
  attached (another device won); nothing is broken. With `applied: true` the
  apply already recorded rows, so the target is frozen by design: a different
  target needs a **new import**. Do not move it with SQL — the episode rows and
  the apply idempotency mapping are bound to the old block.

**Dev data reset interaction:** `task dev:reset --` (`devtool reset`) clears the
business scope (season/block/episode ids) and any remembered import job ids, so
a job referenced by an old client screen answers `404`. The *keep* rules are
unchanged (AI config + credential bindings stay), and the reset never
resurrects a target.

## 16. AI provider breaker health (issue #871)

The AI import pipeline keeps a **durable circuit breaker per `(provider, model)`
pair** in `ai_import.provider_health`. While a pair is not `closed`, no job of
that pair is claimed: the paid call is never started, and the retry budget is
never charged.

**What the states mean**

| `state` | Meaning | Claims admitted |
|---|---|---|
| `closed` | The endpoint answers; the normal state | yes |
| `open` | `AI_IMPORT_BREAKER_FAILURE_THRESHOLD` consecutive retryable provider failures (default 3); waiting for the probe at `retry_at` | **no** |
| `half_open` | A probe (or a paid call) is in flight for the pair | **no** |

`expired` is **not** a breaker state — it is a *job-hold* marker written by the
expiry (see below) so the client can tell "the provider never came back" from
"your retries are used up".

### The three operator queries

**1. Is a breaker open, since when, and when is the next probe?**

```sql
SELECT provider,
       model,
       state,
       consecutive_failures,
       flap_count,
       opened_at,
       closed_at,
       retry_at,
       last_failure_at
FROM ai_import.provider_health
WHERE state <> 'closed'
ORDER BY retry_at NULLS FIRST, provider, model;
```

`flap_count` escalates the open window (`min(60 s · 2^flap, 30 min)`), so a
provider that answers one probe and fails again settles at one probe per 30
minutes instead of oscillating.

**2. Which jobs are held right now, grouped by pair?**

```sql
SELECT breaker_provider,
       breaker_model,
       count(*)                                             AS held_jobs,
       min(next_attempt_at)                                 AS next_probe,
       min((provider_hold ->> 'hold_deadline')::timestamptz) AS first_deadline
FROM ai_import.ai_import_job
WHERE provider_hold IS NOT NULL
  AND (provider_hold ->> 'state') IN ('open', 'half_open')
GROUP BY breaker_provider, breaker_model
ORDER BY held_jobs DESC;
```

A held job is `failed` with **`retries` unchanged** and **no attempt row** — that
is the difference between "we waited" and "your document failed". It
dead-letters at its own `hold_deadline` (`AI_IMPORT_MAX_PROVIDER_HOLD_SECS`,
default 6 h, measured from the first hold of the series) with
`provider_hold.state = expired`.

**3. Chunk-store size and resume points for a job under investigation**

Workstream B adds `ai_import.ai_import_job_chunk`; until then a job's resume
point is always 0 and `provider_hold.chunks_done` is `0`. Once the store ships,
`SELECT count(*) FROM ai_import.ai_import_job_chunk WHERE job_id = $1` is the
number of chunks already paid for.

### 4. What the USER sees (issue #942 W4), and how to reproduce it

`GET /v1/ai-import/providers/{provider}/health?model=` answers the same facts for
one caller, with **that caller's own** Vault binding (the background probe uses a
donor job's key — never this one):

- `credential_configured` — does the caller have an active binding for the
  provider (a missing/foreign/unreadable binding answers `false`, never an error);
- `probe_status` — `usable` / `not_usable` / `unknown` from the zero-token
  `/key` preflight (60 s cached per user + provider + Vault binding);
- `budget` — three-valued: `null` (the provider reports no budget read),
  `{"remaining": null}` (no limit configured), or a real figure;
- `breakers` — the `(provider, model)` rows above, with `trial_granted` instead
  of the raw `trial_job_id` (which may name another user's job).

Reproduce a user's view for a given subject (the handler's own reads):

```sql
-- The caller's bindings (one row per configured provider/model)
SELECT c.id, c.provider, c.assistant_model, c.image_model, c.vault_key_id,
       c.decision_provider, c.decision_model, c.decision_vault_key_id
  FROM ai_import.projection_ai_config c
 WHERE c.user_id = '<sub>' AND c.revoked = false;

-- …and the pair rows that answer `breakers`
SELECT provider, model, state, consecutive_failures, flap_count, retry_at,
       trial_job_id IS NOT NULL AS trial_granted
  FROM ai_import.provider_health
 WHERE provider = '<provider>'
 ORDER BY model;
```

A held job whose `last_error` names `ai-import.provider-quota-exhausted` means the
account cannot pay (issue #942 W3) — that is **not** an outage, so no probe will
"recover" it and the fix is a top-up, not patience.

### Log markers

Every transition logs `tracing::warn!` with the literal marker

```
#871 provider breaker
```

and the fields `provider`, `model`, `state`, `consecutive_failures`, `retry_at`,
`flap_count`. Grep for it to reconstruct an incident:

```bash
kubectl logs deploy/api | grep '#871 provider breaker'
```

Additional markers: `#871 probe: …` for probe outcomes (including the discarded
stale-lease case) and `#871 provider breaker: materialized holds …` when the
sweeper held jobs the open-time write could not reach (a job enqueued while the
breaker was already open).

### What an operator should and should not do

- **Do nothing while the breaker is open and the probe is scheduled.** That is
  the system working: the wait is free, and the probe re-checks the endpoint for
  the price of one catalog read.
- **Do not delete the breaker row to "unstick" a pair.** Deleting it closes the
  breaker without a probe, so every held job of that pair is claimed again at
  once and re-pays the outage. If you must force recovery, close it deliberately
  (`UPDATE … SET state='closed', retry_at=NULL, closed_at=now()`) and say so in
  the incident log — the held jobs then resume on their own `next_attempt_at`.
- **`GET /v1/health` deliberately carries no provider check.** It is
  unauthenticated with a 2 s per-check timeout, and a provider probe needs a
  vaulted credential. The breaker row plus the log marker are the surface.

### Kill switch

`AI_IMPORT_BREAKER_ENABLED=false` makes the workers consult no health state and
the claim predicate never filter — exactly the pre-#871 behaviour. It does not
delete existing rows, so re-enabling resumes with the verdicts as they were.
`AI_IMPORT_PROVIDER_SWEEP_ENABLED=false` stops the sweeper (and with it the
probe and the hold expiry — **only** for a diagnosis window: without the
sweeper, holds never expire and an open breaker never closes).

## 17. Attributing an AI-import apply (issue #900)

A 49-scene apply takes ≈7 minutes, and neither obvious story survives arithmetic:
~740 appends are single-digit seconds at the measured group-commit rate, and ~1,100
Postgres writes at 0.34 ms are under one. The remaining time is **latency × chain
length**, so it has to be attributed before anything is optimised — a fix chosen from
taste would have been aimed at the payload, which is not the problem.

### M1 — where the per-row Postgres time goes

Every mapped aggregate of an apply costs one `reserve` (insert-if-absent) and one
`insert` (confirm). Both now sample the pool gauges *before* the connection is
requested, acquire the connection explicitly and log the two halves separately,
because the app pool (20) is shared with 16–18 projectors and sagas — and the
apply *creates* the projection backlog those projectors write. Every line carries
`job_id`, so concurrent applies can be told apart.

The API logs with `tracing_subscriber::fmt` (plain text with ANSI colour codes, not
JSON), so the fields are stripped and re-emitted as TSV. Do **not** reach for `jq`:
there is no JSON layer and no `RUST_LOG` filter, and a single run writes ~130 MB of log.

```sh
grep "AI import mapping write" api.log \
  | sed -nE 's/\x1b\[[0-9;]*m//g; s/.*AI import mapping write job_id=([^ ]+) operation="?([a-z]+)"? histogram\.mapping_acquire_duration=([^ ]+) histogram\.mapping_statement_duration=([^ ]+) pool_size=([0-9]+) pool_num_idle=([0-9]+).*/\1\t\2\t\3\t\4\t\5\t\6/p'
```

That yields `job_id  operation  acquire_s  statement_s  pool_size  pool_num_idle` per
write. Filter on column 1 (`job_id`) when several applies ran concurrently, then sort
column 3 (`sort -k3 -g`) for acquire p50/p95 and column 4 (`sort -k4 -g`) for statement
p50/p95. `scripts/bench-apply-attribution.py` does exactly that for you — it runs a
whole A/B and prints both percentiles per mode (§ "M4" below).

The same numbers arrive summed per run in the apply's own summary line
(`"AI import apply row phase finished"`), which is what decomposes `row_ms_avg`:

| Field | Meaning |
|---|---|
| `mapping_reserve_ops` / `mapping_insert_ops` | how many of each call that run issued |
| `mapping_acquire_ms_total` / `mapping_statement_ms_total` | the phase's summed wait vs. summed statement time |
| `mapping_acquire_ms_per_row` / `mapping_statement_ms_per_row` | the same, divided by `rows` — the part of `row_ms_avg` each explains |
| `db_pool_size` / `db_pool_num_idle` | the pool gauges measured when the last write entered `pool.acquire()`, or `0` when every row was cache-served |

**Reading it.** `acquire_ms_per_row ≫ statement_ms_per_row` with a low `num_idle` means
the apply is queuing behind projection catch-up, not writing slowly — the lever is a
separate pool (or a batched confirm), never a "faster query". The reverse means the
statement itself is the cost, and the write-path cost model (ADR-016 §6) applies.

### M2 — how many appends the run actually issued, and how many collided

A run's mapping rows imply ≈740 appends (552 mapped-aggregate appends, plus one
`AssignCharacter` per scene/figure pair and ~50 ADR-036 claim appends). The same summary
line now carries the number the store actually saw:

| Field | Meaning |
|---|---|
| `event_appends` | store append calls (`EMAPPEND` + ADR-036 `EAPPEND`) issued during the row phase, **conflict retries included** |
| `appended_events` | events persisted by successful appends (one append may carry several; rejected appends add zero) |
| `append_conflicts` | appends answered `WRONGVER` (aggregate `EMAPPEND` retries and racing ADR-036 claim `EAPPEND`s) |
| `event_appends_per_row` | `event_appends` ÷ `rows` |

**Reading it.** `event_appends` far above ≈740 (the issue uses >1500 as the threshold)
means duplicate writes — idempotent re-dispatches that still append — and the lever is to
cut them at the source, not to make the store faster. Many `append_conflicts` means racing
writes (several rows creating the same episode, say), and the lever is to dedupe or order
them instead of relying on the resync-and-retry path.

**Caveat — read this before quoting the number.** The counters live in the store crate and
are **process-wide**: an append happens inside an actor's own task, so no per-call handle
reaches it without changing the public dispatch surface for a measurement. The delta over
the row phase is therefore *this run* on a quiet instance and an **upper bound** with
unrelated write traffic in the window. Cross-check it against `mapping_reserve_ops` /
`mapping_insert_ops` from M1, which are effectively run-exclusive.

### M3 — the lever: read-model writers get their own pool

Both measurements exist to pick a lever, not to be admired. The lever now in place is the
one the decision table names for the "pool wait dominates" row: the read-model writers no
longer draw from the pool the apply uses.

| Pool | Env knob | Default | Serves |
|---|---|---|---|
| app | `DATABASE_MAX_CONNECTIONS` | 20 | HTTP handlers, every handler-side read-model query, the AI-import queue/workers **including the apply**, the GC schedulers, the reservation reaper |
| projector | `PROJECTOR_DATABASE_MAX_CONNECTIONS` | 20 | the read-model consumers — 16 aggregate projectors + 13 audit projectors (`spawn_all_audit_projectors`) + the season-seeding event reactor — i.e. only code that writes the read model from events |

Each pool carries its role as the Postgres `application_name`, so the split is visible
without reading this runbook again:

```sql
SELECT application_name, state, count(*)
FROM pg_stat_activity
WHERE datname = current_database()
GROUP BY 1, 2 ORDER BY 1, 2;
```

`breakdown-api` is the app pool, `breakdown-projector` the projector pool.

**Sizing rules (both must hold).**

1. The projector pool must be **at least as large as the single pool it replaced** (20).
   The projector side then never has fewer connections than before the split, which is what
   makes "projector lag must not get worse" true by construction. There are 30 read-model
   consumers today (16 aggregate projectors + 13 audit projectors + the seeding reactor), so
   a pool of 30 removes intra-projector queuing entirely — never go below 20. A value of
   `1..19` is therefore rejected at boot and replaced by the default 20 (warn line, same as
   an unparsable value); `0` is not a smaller pool but the A/B switch documented below.
2. The **sum** of all client pools plus the migrator's single boot connection must stay
   below Postgres' `max_connections`. The defaults (20 + 20 + 1) leave headroom under the
   usual 100; raise `max_connections` before raising either knob.

**A/B switch for the pending attribution.** The decision-table row is still *not* measured
on real data: the 49-scene apply that fills it in needs the M1/M2 lines from a real run
(see above). To make that measurement possible on one machine without a rebuild, setting

```
PROJECTOR_DATABASE_MAX_CONNECTIONS=0
```

keeps the pre-M3 topology — read-model writers share the app pool — and the boot log says
so. Compare `mapping_acquire_ms_per_row` / `mapping_statement_ms_per_row` and the total
apply duration between the two modes. This is a **measurement setting**; leave it unset in
a deployment.

**Each mode needs its own first apply.** The apply is idempotent by design: `reserve` is
insert-if-absent and `insert` is a conditional update, so a preview that has already been
applied finds its mapping rows in `ai_import.ai_import_mapping` and skips the work instead
of repeating it — the second run then reports fewer `mapping_reserve_ops` /
`mapping_insert_ops`, an acquire time near zero (nothing queues, because little is written)
and a shorter duration, which is not the same job measured twice. So the comparison is only
valid when both modes run a **newly created preview against fresh event-store and Postgres
state** (reset both, or use two freshly seeded previews on the same host). Check the
equivalence before quoting the numbers: `rows`, `mapping_reserve_ops` and
`mapping_insert_ops` must match between the two runs; if the second run reports fewer ops,
it was served from the mapping cache and its timings say nothing about the pool.

**Checking that projector lag did not get worse.** The split moves connections, it does not
change what the projectors write. Verify with the signals that already exist:

- the `sierradb_event_checkpoints` progress (per-partition, §8 "Inspecting the dead-letter
  queue" shows the same query shape) — it must keep advancing at the pre-split rate;
- `GET /v1/ops/projector-health` — `dead_letter_count` must not increase (§8);
- the projector's own `PostgresProcessor` error/warn lines must stay quiet: a self-inflicted
  pool starvation surfaces as acquire timeouts there, not as an apply slowdown.

A row phase that now shows `mapping_acquire_ms_per_row` near zero with an unchanged total
`row_ms_avg` is the honest negative result: the pool was not the bottleneck, and the lever
for that run is the next row of the decision table (batched confirms, duplicate writes, or
the store's append tail) — not a bigger pool.

### M4 — the measurement: both halves, one host, one plan

The two measurements exist to pick a lever. `scripts/bench-apply-attribution.py` runs the
A/B that picks it: a throwaway `postgres:16-alpine` + `tqwewe/sierradb:0.3.1` pair on spare
ports (dev volumes untouched, `tqwewe/sierradb` pinned, `SIERRA_SYNC.IDLE_INTERVAL_MS=4` as
in compose), a 49-scene `ScriptContext` seeded through the `test-support` fixture route, then
`POST /apply` — once with `PROJECTOR_DATABASE_MAX_CONNECTIONS=0` (pre-M3 topology) and once
with `20` (M3). Fresh store per half, because the apply is idempotent-convergent.

The seed is **block-scoped and season-authorized**: the fixture resolves the block from the
projection and requires an active costume-dept role in the block's season, so on a fresh
store the first attempts legitimately answer `404`/`403` while the block row and the season's
bootstrapped membership land — the script retries (a refused attempt writes nothing).

The script also refuses to measure anything but its own process: ownership of `--api-port` is
proven from `/proc/net/tcp` (the child must hold the LISTEN socket *now*, which a process in
its shutdown sequence no longer does), every request travels on the single connection opened
under that ownership, and losing that connection ends the run. The guards are Linux-only by
construction (`procfs`), which matches the measured host, and they are covered by
``task dev:bench-apply-test`` (CI job `bench-script-guards`).

```bash
cd backend
python3 scripts/bench-apply-attribution.py --mode both      # ~15 min, ~130 MB of logs
```

Measured 2026-11-16 on the dev host (synthetic 49-scene plan: 49 scenes, 107 looks, 347
garments, 4–5 day groups; two runs per half):

| Signal | unsplit (`=0`, pre-M3) | split (`=20`, M3) |
|---|---|---|
| wall, dispatch → done | **348 s / 352 s** | **15 s / 15 s** |
| row-phase `elapsed_ms` | 345 230 / 346 784 | 9 308 / 9 308 |
| `row_ms_avg` / `row_ms_max` | 44 674–45 149 / 57 039–61 205 ms | 1 337 / 1 584 ms |
| `mapping_acquire_ms_per_row` | **43 860–44 375 ms** | **27 ms** |
| `mapping_statement_ms_per_row` | 168–188 ms | 135 ms |
| per-write acquire p50/p95 | **1 967/2 003 ms** (1 973/2 004) | **0.5/1.7 ms** |
| per-write statement p50/p95 | 4.3/8.1 ms | 4.1/9.2 ms |
| pool `size`/`num_idle` at last write | **20 / 0–1** | 10 / 8 |
| `event_appends` | 1 178 | 831 |
| `append_conflicts` | 0 | 0 |
| mapping writes (reserve/insert) | 1 722 | 1 372 |
| store append p50/p95 | 14.7/41.9 ms | 44.0/75.2 ms |

**Decision (the issue's table, first row).** Pool wait dominated by two orders of
magnitude: 43 860–44 375 ms acquired per row against 168–188 ms of statement time (≈264×),
with the pool gauges pinned at `num_idle = 0` and a per-write acquire p50 of ~2 000 ms —
while the statement itself measured 4.3 ms. The lever is therefore **the separate
projector pool** (M3), not a faster query, and it was measured, not assumed:

- acquire per row: **44 375 ms → 27 ms** — the clean signal, two orders of magnitude;
- wall: **348 s → 15 s** (≈23×), but **not a matched-workload comparison**: the unsplit
  runs also issued ≈40 % more appends (1 178 vs. 831) and 25 % more mapping writes
  (1 722 vs. 1 372), so part of that ratio **may reflect** the row-step retry effect
  described below — it is a candidate explanation, not a proven one — rather than the
  pool. Quote it as "≈23× on the runs as measured", never as the isolated pool effect:
  for the pool alone the acquire-per-row line above is the number;
  statement per row barely moved (168 → 135 ms), which is the point — the query was never
  the cost, so an "optimised query" would have changed nothing;
- the pool at the last write went from `20 / 0` (saturated) to `10 / 8` (idle headroom).

**Not triggered by this run**, and that is a result too: `event_appends` = 831 (the issue's
duplicate-write threshold is >1 500), `append_conflicts` = 0 (no `WRONGVER`), so rows 2 and 4
of the decision table (cut duplicate writes / dedupe racing writes) are not indicated by
these numbers.

**One observation worth its own look before the next lever.** The unsplit runs issued
1 178 appends and 1 722 mapping writes for the same plan the split runs applied with 831
appends and 1 372 writes — ≈40 % more append calls while starving, with zero version
conflicts. An idempotent re-dispatch appends again (that is exactly why M2 counts appends
rather than dispatches), so the likely reading is row-step retries under pool starvation; it
is a candidate explanation, not a proven mechanism. The store's own append p50 in the split
regime (44 ms) is the append tail of ADR-016 §6 / #901, not this issue.

**Limits of this measurement** (state them whenever quoting it): the plan is synthetic, so
compare runs of this script with each other — never the real 7-minute job from the issue
against a synthetic second; one host, one Postgres, one SierraDB, single-node, so absolute
wall times are machine facts, not product promises; and payload blobs land in the dev Garage
bucket — the script deletes its seeded job (and with it the source/preview blobs) before it
takes the throwaway database down, because the payload GC selects candidates from that very
database and could never collect them afterwards.

**If that delete did not happen** (the script prints `! seeded job left behind`), the recoverable
step depends on whether the throwaway database still exists:

* `--keep`, or a run that died before `stack.down()`: the row still exists in that stack's
  Postgres, but the script always stops the API process (`--keep` retains the containers, not
  the child), so restart one against the retained database and event store —
  `DATABASE_URL=<throwaway pg url> MIGRATOR_DATABASE_URL=<throwaway pg url>
  SIERRADB_URL=<throwaway sierra url> BIND_ADDR=127.0.0.1:<port>
  cargo run --bin api --features api/test-support` — both connection URLs, never only
  `DATABASE_URL`: a shell-exported `MIGRATOR_DATABASE_URL` otherwise runs the boot migrations
  against whatever database that names (the same trap the benchmark guards against). Then
  `DELETE /v1/ai-import/jobs/{job_id}` removes the row and both blobs. The stack's URLs are the
  ones the run printed (`--pg-port` / `--sierra-port`), and the retained Postgres container is
  reachable as long as it is not removed;
* after the default teardown the database — and with it the only record naming the job — is
  gone, so **no job endpoint can retry it**: the two objects must be deleted directly in the
  payload bucket (`AI_PAYLOAD_S3_BUCKET`, default `ai-import-payloads`) at
  `ai-import/<job_id>/source` and `ai-import/<job_id>/preview`, with the job id the run
  printed right after seeding (`fixture job <uuid>`) — `discard_seeded_job` repeats it on
  failure, together with those two keys. That is the only path that still reaches them.

## 18. AI import vision egress: switching providers & the ZDR attestation (ADR-041 `D2`, issue #968)

Multimodal shooting-schedule extraction renders each PDF page to a PNG and sends it to ONE
configured provider. Because an unpublished schedule is confidential production IP, the call is
gated by `vision_egress_policy` **before any image is serialized** (ADR-041 `D2`): a provider may
only receive page images when it declares Zero Data Retention, no training on inputs, and EU data
residency. The gate is fail-closed — an undeclared provider is rejected, never "tried once".

### Declared providers (verified 2026-11-25)

| Provider key | Policy | Notes |
|---|---|---|
| `eurouter` | compliant | The original endpoint; historically unstable, which is why the alternatives exist. |
| `scaleway` | compliant, **one accepted exception** | Paris/France; ZDR is the policy default. Documented exception (accepted under ADR-041 `D2.1` → "Accepted exceptions"): on Serverless — i.e. our tier, synchronous calls included — requests on the misuse/error path (the provider's example is a `500`, quoted as `~1 in 10^6`) may have their full content held up to two weeks for triage. The policy names no closed list of triggers, so nothing here is exempt from it either. |
| `ovhcloud` | compliant | EU-only infrastructure; retention limited to billing/ops metadata. |
| `nebius` | **fail-closed until attested** | ZDR is the organization-level `ZDR Mode` switch — see below. Residency caveat (same ADR section): any retained copy is EU (`Finland`), but public endpoints show `Region: Global` and the processing location can change without notice — a guaranteed processing region needs a Dedicated Endpoint (not wired). |
| `openai`, `gemini`, `openrouter`, `neuralwatt`, `opencode`, `opencode-go` | rejected | Text-only providers from the vision path's point of view. |
| `ollama` | compliant | Local, zero egress. |

### Switching the schedule import to another provider (no deploy)

1. The key belongs to the SETTINGS credential of the caller (`ADR-027`); the AI config stores only
   the opaque `vault_key_id`. Create a new AI configuration with the target `provider` + `model`
   through the client (AI config screen) — or update the existing one: a provider change requires a
   fresh key reference for that provider (`422 ai-config.provider-mismatch` otherwise).
2. Pick a curated model of that provider (`GET /v1/ai-import/providers/{key}/models`), e.g.
   `qwen3.5-397b-a17b` (Scaleway), `qwen3-vl-30b-a3b` (OVHcloud), `Qwen/Qwen3.8-27B` (Nebius).
3. The `#871` breaker, the provider watch, the pricing snapshot and the page-streaming loop are
   keyed on `(provider, model)`, so saving the new configuration re-points the **breaker pair** of
   every `pending`/`failed` job (`restamp_user_breaker_pair`) and the next claim of that job uses
   the new pair.
4. **Saving does NOT bring the retry forward.** `restamp_user_breaker_pair` updates
   `breaker_provider`/`breaker_model` only — it never touches `next_attempt_at`. A held job keeps
   the instant written when it was held, which is the OLD pair's breaker probe time
   (`(provider_hold ->> 'until')`, bounded by the breaker's 30-minute escalation cap, section 16),
   and the claim predicate refuses it until then. So a job saved at `10:00` whose old probe was
   `10:25` is claimable at `10:25`, not at `10:00`. There is **no** documented "run now" action, and
   re-uploading the same document is not one either: `dedup_key` is `(user, kind, format, digest)`,
   so the same file returns the same held row. Read the instant with the section-16 query
   (`min(next_attempt_at)` per pair) and wait it out — the hold vanishes at the claim, not at the
   save.

### Nebius: the one deployment prerequisite

Nebius Token Factory's no-training and EU-residency guarantees hold for every account, but **ZDR
is an organization-wide switch that is OFF by default** and is only settable by an organization
admin:

1. In the Nebius console: organization settings → **`ZDR Mode`** → enable. It applies to all
   projects of the organization; billing/admin metadata is unaffected.
2. In the Breakdown client's AI config screen, enable **"Zero Data Retention is enabled for this
   account"** (`AiConfig.zdr_attested`, persisted with the config; the vault holds only key
   material). Only then does `vision_egress_policy_for_config` report the ZDR guarantee.
   The attestation describes **one account**, so it is bound to the credential it was given for:
   replacing the config's `vault_key_id` (or the provider, which always needs a fresh key) clears
   the stored attestation unless that same save re-asserts `true`. That is deliberate — the new
   account's `ZDR Mode` is not observable, and an inherited `true` would let page images egress
   under a retention guarantee the account does not provide. A prompt-only edit keeps it.
3. Verify the live catalogue while you are there (Token Factory's `/v1/models` needs the paid key):
   `curl -s https://api.tokenfactory.nebius.com/v1/models -H "Authorization: Bearer $KEY"` must
   list the curated IDs (`Qwen/Qwen3.8-27B`, `deepseek-ai/DeepSeek-V4.1-Flash-1017`). If an ID is
   gone, rotate the curated list (config change) — never point the config at an unlisted model.

**Revoking the attestation re-closes the gate — after projection catch-up, not at the 2xx.** The
PATCH is acknowledged when the COMMAND completes (`AiConfigCommandsImpl::update` → one event-store
append), while the schedule worker resolves its configuration from the read model
(`AiConfigRepositoryImpl::find_worker_config` → `ai_import.projection_ai_config`, which filters only
on `revoked = FALSE` and applies **no** version filter). In the window between the acknowledgement
and the `AiConfigProjector` write, a job that resolves its config can therefore still read the
previous `zdr_attested`. The contract is therefore **per attempt, not per byte**: once the
projection carries the revocation, every attempt that (re-)reads its configuration is refused —
but an attempt that already resolved `true` before the write keeps sending the remaining pages of
that attempt.

The window is wider than one call, so state it precisely: `schedule_worker_tick` resolves the
configuration **once per job attempt** (`worker_loop`) and copies `zdr_attested` into the worker,
which then reuses that same value for **every page request of that attempt**
(`workers::extract_pdf_pages`). A job that already read `true` therefore keeps sending the remaining
pages of that attempt after the projection carries the revocation; the next attempt re-reads the
configuration and, if it reads the projected revocation, is refused.

There is no fixed time bound to quote for the earlier attempt: the per-call figures in
`backend/.github/instructions/ai-import.instructions.md` (≈22 min hosted / ≈28 min Ollama) describe
one attempt's retry budget, not a multi-page job — a job with many pages runs longer, and if the
projection lag outlasts the interval between two attempts, a second attempt can also read the old
value. What the code guarantees is only that no attempt STARTED after the projector wrote sees the
revoked attestation. Stopping an in-flight attempt at the next page would need a per-page read of
the config — deliberately not done: it turns a per-attempt snapshot into a per-page read-model
query.
Confirm what the worker will see before concluding that a revocation did not take effect:

```sql
SELECT zdr_attested, version, updated_at
  FROM ai_import.projection_ai_config
 WHERE id = '<config_id>';
```

The attestation can never open a provider that the policy table rejects (no-training and EU
residency are not attestable).

### Nightly canary: which provider proves the vision path works (issue #974)

The `AI Import Nightly` workflow exercises the page-image path twice: a **zero-token preflight** and
**one paid page** per provider that has a credential. Both are driven by two repository variables and
one secret per provider, and the split between them is the whole point:

| Role | Variable | Default | Verdict |
|---|---|---|---|
| **Must-pass canary** | `AI_VISION_REQUIRED_PROVIDERS` (`vars`) + `AI_VISION_KEY_OVHCLOUD` (secret) | `ovhcloud` | a failure is **red** |
| Advisory second voice | `AI_VISION_ADVISORY_PROVIDERS` (`vars`) + `AI_VISION_KEY_SCALEWAY` (secret) | `scaleway` | a failure is one `WARN` line, run stays green |
| Zero-token reachability | `AI_VISION_KEY_EUROUTER` (secret; falls back to `AI_LLM_API_KEY` when `AI_LLM_PROVIDER` is unset or selects EURouter — `eurouter`, `openrouter_eu`, `openrouter-eu`) | — | `GET {base}/key` only, **never** a paid vision call |
| Not a vision provider | — | — | `nebius` stays out of the matrix until the operator attests `ZDR Mode` (see above) |

**Why `ovhcloud` is the oracle, not the production endpoint.** A nightly must answer *"is our code
correct?"*, so it runs against the most stable cheapest verified endpoint, not against whatever
production happens to use (that is what the text pass guards). `ovhcloud` / `qwen3-vl-30b-a3b` is an
EU-only operator with a 99.5 %-SLA AI-Endpoints product at ≈ $0.0023 per page (measured 2026-11-26 on a
dense multi-row grid: 5 685 in / 2 538 out tokens), and its `/v1/models`
answers **without a credential** — so the preflight that catches a rotated curated ID costs nothing.
That read stays anonymous even when `AI_VISION_KEY_OVHCLOUD` is set: the first recorded run
(2026-11-26) attached the credential and the same endpoint answered `401 "Your token is not allowed to
perform the required actions on any tenant"`, turning a working free check into a red
"catalogue unreachable" for what is really a credential question — and the paid step reports that one
with the provider's own code.
`eurouter` is deliberately *not* the oracle: it is a reseller fronting many upstreams, and using it
as the paid canary made a red nightly ambiguous ("did our extractor regress, or did the reseller have
a bad night?"). Measured on 2026-11-26 — one page of `Drehplan_1.pdf`, both providers:
`ovhcloud` `in=5685 out=2538` → **$0.002324**, `scaleway` `in=5735 out=2729` → **$0.001815**, i.e.
≈ **$0.004 per night / ≈ $0.12 per month** for both. (The issue's `< $0.10/month` budget assumed a
lighter page at ~1.3–2k image tokens / ~600 output tokens; a real grid page carries ~5.7k in and
~2.6k out. Still two orders of magnitude below the text pass.)

**Reading the output.**

- `vision-smoke preflight provider=<key> live_models=<n> curated=<n> status=ok` — the curated IDs are
  present in the live catalogue; nothing was billed.
- `vision-smoke provider=<key> model=<m> page=<n> in=<n> out=<n> ms=<n> cost_usd=<f> rows=<n>` — one
  real page: the line the cost/latency trend is read from. `cost_usd=unknown` means the model has no
  rate card in the smoke, never that the call was free.
- `vision-smoke advisory-degraded provider=<key> code=<problem code> model=<m> page=<n> — …` — an
  **advisory** provider failed or its catalogue rotated. Greppable on purpose: the trend is visible
  without breaking the board. Each occurrence is one line.
- A **required** failure is the test's own error message (`N required vision provider check(s)
  FAILED:` followed by one `provider / model / page / code: detail` line each), so the failing night
  names what to fix.
- `AI_VISION_KEY_… not configured — … SKIPPED (asserted nothing)` — a missing credential skips its
  row and says so; never a silent green.

**Switching the canary.** Set `AI_VISION_REQUIRED_PROVIDERS` (e.g. `scaleway`) and
`AI_VISION_ADVISORY_PROVIDERS` (e.g. `ovhcloud`) as repository variables and provide the matching
`AI_VISION_KEY_<PROVIDER>` secret (upper-cased provider key, `-` → `_`). A provider listed in both
lists is treated as **required** — the stricter verdict wins. Keep `nebius` out of both: its
fail-closed gate is the declared behaviour, and a vision call against an unattested account is an
assertion failure in the smoke, not a finding about the provider.

**Rotation recipe — a curated model disappears from a catalogue** (the preflight reports
`smoke-catalogue-rotated` and fails *red* for a required provider, before anything is paid for):

1. Read the provider's live catalogue. `ovhcloud`'s `/v1/models` answers **anonymously** (and must be
   read that way — attaching a credential turns it into a `401`, see above):

   ```bash
   curl -s https://oai.endpoints.kepler.ai.cloud.ovh.net/v1/models
   ```

   Every other matrix provider's catalogue is **keyed**, so the same read carries the credential it
   belongs to (`AI_VISION_KEY_SCALEWAY` here — the `AI_VISION_KEY_<PROVIDER>` convention, never the
   provider's own docs key name):

   ```bash
   curl -s -H "Authorization: Bearer $AI_VISION_KEY_SCALEWAY" https://api.scaleway.ai/v1/models
   ```

   An unauthenticated read of a keyed catalogue answers `401`, which is *not* evidence that the
   provider rotates IDs — read the failure as a credential question before editing `curated_model_ids`.
2. Pick the replacement ID **from that response** and update `curated_model_ids` in
   `crates/infra/src/ai/provider_registry.rs` plus the `ai_model_pricing` seed for it.
3. Update `VISION_RATE_CARDS` in `crates/integration-tests/tests/ai_llm_smoke_test.rs` (it must name a
   curated model — a unit test enforces that) and the "verified" date with its source link in
   ADR-041 `D2.1`.
4. Re-run the preflight with **the rotated provider as the REQUIRED one** — `scaleway` is advisory by
   default, so `AI_VISION_REQUIRED_PROVIDERS=ovhcloud` would keep the run green even if the `scaleway`
   catalogue check failed. Pass the provider whose model changed plus its credential:

   ```bash
   # a Scaleway rotation, verified as REQUIRED (scaleway stays advisory in the nightly itself)
   AI_VISION_REQUIRED_PROVIDERS=scaleway AI_VISION_ADVISORY_PROVIDERS=ovhcloud \
     AI_VISION_KEY_SCALEWAY="$AI_VISION_KEY_SCALEWAY" \
     cargo test -p integration-tests --test ai_llm_smoke_test vision_smoke_catalog_preflight -- --nocapture
   ```

   An OVHcloud rotation keeps the anonymous read and needs no credential:

   ```bash
   AI_VISION_REQUIRED_PROVIDERS=ovhcloud AI_VISION_ADVISORY_PROVIDERS=scaleway \
     cargo test -p integration-tests --test ai_llm_smoke_test vision_smoke_catalog_preflight -- --nocapture
   ```

**Locally.** The preflight is gated on the matrix being *declared* (the nightly sets both variables, a
plain `cargo test` does not), so a pull-request run of the binary stays hermetic:

```bash
AI_VISION_REQUIRED_PROVIDERS=ovhcloud AI_VISION_ADVISORY_PROVIDERS=scaleway \
  cargo test -p integration-tests --test ai_llm_smoke_test vision_smoke_catalog_preflight -- --nocapture
```

### Symptoms

| Symptom | Meaning | Action |
|---|---|---|
| `provider … does not declare Zero Data Retention, no training on inputs, and EU data residency (or is missing the AI config's ZDR attestation)` | The gate refused the call; **zero bytes left the process**. | Check the provider key against the table above; for `nebius`, enable `ZDR Mode` AND the config's attestation. |
| Import holds for hours on one provider | `#871` breaker open (see section 16). | Create/point an AI config at another declared provider from the table; the held job is claimable on the new pair once its existing `next_attempt_at` is due (step 4 above) — the save does not bring it forward. |
| `cost.status = unknown` for a job | No `ai_model_pricing` row for that `(provider, model)`. | Honest absence, not a zero-cost snapshot; the seed covers the curated IDs, a custom model has no price. |

## 19. Event Store Migration and Blue-Green Cutover (ADR-044)

This section describes the SierraDB to PostgreSQL event-store migration
(ADR-044 §5). The tool is `migrate_event_store`. It has two subcommands:

| Subcommand | Effect |
|---|---|
| `backfill` | Scan every domain stream in SierraDB. Skip `reservation-*` streams. Insert the events into `event_store.es_streams` and `event_store.es_events` with `ON CONFLICT (event_id) DO NOTHING`, in the order the source records (within each partition the server-assigned `partition_sequence`, the partitions merged by the event timestamp). Derive `event_store.es_uniqueness_claims` from the realized `SeasonCreated`, `BlockCreated`, `EpisodeCreated` and `SceneShootPlanned` events. |
| `verify` | Compare the two event stores stream by stream: event count, `stream_version`, `event_id`, event type, **payload content**, **metadata** and **`recorded_at`**. Compare the audit `event_key` sets of SierraDB, `event_store` and `projection_audit` (both sides normalized through the domain event type, the way the audit projector keys them). Compare the derived claims with the stored rows. Assert that every domain and audit projector caught up with the SierraDB partition tails. Assert that no `reservation-*` stream was copied. Compare the rows of each entity-owned `projection_*` table with the rows that the backfilled events imply. Assert that every cross-aggregate reference holds a later `global_position` than its parent's create event. Exit with code `1` on any mismatch. |

Both subcommands read SierraDB only. They never write to SierraDB and they never
dual-write to both stores. Exactly one store is active at a time.

The tool reads `DATABASE_URL` and `SIERRADB_URL`; both are required. Set
`SIERRADB_TLS_ROOT_CERT` when SierraDB is reached through the TLS sidecar
(`rediss://…`).

**When is a backfill copy authoritative?** SierraDB 0.3.1 cannot list its
streams, so the stream ids come from the PostgreSQL read model (the projection
tables plus `projection_audit`). A pass is therefore a complete copy only when
three conditions hold at the same time:

1. no command producer is running (a write freeze on the proxy does not stop the
   apply-run worker, the season-seeding saga, the photo sagas or the reaper —
   see Phase 3),
2. every projector consumed the whole SierraDB log (`verify`'s
   `projector catch-up` check reads `sierradb_event_checkpoints` against the
   `EPSEQ` partition tails), and
3. the copy is made from an **empty** `event_store` schema in one pass.
   `event_store.es_events` is append-only: `UPDATE` and `DELETE` are revoked
   from the runtime role, so a delta on top of an earlier pass cannot reposition
   the rows that pass copied.

An online pass in Phase 1 does not meet these conditions. It proves the
pipeline and the translation on real data. Discard its rows before the final
pass (Phase 3, step 4).

### Prerequisites

1. Pin Blue to the legacy store explicitly **before** its first startup: set
   `EVENT_STORE_BACKEND=sierradb` on the Blue instance. Since ADR-044 Wave 4.2
   (issue #1147) the default is `postgres`, so starting Blue unset would boot
   the PostgreSQL projectors and sagas against the production database; Blue
   must carry the explicit value and continues to write to SierraDB during
   Phase 1.
2. Apply the PostgreSQL migrations. Start the Blue API once, or run it with the
   migrator role, so that `event_store.*` exists.
3. Confirm that the `/v1/health` endpoint of Blue is green.

### Phase 1: Online rehearsal while Blue serves traffic

Phase 1 is a rehearsal. Blue keeps writing to SierraDB, so the copy this phase
produces is **not** the authoritative copy (see "When is a backfill copy
authoritative?" above). The rows are discarded in Phase 3 before the final pass.

1. Run the backfill against the production database.

   ```bash
   migrate_event_store backfill
   ```

2. Read the three report lines. `stream(s) enumerated` is the number of domain
   streams from the read model. `event(s) inserted` is non-zero on the first
   run. `claim(s) inserted` is the number of realized ADR-036 claims.
3. Run the backfill again.

   ```bash
   migrate_event_store backfill
   ```

   The second run reports `0 event(s) inserted` and `0 uniqueness claim(s)
   inserted` when Blue appended nothing between the two runs. A non-zero value
   means that Blue appended events between the runs. That is correct behaviour,
   not an error.
4. Run the verifier to confirm that the translation and the claim derivation
   agree with the live read model.

   ```bash
   migrate_event_store verify
   ```

   Ignore the `projector catch-up` result in this phase: Blue is serving
   traffic, so the checkpoints can be behind by the events of the last seconds.
   Every other check must read `[ok]`.

### Phase 2: Validate the switch and the copy

1. Confirm that the switch is parsed as documented. Boot the release candidate
   **against a staging database**, not against the production one, with the
   switch set:

   ```bash
   EVENT_STORE_BACKEND=postgres …
   ```

   Since ADR-044 Wave 4.2 (issue #1147) the `postgres` selection composes the
   PostgreSQL write path (`PgEventStore` command adapters, `PgProjectorRunner`
   projectors and PostgreSQL sagas) — this is the default; `sierradb` remains
   the rollback path. Do not boot a second set of producers against the same
   read model while Blue is serving traffic: the PostgreSQL projectors write
   the same `projection_*` tables. An unknown value must fail the boot; check
   the log line that names the selected backend.
2. Run the verifier against the production database.

   ```bash
   migrate_event_store verify
   ```

3. Read the seven check lines. Every line must read `[ok]`. Each mismatch line
   names the stream, the event, the claim, the projector or the table. Resolve
   every mismatch before you continue. In this phase the `projector catch-up`
   line still reflects Blue's live lag; the Phase 3 pass is the authoritative
   one.
4. Check the health of Blue.
   - `GET /v1/health` answers `200`.
   - `projection_dead_letter` holds `0` rows:

     ```sql
     SELECT count(*) FROM projection_dead_letter;
     ```

   - The projector checkpoints advance. See section 8 for the dead-letter
     queries.
5. Compare the reports of the staging instance and Blue. The Dispo, Shoot Day
   and Soll-Ist reports of a season must match.

### Phase 3: Write freeze, stop the writers, final pass and proxy switch

A proxy freeze rejects HTTP writes only. Blue keeps appending to SierraDB
without HTTP traffic: the apply-run worker starts queued runs, the
season-seeding saga dispatches `CreateCostumeCategory`, the photo sagas
dispatch commands, and the reaper releases claims. The enforceable pause is to
stop the Blue API process, which is the only process that runs these producers.

1. Enable the write freeze on the HTTPS edge proxy. Reject `POST`, `PUT`,
   `PATCH` and `DELETE` at the edge. Keep `GET` open. The freeze window is
   seconds to a few minutes.
2. Drain Blue. Send `SIGTERM` to the Blue API process and wait for it to exit.
   The shutdown sequence joins the apply-run worker, the sagas, the projectors,
   the event listeners and the reaper, so the process exits after the work in
   flight is finished.
3. Confirm that no writer is left.
   - The Blue container is stopped and no API process runs on the host.
   - No Green instance runs against this database (Phase 2, step 1).
   - No request is in flight at the proxy.
4. Clear the migration-owned tables as the schema owner. The online pass of
   Phase 1 is not the authoritative copy, and `es_events` is append-only, so the
   final pass must start from an empty copy.

   ```sql
   TRUNCATE event_store.es_events, event_store.es_streams,
            event_store.es_uniqueness_claims, event_store.es_checkpoints
   RESTART IDENTITY;
   ```

   Run this with the migration role, not with `breakdown_app`: the runtime role
   holds no `DELETE` or `TRUNCATE` privilege on `event_store.es_events` by
   design.
5. Run the final backfill. With every writer stopped, the projectors are at the
   source tail, so the stream enumeration is complete. The pass copies the whole
   frozen source in the order SierraDB records it: within a partition the
   server-assigned append sequence (`partition_sequence`) is the total order,
   and the partitions are merged by the event timestamp. SierraDB has no
   cross-partition sequence, so two causally dependent appends in different
   partitions within the same millisecond cannot be ordered from the source;
   step 6's `dependency order` check refuses such an inverted copy before the
   cutover. A source whose partition sequences would reorder a stream's own
   versions is refused by `backfill` itself.

   ```bash
   migrate_event_store backfill
   ```

   Read the report line. `stream(s) enumerated` must equal the number of domain
   streams in the read model, and `event(s) already present` must be `0`.
6. Run the verifier.

   ```bash
   migrate_event_store verify
   ```

   The verifier must exit with code `0`, and all seven checks must read `[ok]`.
   The `projector catch-up` check proves that the enumeration was complete; the
   `dependency order` check proves that every known cross-aggregate reference
   points forward in `global_position`. Do not switch the proxy when the
   verifier exits with code `1`.
7. Switch the HTTPS edge proxy to the release candidate.
8. Start the candidate API process.
9. Remove the write freeze on the proxy.
10. Confirm that the candidate serves writes. Send one write request and check
    the health endpoint.

### Phase 4: Rollback boundary

The rollback boundary is the first write that Green commits.

| Time | Blue | Green | Rollback |
|---|---|---|---|
| Before the proxy switch | stopped (drained) | not started | Start Blue again and remove the freeze. The cleared `event_store` copy is not authoritative yet. No data is lost. |
| After the proxy switch, Green commits **no** write | stopped | serves reads | Switch the proxy back to Blue, start Blue, remove the freeze. No data is lost. |
| After Green commits **one or more** writes | no traffic | serves traffic, writes to PostgreSQL | Instant rollback is no longer possible: the new events exist only in `event_store`. Do a forward fix, or do a controlled reverse export of the events that Green appended into SierraDB, then switch the proxy back. |

Rules for the rollback decision:

- Do not write to SierraDB and to PostgreSQL at the same time. That is
  active-active dual write and it creates split-brain data.
- A reverse export is a controlled operation. Export the events that Green
  appended after the switch. Append them to SierraDB with the same stream ids
  and event ids. Confirm the parity with `migrate_event_store verify` before you
  switch the proxy back.
- A forward fix is the default response after the first Green write. The
  PostgreSQL event store is the authoritative store from that moment.

### Verification checksum reference

The verifier derives `projection_audit.event_key`
(`{entity_type}:{entity_id}:{event_type}:{payload}`) from two sources:

- the CBOR payload of the SierraDB event, and
- the JSON payload bytes of `event_store.es_events`.

It also reads the stored `projection_audit` rows. The three key sets must be
equal. Because the key embeds the re-serialized payload, an equal key set proves
that the CBOR to JSON translation kept the value set, including the UUID
rendering.

Both sources are decoded into the category's domain event type and serialized
again before the key is built — the same step the audit projector runs. A
historical payload that omits a field with a `serde` default (for example
`SceneCreated.source` or `SceneDetails.scene_score`) therefore keys the same on
both sides as the live audit row does.

The per-stream check compares the content too, not only the identity: the
translated CBOR payload bytes against the stored payload bytes, the translated
metadata against `es_events.metadata` and the SierraDB event timestamp against
`es_events.recorded_at`. This covers the categories without an audit projector
(`ai_config`, `project_membership`) as well.

The `dependency order` check uses the domain's own foreign ids, not a causation
log (the append path records none): an event whose payload names a parent
aggregate present in the copy — `SceneCreated.episode_id`,
`SceneShootPlanned.scene_id`/`shooting_day_id`, `OutfitCreated.character_id`,
`OutfitBeatAdded.outfit_id`, `CharacterCreated.season_id`,
`EpisodeCreated.block_id` and their peers — must hold a later `global_position`
than that parent's create event.

The `projector catch-up` check compares each domain and audit projector's
`sierradb_event_checkpoints.sequence` with the SierraDB partition tail
(`EPSEQ`) for every partition the server reports (`HELLO` → `num_partitions`).
The partition set is the server's own, not the union of the checkpoint rows, so
a partition no projector has handled yet is compared too and reported as a
missing checkpoint. A lagging or missing checkpoint means the stream
enumeration from the read model may be incomplete.

### Troubleshooting

| Symptom | Meaning | Action |
|---|---|---|
| `verify` reports `event-store streams: … SierraDB holds N event(s), event_store.es_events holds M` | An event is missing in `event_store`, or an extra event exists there. | Run `backfill` again. If the counts still differ, compare the event ids in the mismatch line. |
| `verify` reports `audit event_key: … only on the left/right` | `projection_audit` lags, or a payload translation changed the value set. | Check the projector checkpoint (section 8). Run `backfill` again. |
| `verify` reports `event-store streams: … payload content differs` / `metadata differs` / `recorded_at differs` | The stored row has the right identity but different content. | Run the cleared-store pass of Phase 3 again. |
| `verify` reports `projector catch-up: projection X partition N … behind the source tail` | The projector has not consumed the whole SierraDB log, so the stream enumeration from the read model is incomplete. | Start the API and wait for the checkpoint to reach the tail. Stop the API again before the final pass. |
| `verify` reports `projector catch-up: … no checkpoint row (source tail N)` | A partition holds events that a projector has not handled (a fresh or restored database, or a projector that never started). | Start the API so the projectors consume the log, then stop it again. |
| `verify` reports `dependency order: … references <parent> <id> whose create event has global_position P, later than this event's global_position C` | The copy placed a child event before its parent's create event. In the cleared-store Phase 3 pass this is a same-millisecond cross-partition tie the source records no order for; re-running the pass cannot change it, because the ordering inputs (timestamps, partition sequences) are the same. | Do not switch the proxy. Confirm the writers were stopped and the store was cleared (an incomplete online copy is the other cause). For a frozen-source tie, stop the migration and obtain a dependency-aware fix before the cutover — a retry reproduces the same order. |
| `verify` reports `projection row counts: projection_x: N row(s), but the event store implies M` | The read model and the event store disagree. A projector missed events, or a deleted entity is still present. | Check the projector dead letters (section 8). Re-run the projection after you clear the cause. |
| `verify` reports `reservation streams excluded` | A `reservation-*` stream was copied into `event_store`. | Delete the `reservation-*` rows from `event_store` (`es_events` first). The claims table carries the derived state. |
| `backfill` aborts with `CBOR byte string … has no JSON rendering` | An event payload carries binary data that is not a 16-byte UUID. | Stop the migration. The translation does not support the new field type. |
| `backfill` aborts with `EAPPEND`/`ESCAN` errors | SierraDB is unreachable, or it returned an error. | Check `SIERRADB_URL` and the sidecar TLS configuration. The transaction rolled back; no partial copy exists. |
