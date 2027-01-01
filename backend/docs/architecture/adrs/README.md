<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2026-2027 Breakdown RS Contributors -->
<!-- Co-authored-by: gpt-5.6-luna (opencode-go) -->
<!-- Co-authored-by: deepseek-v4-flash (opencode-go) -->
<!-- Co-authored-by: deepseek-v4-flash (neuralwatt) -->
<!-- Co-authored-by: gemini-4-argon (google) -->
<!-- Co-authored-by: gemini-4-carbon (google) -->
<!-- Co-authored-by: gemini-4-neon (google) -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Architecture Decision Records (ADRs)

This directory contains Architecture Decision Records (ADRs) for the Breakdown
RS project. ADRs document significant architectural decisions, their context,
and their consequences.

## How to use

- Read the relevant ADRs before making changes to the architecture.
- Follow the template in `templates/ADR-template.md` when proposing a new ADR.
- New ADRs are numbered sequentially (ADR-023, ADR-024, ...).
- Every ADR carries an **Author** field. Retrospective ADRs (ADR-001 … ADR-019)
  are attributed to `Tobias Rademacher (@tradem)`; ADR-020 and ADR-021 were
  co-authored with `GLM-5.2 (Zhipu, hosted by neuralwatt)`. ADR-023 … ADR-029
  form the Encryption & Secrets-Management ADR set (initiated from
  `prompts/encryption-secrets-adr-prompt.md`) and were co-authored with
  `glm-5.2 (neuralwatt)`. ADR-030 … ADR-034 are per-issue records authored by
  `@tradem` with the assisting agent named per ADR; ADR-035 is the strategic
  parent of the 0.4.x hierarchy series (#531).


## List of ADRs

| ADR | Title | Status | Date | Author |
|-----|-------|--------|------|--------|
| [001](ADR-001-hexagonal-architecture.md) | Hexagonal Architecture | Accepted | 2026-06-16 | Tobias Rademacher (@tradem) |
| [002](ADR-002-event-sourcing-cqrs.md) | Use Event Sourcing and CQRS | Accepted | 2026-06-16 | Tobias Rademacher (@tradem) |
| [003](ADR-003-use-postgresql.md) | Use PostgreSQL as Primary Database | Superseded by ADR-015 | 2026-06-16 | Tobias Rademacher (@tradem) |
| [004](ADR-004-use-uuidv7.md) | Use UUIDv7 for all Entities and Events | Accepted | 2026-06-16 | Tobias Rademacher (@tradem) |
| [005](ADR-005-use-axum.md) | Use Axum as Web Framework | Accepted | 2026-06-16 | Tobias Rademacher (@tradem) |
| [006](ADR-006-utoipa-openapi-codegen.md) | Use utoipa for OpenAPI Specification and Frontend Code Generation | Proposed | 2026-06-17 | Tobias Rademacher (@tradem) |
| [007](ADR-007-frontend-technologies-and-api-communication.md) | Frontend Technologies and API Communication Strategy | Proposed | 2026-06-17 | Tobias Rademacher (@tradem) |
| [008](ADR-008-documentation-tooling-and-structure.md) | Documentation Tooling and Structure | Accepted | 2026-06-17 | Tobias Rademacher (@tradem) |
| [009](ADR-009-photo-storage-opendal-s3-api.md) | Photo Storage with OpenDAL and S3-Compatible API | Accepted | 2026-06-17 | Tobias Rademacher (@tradem) |
| [010](ADR-010-authentication-with-oidc.md) | Authentication with OpenID Connect (OIDC) | Accepted | 2026-06-17 | Tobias Rademacher (@tradem) |
| [011](ADR-011-observability-with-opentelemetry.md) | Observability with OpenTelemetry (Tracing & Logging) | Proposed | 2026-06-17 | Tobias Rademacher (@tradem) |
| [012](ADR-012-error-handling-thiserror-anyhow.md) | Error Handling with thiserror and anyhow in Axum | Accepted | 2026-06-17 | Tobias Rademacher (@tradem) |
| [013](ADR-013-hybrid-llm-script-parsing-architecture.md) | Hybrid Architecture for LLM-based Script Parsing | Accepted | 2026-06-17 | Tobias Rademacher (@tradem) |
| [014](ADR-014-testcontainers-integration-testing.md) | Testcontainers-based integration testing | Accepted | 2026-06-21 | Tobias Rademacher (@tradem) |
| [015](ADR-015-sierradb-event-store-postgres-projections.md) | SierraDB event store + PostgreSQL projections (CQRS split) | Superseded by ADR-044 | 2026-06-23 | Tobias Rademacher (@tradem) |
| [016](ADR-016-sierradb-runtime-and-round-trip.md) | SierraDB runtime & round-trip (image path, dev/prod runtime, Tier-4 tests) | Superseded by ADR-044 | 2026-06-26 | Tobias Rademacher (@tradem) |
| [017](ADR-017-architecture-testing-strategy.md) | Architecture Testing Strategy | Accepted | 2026-06-30 | Tobias Rademacher (@tradem) |
| [018](ADR-018-oidc-jwt-validation-and-dev-auth-toggle.md) | OIDC JWT Validation & Dev-Auth Toggle | Accepted | 2026-07-20 | Tobias Rademacher (@tradem) |
| [019](ADR-019-costume-photo-storage.md) | Costume Photo Storage — Aggregate, Garage, Proxy Serving, Derived Auth | Accepted | 2026-07-21 | Tobias Rademacher (@tradem) |
| [020](ADR-020-rust-component-versioning.md) | Rust Component Versioning & Release Mechanics | Accepted | 2026-07-21 | Tobias Rademacher (@tradem); GLM-5.2 (Zhipu, hosted by neuralwatt) |
| [021](ADR-021-api-versioning.md) | HTTP API Path Versioning & Deprecation Lifecycle | Accepted | 2026-07-21 | Tobias Rademacher (@tradem); GLM-5.2 (Zhipu, hosted by neuralwatt) |
| [022](ADR-022-pdf-reporting-and-archival.md) | In-Process Typst for PDF Reporting and Report Archival | Proposed | 2026-07-27 | Tobias Rademacher (@tradem); gpt-5.6-sol (opencode) |
| [023](ADR-023-database-encryption-at-rest.md) | Database Encryption at Rest (PostgreSQL + SierraDB) | Proposed | 2026-08-01 | Tobias Rademacher (@tradem); glm-5.2 (neuralwatt) |
| [024](ADR-024-database-encryption-in-transit.md) | Database Encryption in Transit (TLS for Postgres & SierraDB) | Proposed | 2026-08-01 | Tobias Rademacher (@tradem); glm-5.2 (neuralwatt) |
| [025](ADR-025-https-edge-and-cert-rotation.md) | HTTPS Edge Transport — Reverse Proxy & Certificate Issuance | Proposed | 2026-08-01 | Tobias Rademacher (@tradem); glm-5.2 (neuralwatt) |
| [026](ADR-026-arch-linux-vps-hardening-baseline.md) | Hosting-Hardening Baseline for the Arch Linux VPS | Proposed | 2026-08-01 | Tobias Rademacher (@tradem); glm-5.2 (neuralwatt) |
| [027](ADR-027-secrets-vault-for-external-credentials.md) | Secrets Vault for External Credentials (GDrive, AI Tokens) | Proposed | 2026-08-01 | Tobias Rademacher (@tradem); glm-5.2 (neuralwatt) |
| [028](ADR-028-settings-aggregates-access-control.md) | Access Control for the Costume Designer / Costume Assistant Settings Aggregates View | Proposed | 2026-08-01 | Tobias Rademacher (@tradem); glm-5.2 (neuralwatt) |
| [029](ADR-029-gdpr-right-to-erasure-append-only-log.md) | GDPR Art. 17 (Right to Erasure) in an Append-Only Event-Sourced System | Proposed | 2026-08-01 | Tobias Rademacher (@tradem); glm-5.2 (neuralwatt) |
| [030](ADR-030-ai-import-bounded-context.md) | AI Import Bounded Context | Accepted | 2026-08-02 | Tobias Rademacher (@tradem); gpt-5.6-luna (opencode-go) |
| [031](ADR-031-http-error-surface.md) | HTTP Error Surface — RFC 9457 Problem Details, Stable Codes, Server-Side i18n | Accepted | 2026-08-12 | Tobias Rademacher (@tradem); kimi-k3 (neuralwatt) |
| [032](ADR-032-flutter-client-tls-pinning-rotation.md) | Flutter Client TLS Certificate Pinning & Production Rotation Policy | Proposed | 2026-09-01 | Tobias Rademacher (@tradem); hy3 (opencode-go) |
| [033](ADR-033-flutter-client-versioning.md) | Flutter Client Versioning & Release Mechanics | Accepted | 2026-09-04 | Tobias Rademacher (@tradem); Muse Spark (opencode-go) |
| [034](ADR-034-flutter-app-localization-gen-l10n.md) | Flutter App Localization with the Official gen-l10n Pipeline | Accepted | 2026-09-04 | Tobias Rademacher (@tradem); glm-5.3 (neuralwatt) |
| [035](ADR-035-production-kind-flexible-hierarchy.md) | Production-Kind-Flexible Hierarchy — `Project` as the Container Target | Accepted | 2026-10-05 | Tobias Rademacher (@tradem); space-bunny-free (opencode-go) |
| [036](ADR-036-es-native-reservation-streams-cross-aggregate-uniqueness.md) | ES-native Reservation Streams for Cross-Aggregate Uniqueness | Accepted | 2026-10-07 | Tobias Rademacher (@tradem); glm-5.3 (neuralwatt); glm-5.3-flash (opencode-go) |
| [037](ADR-037-sceneshoot-provenance-pair-join-derivation.md) | SceneShoot AI Provenance — Derive via the Pair Join, No First-Class Field | Accepted | 2026-10-07 | Tobias Rademacher (@tradem); glm-5.3-flash (opencode-go) |
| [038](ADR-038-ai-import-sse-progress-and-event-hub.md) | AI Import Push-Based Job Progress — SSE Snapshot+Deltas, Hexagonal Event Hub (Postgres `NOTIFY` + SQLite Seam), and Client Battery Contract | Proposed | 2026-10-16 | Tobias Rademacher (@tradem); gemini-4-argon (google) |
| [039](ADR-039-target-less-ai-import-declared-season-and-set-once-attach.md) | A Target-Less AI Import — Declared-Season Upload, Set-Once Target Attach, and the Target Season as the Job Scope | Proposed | 2026-11-06 | Tobias Rademacher (@tradem); deepseek-v4.1-flash (opencode-go) |
| [040](ADR-040-jiff-replaces-chrono.md) | `jiff` replaces `chrono` as the workspace time library (`RUSTSEC-2026-0543`) | Accepted | 2026-11-18 | Tobias Rademacher (@tradem); glm-5.3 (neuralwatt) |
| [041](ADR-041-pluggable-document-structure-and-zone-aware-vlm-import.md) | Pluggable Document Structure Extraction, Zone-Aware Script Segmentation, and Multimodal Schedule Parsing | Proposed | 2026-11-22 | Tobias Rademacher (@tradem); gemini-4-carbon (google) |
| [042](ADR-042-projection-foreign-keys-follow-projector-ownership.md) | A Projection Foreign Key May Only Assert a Relation One Projector Owns | Accepted | 2026-12-10 | Tobias Rademacher (@tradem); deepseek-v4.1-flash (opencode-go) |
| [043](ADR-043-task-for-build-and-developer-task-orchestration.md) | Task as the Command Entrypoint, Native Tools as the Build System, a Tested CLI for Procedural Logic | Proposed | 2026-12-16 | Tobias Rademacher (@tradem); deepseek-v4.1-flash (opencode-go) |
| [044](ADR-044-postgresql-event-store-and-query-ports.md) | Replace SierraDB and `kameo_es` with a PostgreSQL Event Store and Strict Query Ports | Accepted | 2026-12-17 | Tobias Rademacher (@tradem); gemini-4-neon (google) |
| [045](ADR-045-selective-kani-domain-verification.md) | Selective Bounded Model Checking of Pure Domain Logic with Kani | Deferred | 2026-12-28 | Tobias Rademacher (@tradem); kimi-k3.1-pro-flex (neuralwatt) |
| [046](ADR-046-on-demand-protocol-model-stateright.md) | On-Demand Protocol Model of the AI Import Worker Protocol with stateright | Accepted | 2027-01-01 | Tobias Rademacher (@tradem); deepseek-v4.1-flash (opencode-go) |

## Creating a New ADR

1. Copy `templates/ADR-template.md` to `ADR-NNN-kebab-title.md` using the next
   free number.
2. Fill in the header (`Status`, `Date`, `Author`, and `Supersedes` /
   `Related` / `Source change` where applicable).
3. Write `Context`, `Decision`, `Consequences` (with `### Positive` and
   `### Negative` subsections), `Alternatives Considered`, and `Notes`.
4. Add a row to the table above.

## Tools

- [adr-tools](https://github.com/npryce/adr-tools) — CLI for managing ADRs.
- [adr-log](https://github.com/maroun-baydoun/adr-log) — generate an ADR index.

## Resources

- [Documenting Architecture Decisions](https://cognitect.com/blog/2011/11/15/documenting-architecture-decisions)
  by Michael Nygard.
- [ADR GitHub Organization](https://github.com/adr).
