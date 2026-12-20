---
description: Integration tests - tiers, local execution, troubleshooting, gotchas, CI prerequisites.
applyTo:
  - "crates/integration-tests/**"
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: glm-5.3 (neuralwatt) -->
<!-- Co-authored-by: glm-5.3-flash (neuralwatt) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

### Integration tests

End-to-end, black-box integration tests live in the dedicated workspace member `crates/integration-tests`. They exercise the full `command → event → event-store → projector → projection` chain against ephemeral containers managed by [`testcontainers`](https://crates.io/crates/testcontainers).

- **Tiers 1–4 (PostgreSQL-only, ADR-044)**: projector, repository and full command round-trip tests against an ephemeral PostgreSQL container. The `event_store` schema lives in the same database, so no second event-store container exists.
- **Tier 4 full round-trip**: `command → event persisted in event_store.es_events → PgProjectorRunner catches up → read via *Repository adapter asserts the projection row`, with bounded-retry eventual-consistency handling. A second variant verifies projector idempotency under redelivery.
- **Tier-4 `CommandService` variant**: drives a real `CreateScene` + `UpdateSceneDetails` command through the production `SceneCommandsImpl` adapter, verifies the persisted events via raw `StreamId` reads, and asserts projector catch-up through the read adapter. Stream versions are 0-based (first event = 0) while domain `AggregateVersion` is 1-based — pass the caller-observed domain version to command fields (e.g. `version: AggregateVersion(1)` after create) and let the adapter map via `domain_to_stream_checked`.
- **How to run locally**: See [Local development](#local-development-integration-tests) below.
- **Boundary**: The crate consumes only the `pub` API of `core` and `infra`. It is excluded from the `cargo-mutants` surface — only whitebox `#[cfg(test)]` modules are mutated.
- **CI trigger**: The integration-test workflow runs on pull requests and pushes to main. The main job runs the Vault fixture, the PostgreSQL integration group and the composition-root checks; a second `ai-import-integration-tests` job runs the heavy PostgreSQL AI import/payload suites (issue #226). CI starts the Postgres container; the photo and AI payload tests additionally start a Garage (S3) container, and the workflow pre-pulls PostgreSQL, Garage and Vault images with retries.
- **Container policy**: Each test gets fresh containers by default. Optional local container reuse is documented in the harness module docs, but CI always uses fresh containers.
- **Flaky-test mitigation**: CI pre-pulls Docker images with retries before running tests to handle transient network failures.

### Local development (integration tests)

#### Prerequisites
- Docker (or a compatible container runtime) must be running
- Network access to Docker Hub (for pulling `postgres:16-alpine`, `hashicorp/vault:1.17` and `dxflrs/garage:v1.0.1` — Vault for the vault fixture, Garage for the photo and AI payload tests that start an S3 container)
- Rust toolchain installed

#### Running all integration tests
```bash
cargo test -p integration-tests
```

#### Running specific test tiers
```bash
# Tier 1-3 projector/repository tests
cargo test -p integration-tests -- projector_tests

# Tier 4 command round-trip tests
cargo test -p integration-tests -- pg_round_trip
```

#### Running with container reuse (faster iteration)
```bash
TESTCONTAINERS_REUSE=1 cargo test -p integration-tests
```
When `TESTCONTAINERS_REUSE=1`, testcontainers will reuse containers across test runs instead of creating new ones. This significantly speeds up iteration but requires manual cleanup:
```bash
# List testcontainers
docker ps --filter "label=org.testcontainers"

# Stop all testcontainers
docker stop $(docker ps -q --filter "label=org.testcontainers")
```

#### Debugging test failures
```bash
# Enable verbose logging
RUST_LOG=debug cargo test -p integration-tests -- --nocapture

# Run a specific failing test
cargo test -p integration-tests -- test_name -- --nocapture
```

### Troubleshooting flaky integration tests

#### Docker image pull failures
**Symptom**: Tests fail with errors like `pull access denied` or `timeout while pulling image`.

**Cause**: Transient network issues or Docker Hub rate limiting.

**Fix**: The fixtures include automatic retry logic (3 attempts). If tests still fail:
1. Pre-pull images manually: `docker pull postgres:16-alpine`
2. Check Docker Hub status: https://status.docker.com/
3. Verify network connectivity: `curl -I https://registry-1.docker.io/v2/`

#### Container startup timeout
**Symptom**: Tests fail with `Postgres did not become ready` or similar timeout errors.

**Cause**: Container is slow to start (resource constraints, heavy load).

**Fix**: The startup timeout is 120 seconds. If consistently failing:
1. Check system resources: `docker stats`
2. Close other Docker containers to free resources
3. Increase timeout in `fixtures.rs` (`with_startup_timeout(Duration::from_secs(180))`)

#### Eventual consistency flakes
**Symptom**: Tests fail intermittently with "projection lag" errors.

**Cause**: Projector hasn't caught up within the 15-second deadline.

**Fix**: This is usually a sign of slow CI runners. The polling interval is 150ms with a 15-second deadline. If consistently failing:
1. Check Postgres container logs: `docker logs <container_id>`
2. Increase `PROJECTION_DEADLINE` in the test file
3. Check for projector panics in logs

#### FK violation errors
**Symptom**: Tests fail with `foreign key violation` or `violates foreign key constraint`.

**Cause**: Missing parent rows for FK-constrained tables.

**Fix**: See Integration-test Gotcha #1 below. Always seed parent rows before testing child entities.

### Integration-test Gotchas

When writing Tier-4 integration tests that emit events directly (through `PgEventStore`
or `fixtures::pg_append_event`) instead of through the command pipeline, keep these pitfalls in mind:

1. **Missing projectors cause FK violations.** The `projection_piece_photo` table
   references `projection_photo(photo_id)`. If a test writes a photo event but does
   not spawn the photo projector, the insert fails and the event is dead-lettered.
   Always spawn projectors for every entity type referenced by FK constraints.

2. **Events on the same stream are separate transactions.** A `PieceCreated` event
   and a subsequent `AddPieceDetail` event are processed in different runner
   transactions. A helper that returns on the first successful read may see the row
   before the detail is projected. Poll for the full expected state, not just
   existence.

3. **`await_*` helpers must retry on `NotFound`.** When a projector has not caught
   up yet, `find_by_id` returns `NotFound`. Propagating this as an immediate failure
   causes flaky tests. Always retry on `NotFound` within the deadline.

### CI prerequisites

The integration-test workflow (`.github/workflows/integration-tests.yml`, ADR-044) runs on `ubuntu-latest` and requires:

- **Docker** (or a compatible container runtime) available on the runner. The workflow verifies `docker info` and fails loudly if it is missing.
- **Network access to Docker Hub** — the workflow pre-pulls `postgres:16-alpine` together with the Vault and Garage images with retries before running tests.
- **Rust caching** — the workflow uses `Swatinem/rust-cache` to speed up builds on repeat runs.
- **Concurrency control** — concurrent runs on the same branch are automatically cancelled to avoid Docker resource contention.
- No service containers are declared in the workflow — `testcontainers` provisions the containers per test, so the only host prerequisite is Docker + Hub connectivity.
