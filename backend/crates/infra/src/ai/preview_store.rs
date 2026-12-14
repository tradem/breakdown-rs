// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)

// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use breakdown_core::ai::{AiImportJobId, BilledCall};
use breakdown_core::error::DomainError;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use uuid::Uuid;

#[async_trait]
pub trait AiPreviewStore: Send + Sync {
    async fn put(&self, job_id: AiImportJobId, payload: Vec<u8>) -> Result<String, DomainError>;
    async fn get(&self, handle: &str) -> Result<Option<Vec<u8>>, DomainError>;
    /// Remove a stored payload. Used to clean up orphaned blobs when a
    /// duplicate upload is deduplicated after storage. Missing handles are a
    /// no-op (the caller treats removal as best-effort).
    async fn delete(&self, handle: &str) -> Result<(), DomainError>;

    /// The durable spool for billed calls whose ledger write failed
    /// (issue #1093).
    ///
    /// It lives next to the payloads because it must NOT share a failure mode
    /// with the ledger: the ledger is `ai_import.ai_import_job.billed_calls`,
    /// i.e. the same PostgreSQL database as the job row, so a long enough
    /// outage loses a paid call's accounting exactly when it happens. The
    /// object store is a different service and is mandatory for the AI import
    /// anyway (`main.rs` refuses to boot with `AI_IMPORT_ENABLED` and no
    /// payload storage), which is also why the spool is reached through THIS
    /// port instead of a field of its own on every worker.
    fn usage_spool(&self) -> &dyn AiUsageSpool {
        &NULL_USAGE_SPOOL
    }
}

/// One paid request (or one attempt's group of them) parked outside
/// PostgreSQL because its ledger write failed (issue #1093).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpooledUsage {
    /// The idempotency key the failed append used. The SAME key is used by
    /// every retry AND by the drain, so replaying it can never count the calls
    /// twice — the ledger records the key that appended each entry.
    pub key: Uuid,
    /// The calls the provider already billed, attributed to the pair that
    /// billed them (a re-drive may run under a different provider/model).
    pub calls: Vec<BilledCall>,
}

/// Durable, non-PostgreSQL parking space for a billed-call ledger write that
/// failed (issue #1093).
///
/// Semantics every implementation must keep:
///
/// * [`spool`](Self::spool) is **idempotent per key**: re-spooling an entry
///   that is already parked (the drain retrying an append it could not commit)
///   replaces it instead of adding a second copy;
/// * [`spooled`](Self::spooled) returns every parked entry of ONE job — the
///   drain appends them in key order, which is billing order because the keys
///   are UUIDv7;
/// * [`release`](Self::release) removes one entry after its append committed,
///   and a missing entry is a no-op. A release that fails therefore costs
///   nothing: the entry is re-appended under its own key and the ledger's
///   per-entry key guard drops it.
#[async_trait]
pub trait AiUsageSpool: Send + Sync {
    async fn spool(&self, job_id: AiImportJobId, usage: SpooledUsage) -> Result<(), DomainError>;
    async fn spooled(&self, job_id: AiImportJobId) -> Result<Vec<SpooledUsage>, DomainError>;
    async fn release(&self, job_id: AiImportJobId, key: Uuid) -> Result<(), DomainError>;
}

/// The spool of a store that has none. Refuses the WRITE loudly (a silent
/// accept would be the loss issue #1093 is about) and answers the reads and
/// releases with "nothing parked", so a drain in a build without a spool is a
/// no-op rather than a failure.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullUsageSpool;

const NULL_USAGE_SPOOL: NullUsageSpool = NullUsageSpool;

#[async_trait]
impl AiUsageSpool for NullUsageSpool {
    async fn spool(&self, job_id: AiImportJobId, _usage: SpooledUsage) -> Result<(), DomainError> {
        Err(DomainError::service_unavailable(format!(
            "the AI usage spool is not configured; the billed calls of job {} could not be parked \
             outside the primary database (issue #1093)",
            job_id.as_uuid()
        )))
    }

    async fn spooled(&self, _job_id: AiImportJobId) -> Result<Vec<SpooledUsage>, DomainError> {
        Ok(Vec::new())
    }

    async fn release(&self, _job_id: AiImportJobId, _key: Uuid) -> Result<(), DomainError> {
        Ok(())
    }
}

/// The spool handle of one parked entry. Adapter-internal: callers address an
/// entry by `(job_id, key)`, never by handle.
fn spool_handle(job_id: AiImportJobId, key: Uuid) -> String {
    format!("ai-usage/{}/{}", job_id.as_uuid(), key)
}

/// The handle PREFIX of one job's spooled entries.
fn spool_prefix(job_id: AiImportJobId) -> String {
    format!("ai-usage/{}/", job_id.as_uuid())
}

/// Store source documents (PDFs, CSVs) durably. Source documents are
/// distinct from preview payloads and must not overwrite them.
#[async_trait]
pub trait AiDocumentStore: Send + Sync {
    async fn put_source(
        &self,
        job_id: AiImportJobId,
        payload: Vec<u8>,
    ) -> Result<String, DomainError>;
    async fn get_source(&self, handle: &str) -> Result<Option<Vec<u8>>, DomainError>;
    async fn delete_source(&self, handle: &str) -> Result<(), DomainError>;
}

/// Small in-memory preview store for unit tests and local development. The
/// production composition root can replace it with an object-store adapter.
#[derive(Clone, Default, Debug)]
pub struct MemoryAiPreviewStore {
    // The double is `Clone` and is handed out by clone, so the payload map must
    // be shared: an owned `HashMap` field would give every clone an empty store
    // and break the lookup the test double exists to serve.
    values: Arc<RwLock<HashMap<String, Vec<u8>>>>, // ast-grep-ignore: arc-non-di-container
    /// The #1093 usage spool, `Debug`-keyed by handle. Deliberately a map of
    /// its own rather than entries in `values`: the spool must survive the
    /// preview payload it sits next to, and `handle_count_for_test` counts
    /// preview/source blobs only.
    ///
    /// `BTreeMap` because [`AiUsageSpool::spooled`] must report the entries in
    /// key order (billing order — the keys are UUIDv7).
    spool: Arc<RwLock<BTreeMap<String, Vec<u8>>>>, // ast-grep-ignore: arc-non-di-container
}

#[async_trait]
impl AiPreviewStore for MemoryAiPreviewStore {
    async fn put(&self, job_id: AiImportJobId, payload: Vec<u8>) -> Result<String, DomainError> {
        let handle = format!("ai-preview/{}", job_id.as_uuid());
        self.values.write().await.insert(handle.clone(), payload);
        Ok(handle)
    }

    async fn get(&self, handle: &str) -> Result<Option<Vec<u8>>, DomainError> {
        Ok(self.values.read().await.get(handle).cloned())
    }

    async fn delete(&self, handle: &str) -> Result<(), DomainError> {
        self.values.write().await.remove(handle);
        Ok(())
    }

    fn usage_spool(&self) -> &dyn AiUsageSpool {
        self
    }
}

#[async_trait]
impl AiUsageSpool for MemoryAiPreviewStore {
    async fn spool(&self, job_id: AiImportJobId, usage: SpooledUsage) -> Result<(), DomainError> {
        let handle = spool_handle(job_id, usage.key);
        let encoded = serde_json::to_vec(&usage).map_err(|error| {
            DomainError::validation(format!("spooled usage is not serializable: {error}"))
        })?;
        self.spool.write().await.insert(handle, encoded);
        Ok(())
    }

    async fn spooled(&self, job_id: AiImportJobId) -> Result<Vec<SpooledUsage>, DomainError> {
        let prefix = spool_prefix(job_id);
        let guard = self.spool.read().await;
        let mut entries = Vec::new();
        for (handle, encoded) in guard
            .iter()
            .filter(|(handle, _)| handle.starts_with(&prefix))
        {
            entries.push(
                serde_json::from_slice::<SpooledUsage>(encoded).map_err(|error| {
                    DomainError::validation(format!("{handle} is not a spooled usage: {error}"))
                })?,
            );
        }
        Ok(entries)
    }

    async fn release(&self, job_id: AiImportJobId, key: Uuid) -> Result<(), DomainError> {
        self.spool.write().await.remove(&spool_handle(job_id, key));
        Ok(())
    }
}

impl MemoryAiPreviewStore {
    /// Store a payload under an explicit handle (test helper).
    /// The production `put` derives the handle from the job id; tests
    /// sometimes need to control the handle to match a fake queue's
    /// `preview_handle` field.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn put_raw_for_test(&self, handle: String, payload: Vec<u8>) {
        self.values.write().await.insert(handle, payload);
    }

    /// The job's parked usage entries as they would be read back, for tests
    /// that assert the SPOOL and not the ledger (issue #1093 helper).
    #[cfg(any(test, feature = "test-support"))]
    pub async fn spooled_for_test(&self, job_id: AiImportJobId) -> Vec<SpooledUsage> {
        self.spooled(job_id).await.unwrap_or_default()
    }

    /// How many payload handles this store currently holds (test helper,
    /// issue #771 review).
    ///
    /// A refused upload must not have written its source document: asserting
    /// "no job row" alone would still pass if a future change stored the bytes
    /// before the refusal, leaking one document per rejected request.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn handle_count_for_test(&self) -> usize {
        self.values.read().await.len()
    }
}

#[async_trait]
impl AiDocumentStore for MemoryAiPreviewStore {
    async fn put_source(
        &self,
        job_id: AiImportJobId,
        payload: Vec<u8>,
    ) -> Result<String, DomainError> {
        let handle = format!("ai-source/{}", job_id.as_uuid());
        self.values.write().await.insert(handle.clone(), payload);
        Ok(handle)
    }

    async fn get_source(&self, handle: &str) -> Result<Option<Vec<u8>>, DomainError> {
        Ok(self.values.read().await.get(handle).cloned())
    }

    async fn delete_source(&self, handle: &str) -> Result<(), DomainError> {
        self.values.write().await.remove(handle);
        Ok(())
    }
}

#[async_trait]
impl AiDocumentSource for MemoryAiPreviewStore {
    async fn load(&self, handle: &str) -> Result<Vec<u8>, DomainError> {
        self.get(handle)
            .await?
            .ok_or_else(|| DomainError::not_found("ai-source"))
    }
}

#[async_trait]
pub trait AiDocumentSource: Send + Sync {
    async fn load(&self, handle: &str) -> Result<Vec<u8>, DomainError>;
}

/// Null-object payload store for a composition root with AI import disabled
/// (issue #181).
///
/// The production composition root must never hold a store that *silently*
/// accepts payloads it cannot keep. `MemoryAiPreviewStore` used to fill this
/// slot, and it does exactly that: a restart drops every byte it holds, so a
/// persisted job row outlives its own payload. This adapter instead refuses
/// every operation, so any code path that reaches it fails loudly and
/// immediately.
///
/// The refusal is a `ServiceUnavailable`, not a `NotFound`: nothing was lost,
/// the capability was never configured. That distinction matters downstream —
/// a `NotFound` is what marks a job permanently non-resumable
/// ([`JobStatus::PayloadUnavailable`](breakdown_core::ai::JobStatus::PayloadUnavailable)),
/// and a deployment that merely has AI import switched off must not
/// dead-letter jobs an operator may later enable the feature for.
///
/// Unreachable in practice: `main.rs` refuses to boot with `AI_IMPORT_ENABLED`
/// set and no payload storage configured, and every AI route returns `404`
/// while the feature is off.
#[derive(Clone, Copy, Default, Debug)]
pub struct UnconfiguredAiPayloadStore;

impl UnconfiguredAiPayloadStore {
    fn unavailable(operation: &str) -> DomainError {
        DomainError::service_unavailable(format!(
            "AI payload storage is not configured; cannot {operation}. \
             Set AI_PAYLOAD_S3_ENDPOINT, AI_PAYLOAD_S3_ACCESS_KEY and \
             AI_PAYLOAD_S3_SECRET_KEY."
        ))
    }
}

#[async_trait]
impl AiPreviewStore for UnconfiguredAiPayloadStore {
    async fn put(&self, _job_id: AiImportJobId, _payload: Vec<u8>) -> Result<String, DomainError> {
        Err(Self::unavailable("store a preview payload"))
    }

    async fn get(&self, _handle: &str) -> Result<Option<Vec<u8>>, DomainError> {
        Err(Self::unavailable("read a preview payload"))
    }

    async fn delete(&self, _handle: &str) -> Result<(), DomainError> {
        Err(Self::unavailable("delete a preview payload"))
    }
}

#[async_trait]
impl AiDocumentStore for UnconfiguredAiPayloadStore {
    async fn put_source(
        &self,
        _job_id: AiImportJobId,
        _payload: Vec<u8>,
    ) -> Result<String, DomainError> {
        Err(Self::unavailable("store a source document"))
    }

    async fn get_source(&self, _handle: &str) -> Result<Option<Vec<u8>>, DomainError> {
        Err(Self::unavailable("read a source document"))
    }

    async fn delete_source(&self, _handle: &str) -> Result<(), DomainError> {
        Err(Self::unavailable("delete a source document"))
    }
}

#[async_trait]
impl AiDocumentSource for UnconfiguredAiPayloadStore {
    async fn load(&self, _handle: &str) -> Result<Vec<u8>, DomainError> {
        Err(Self::unavailable("load a source document"))
    }
}

#[cfg(test)]
mod usage_spool_tests {
    use breakdown_core::ai::{BilledCall, LlmCallUsage, LlmProvider};
    use uuid::Uuid;

    use super::{AiUsageSpool, MemoryAiPreviewStore, SpooledUsage};

    fn call(tokens_in: u64) -> BilledCall {
        BilledCall {
            provider: LlmProvider::Neuralwatt,
            model: "fixture-model".to_owned(),
            usage: LlmCallUsage {
                tokens_in,
                ..LlmCallUsage::default()
            },
        }
    }

    /// The in-process double must behave like the object store the production
    /// adapter writes to (issue #1093): one entry per idempotency key, reported
    /// in key order, released after its append committed.
    #[tokio::test]
    async fn a_parked_entry_is_listed_released_and_never_duplicated() {
        let store = MemoryAiPreviewStore::default();
        let job = breakdown_core::ai::AiImportJobId::new();
        let first = SpooledUsage {
            key: Uuid::now_v7(),
            calls: vec![call(11)],
        };
        let second = SpooledUsage {
            key: Uuid::now_v7(),
            calls: vec![call(22)],
        };
        store
            .spool(job, first.clone())
            .await
            .expect("the double accepts spooled usage");
        store
            .spool(job, second.clone())
            .await
            .expect("the double accepts spooled usage");

        // Re-spooling the SAME key (the drain retrying an append it could not
        // commit) replaces the entry instead of adding a second copy.
        store
            .spool(job, first.clone())
            .await
            .expect("re-spooling is a replace, not a second entry");
        let spooled = store.spooled(job).await.expect("the spool is readable");
        assert_eq!(spooled.len(), 2, "one entry per key: {spooled:?}");
        assert_eq!(
            spooled.iter().map(|entry| entry.key).collect::<Vec<_>>(),
            vec![first.key, second.key],
            "the entries are reported in key order — billing order, because the \\
             keys are UUIDv7"
        );
        // Another job's entries are invisible: the drain appends them under
        // THEIR job's fence, never this one's.
        assert!(
            store
                .spooled(breakdown_core::ai::AiImportJobId::new())
                .await
                .expect("the spool is readable")
                .is_empty()
        );

        store
            .release(job, first.key)
            .await
            .expect("a release succeeds");
        // A release of an entry that is already gone is a no-op: a drain may
        // race a release that has already committed.
        store
            .release(job, first.key)
            .await
            .expect("a repeated release is a no-op");
        assert_eq!(
            store.spooled(job).await.expect("the spool is readable"),
            vec![second]
        );
        // The spool shares neither storage nor counting with the payloads.
        assert_eq!(store.handle_count_for_test().await, 0);
    }

    /// The default accessor is a store WITHOUT a spool: the write is refused
    /// loudly (a silent accept is the loss the issue is about), while the read
    /// and the release answer "nothing parked", so a drain is a no-op there.
    #[tokio::test]
    async fn a_store_without_a_spool_refuses_the_write_but_drains_nothing() {
        let job = breakdown_core::ai::AiImportJobId::new();
        let null = super::NullUsageSpool;
        assert!(
            null.spool(
                job,
                SpooledUsage {
                    key: Uuid::now_v7(),
                    calls: vec![call(1)],
                }
            )
            .await
            .is_err(),
            "parking a paid call must never silently succeed nowhere"
        );
        assert!(null.spooled(job).await.expect("read is a no-op").is_empty());
        null.release(job, Uuid::now_v7())
            .await
            .expect("release is a no-op");
    }
}
