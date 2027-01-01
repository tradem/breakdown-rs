// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)

// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use breakdown_core::ai as core_ai;
use breakdown_core::ai::AiImportJobId;
use breakdown_core::error::DomainError;
use tokio::sync::RwLock;
use uuid::Uuid;

#[deprecated(since = "0.102.0", note = "import from breakdown_core")]
pub use breakdown_core::ai::{
    AiDocumentSource, AiDocumentStore, AiPreviewStore, AiUsageSpool, NullUsageSpool, SpooledUsage,
};

/// The spool handle of one parked entry. Adapter-internal: callers address an
/// entry by `(job_id, key)`, never by handle.
fn spool_handle(job_id: AiImportJobId, key: Uuid) -> String {
    format!("ai-usage/{}/{}", job_id.as_uuid(), key)
}

/// The handle PREFIX of one job's spooled entries.
fn spool_prefix(job_id: AiImportJobId) -> String {
    format!("ai-usage/{}/", job_id.as_uuid())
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
impl core_ai::AiPreviewStore for MemoryAiPreviewStore {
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

    fn usage_spool(&self) -> &dyn core_ai::AiUsageSpool {
        self
    }
}

#[async_trait]
impl core_ai::AiUsageSpool for MemoryAiPreviewStore {
    async fn spool(
        &self,
        job_id: AiImportJobId,
        usage: core_ai::SpooledUsage,
    ) -> Result<(), DomainError> {
        let handle = spool_handle(job_id, usage.key);
        let encoded = serde_json::to_vec(&usage).map_err(|error| {
            DomainError::validation(format!("spooled usage is not serializable: {error}"))
        })?;
        self.spool.write().await.insert(handle, encoded);
        Ok(())
    }

    async fn spooled(
        &self,
        job_id: AiImportJobId,
    ) -> Result<Vec<core_ai::SpooledUsage>, DomainError> {
        let prefix = spool_prefix(job_id);
        let guard = self.spool.read().await;
        let mut entries = Vec::new();
        for (handle, encoded) in guard
            .iter()
            .filter(|(handle, _)| handle.starts_with(&prefix))
        {
            entries.push(
                serde_json::from_slice::<core_ai::SpooledUsage>(encoded).map_err(|error| {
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
    pub async fn spooled_for_test(&self, job_id: AiImportJobId) -> Vec<core_ai::SpooledUsage> {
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
impl core_ai::AiDocumentStore for MemoryAiPreviewStore {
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
impl core_ai::AiDocumentSource for MemoryAiPreviewStore {
    async fn load(&self, handle: &str) -> Result<Vec<u8>, DomainError> {
        self.get(handle)
            .await?
            .ok_or_else(|| DomainError::not_found("ai-source"))
    }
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
impl core_ai::AiPreviewStore for UnconfiguredAiPayloadStore {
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
impl core_ai::AiDocumentStore for UnconfiguredAiPayloadStore {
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
impl core_ai::AiDocumentSource for UnconfiguredAiPayloadStore {
    async fn load(&self, _handle: &str) -> Result<Vec<u8>, DomainError> {
        Err(Self::unavailable("load a source document"))
    }
}

#[cfg(test)]
mod usage_spool_tests {
    use breakdown_core::ai::{
        AiUsageSpool, BilledCall, LlmCallUsage, LlmProvider, NullUsageSpool, SpooledUsage,
    };
    use uuid::Uuid;

    use super::MemoryAiPreviewStore;

    fn call(tokens_in: u64) -> BilledCall {
        BilledCall {
            provider: LlmProvider::Neuralwatt,
            model: "fixture-model".to_owned(),
            usage: LlmCallUsage {
                tokens_in,
                ..LlmCallUsage::default()
            },
            component: breakdown_core::ai::BilledComponent::Extraction,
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
        let null = NullUsageSpool;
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
