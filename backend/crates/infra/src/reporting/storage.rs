// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: grok-4.5 (opencode-go)
// Co-authored-by: gpt-5.6-luna (opencode-go)

//! OpenDAL-backed `ReportArchiveStorage` adapters.
//!
//! Two roles share the same trait:
//! 1. **Staging** — durable internal Garage/S3 (adapter #1).
//! 2. **External** — configured provider (S3/GCS/WebDAV via OpenDAL, or
//!    Google Drive via `services-gdrive` when gated) (adapter #2).
//!
//! Key layout is adapter-internal. Typed errors never carry PDF bytes or
//! credentials; logging in this module never emits payload bytes.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use breakdown_core::reporting::{
    ContentDigest, ReportArchiveStorage, ReportArtifact, ReportArtifactKey, ReportStorageError,
};
use breakdown_core::settings::ports::{
    CredentialVault, GDriveCredentialBundle, SettingsRepository, VaultBinding,
};
use opendal::Operator;
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, warn};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// OpenDAL adapter (Garage/S3 staging + generic external backends)
// ---------------------------------------------------------------------------

/// Role label used only in Debug output (never credentials).
#[derive(Debug, Clone, Copy)]
pub enum StorageRole {
    Staging,
    External,
}

impl fmt::Display for StorageRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Staging => write!(f, "staging"),
            Self::External => write!(f, "external"),
        }
    }
}

/// OpenDAL-backed report archive storage.
///
/// Key layout (adapter-internal, never exposed via the port beyond the
/// deterministic key the caller already chose):
/// `{prefix}{key}` where `prefix` is optional (e.g. `report-staging/`).
#[derive(Clone)]
pub struct OpenDalReportArchiveStorage {
    op: Operator,
    /// Optional key prefix (must not contain credentials).
    prefix: String,
    role: StorageRole,
}

impl fmt::Debug for OpenDalReportArchiveStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenDalReportArchiveStorage")
            .field("prefix", &self.prefix)
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

impl OpenDalReportArchiveStorage {
    /// Build from a pre-configured OpenDAL operator.
    pub fn new(op: Operator, role: StorageRole) -> Self {
        Self {
            op,
            prefix: String::new(),
            role,
        }
    }

    /// Build with an explicit key prefix (e.g. `report-staging/`).
    pub fn with_prefix(op: Operator, role: StorageRole, prefix: impl Into<String>) -> Self {
        Self {
            op,
            prefix: prefix.into(),
            role,
        }
    }

    /// Staging instance from env (`REPORT_BACKUP_STAGING_*`, falling back to `S3_*`).
    pub fn staging_from_env() -> Result<Self, ReportStorageError> {
        let endpoint =
            env_first(&["REPORT_BACKUP_STAGING_ENDPOINT", "S3_ENDPOINT"]).ok_or_else(|| {
                ReportStorageError::CredentialMissing {
                    detail: "REPORT_BACKUP_STAGING_ENDPOINT or S3_ENDPOINT must be set".into(),
                }
            })?;
        let access_key = env_first(&["REPORT_BACKUP_STAGING_ACCESS_KEY", "S3_ACCESS_KEY"])
            .ok_or_else(|| ReportStorageError::CredentialMissing {
                detail: "REPORT_BACKUP_STAGING_ACCESS_KEY or S3_ACCESS_KEY must be set".into(),
            })?;
        let secret_key = env_first(&["REPORT_BACKUP_STAGING_SECRET_KEY", "S3_SECRET_KEY"])
            .ok_or_else(|| ReportStorageError::CredentialMissing {
                detail: "REPORT_BACKUP_STAGING_SECRET_KEY or S3_SECRET_KEY must be set".into(),
            })?;
        let bucket = env_first(&["REPORT_BACKUP_STAGING_BUCKET", "S3_BUCKET"])
            .unwrap_or_else(|| "report-staging".into());
        let prefix = std::env::var("REPORT_BACKUP_STAGING_PREFIX")
            .unwrap_or_else(|_| "report-staging/".into());

        let op = build_s3_operator(&endpoint, &access_key, &secret_key, &bucket)?;
        Ok(Self::with_prefix(op, StorageRole::Staging, prefix))
    }

    /// External provider from env.
    ///
    /// `REPORT_BACKUP_PROVIDER` selects the backend:
    /// - `s3` (default) — S3-compatible external bucket
    /// - `gdrive` — OpenDAL `services-gdrive` (spike-gated)
    /// - `memory` — in-process map (tests / dry-run only; not constructed here)
    pub fn external_from_env() -> Result<Self, ReportStorageError> {
        let provider = std::env::var("REPORT_BACKUP_PROVIDER")
            .unwrap_or_else(|_| "s3".into())
            .to_ascii_lowercase();

        match provider.as_str() {
            "s3" | "garage" => Self::external_s3_from_env(),
            "gdrive" | "google" | "google-drive" => Err(ReportStorageError::CredentialMissing {
                detail: "GDrive credentials must be loaded from the Settings/Vault binding".into(),
            }),
            other => Err(ReportStorageError::CredentialMissing {
                detail: format!("unknown REPORT_BACKUP_PROVIDER: {other}"),
            }),
        }
    }

    fn external_s3_from_env() -> Result<Self, ReportStorageError> {
        let endpoint = env_first(&["REPORT_BACKUP_ENDPOINT", "S3_ENDPOINT"]).ok_or_else(|| {
            ReportStorageError::CredentialMissing {
                detail: "REPORT_BACKUP_ENDPOINT or S3_ENDPOINT must be set".into(),
            }
        })?;
        let access_key =
            env_first(&["REPORT_BACKUP_ACCESS_KEY", "S3_ACCESS_KEY"]).ok_or_else(|| {
                ReportStorageError::CredentialMissing {
                    detail: "REPORT_BACKUP_ACCESS_KEY or S3_ACCESS_KEY must be set".into(),
                }
            })?;
        let secret_key =
            env_first(&["REPORT_BACKUP_SECRET_KEY", "S3_SECRET_KEY"]).ok_or_else(|| {
                ReportStorageError::CredentialMissing {
                    detail: "REPORT_BACKUP_SECRET_KEY or S3_SECRET_KEY must be set".into(),
                }
            })?;
        let bucket = env_first(&["REPORT_BACKUP_BUCKET"]).unwrap_or_else(|| "report-backup".into());
        let prefix =
            std::env::var("REPORT_BACKUP_PREFIX").unwrap_or_else(|_| "report-backup/".into());

        let op = build_s3_operator(&endpoint, &access_key, &secret_key, &bucket)?;
        Ok(Self::with_prefix(op, StorageRole::External, prefix))
    }

    /// Build the GDrive external storage from an opaque Settings binding.
    ///
    /// The Vault fetch is asynchronous and therefore happens before the
    /// synchronous OpenDAL builder is invoked. The credentials are borrowed
    /// only while constructing the operator and never enter this adapter's
    /// `Debug` output or an error value.
    pub async fn external_from_vault(
        vault: &dyn CredentialVault,
        settings_id: Uuid,
        binding: &VaultBinding,
    ) -> Result<Self, ReportStorageError> {
        let bundle = vault
            .fetch_gdrive(settings_id, &binding.vault_key_id)
            .await
            .map_err(|error| {
                ReportStorageError::provider_failure(format!(
                    "GDrive credential binding unavailable: {error}"
                ))
            })?;
        let prefix =
            std::env::var("REPORT_BACKUP_PREFIX").unwrap_or_else(|_| "report-backup/".into());
        Self::from_gdrive_bundle(&bundle, prefix)
    }

    /// Validate a Vault-backed binding with a non-mutating provider check.
    /// This is used before Settings rotation/migration; normal API boot can
    /// use `external_from_vault` without making GDrive availability a boot
    /// dependency.
    pub async fn validate_from_vault(
        vault: &dyn CredentialVault,
        settings_id: Uuid,
        binding: &VaultBinding,
    ) -> Result<(), ReportStorageError> {
        let storage = Self::external_from_vault(vault, settings_id, binding).await?;
        storage.op.check().await.map_err(|error| {
            let _ = error;
            ReportStorageError::provider_failure("GDrive provider validation failed")
        })
    }

    fn from_gdrive_bundle(
        bundle: &GDriveCredentialBundle,
        prefix: String,
    ) -> Result<Self, ReportStorageError> {
        let mut builder = opendal::services::Gdrive::default()
            .client_id(bundle.client_id())
            .client_secret(bundle.client_secret())
            .refresh_token(bundle.refresh_token());
        if let Some(root) = bundle.root_folder_id() {
            builder = builder.root(root);
        }

        let op = Operator::new(builder).map_err(|error| {
            let _ = error;
            ReportStorageError::provider_failure("failed to create GDrive operator")
        })?;

        Ok(Self::with_prefix(op, StorageRole::External, prefix))
    }

    fn full_key(&self, key: &ReportArtifactKey) -> String {
        format!("{}{}", self.prefix, key.as_str())
    }
}

#[async_trait]
impl ReportArchiveStorage for OpenDalReportArchiveStorage {
    async fn put(
        &self,
        key: &ReportArtifactKey,
        bytes: &[u8],
        content_type: &str,
        digest: &ContentDigest,
    ) -> Result<(), ReportStorageError> {
        let path = self.full_key(key);
        debug!(
            role = %self.role,
            key = %key,
            bytes_len = bytes.len(),
            digest = %digest,
            "report archive put"
        );
        // Never log `bytes`.
        self.op
            .write_with(&path, bytes.to_vec())
            .content_type(content_type)
            .user_metadata(HashMap::from([(
                "content_digest".to_string(),
                digest.as_str().to_string(),
            )]))
            .await
            .map_err(|e| {
                warn!(role = %self.role, key = %key, "report archive put failed");
                let _ = e;
                ReportStorageError::provider_failure("put failed")
            })?;
        Ok(())
    }

    async fn fetch(&self, key: &ReportArtifactKey) -> Result<ReportArtifact, ReportStorageError> {
        let path = self.full_key(key);
        let meta = match self.op.stat(&path).await {
            Ok(m) => m,
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => {
                return Err(ReportStorageError::NotFound {
                    key: key.as_str().into(),
                });
            }
            Err(e) => {
                let _ = e;
                return Err(ReportStorageError::provider_failure("stat failed"));
            }
        };

        let buf = self.op.read(&path).await.map_err(|e| {
            let _ = e;
            ReportStorageError::provider_failure("read failed")
        })?;

        // opendal 0.59 (RFC-8194): `user_metadata()` returns an owned
        // `UserMetadata` view whose `get()` yields `Option<&str>` —
        // clone directly into the validator instead of `.cloned()`.
        let digest = meta
            .user_metadata()
            .and_then(|m| m.get("content_digest"))
            .and_then(|s| ContentDigest::new(s).ok());

        let content_type = meta
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_string();

        Ok(ReportArtifact {
            bytes: buf.to_vec(),
            content_type,
            digest,
        })
    }

    async fn delete(&self, key: &ReportArtifactKey) -> Result<(), ReportStorageError> {
        let path = self.full_key(key);
        match self.op.delete(&path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(()),
            Err(e) => {
                let _ = e;
                Err(ReportStorageError::provider_failure("delete failed"))
            }
        }
    }

    async fn exists(&self, key: &ReportArtifactKey) -> Result<bool, ReportStorageError> {
        let path = self.full_key(key);
        match self.op.stat(&path).await {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(false),
            Err(e) => {
                let _ = e;
                Err(ReportStorageError::provider_failure("exists/stat failed"))
            }
        }
    }
}

/// Report storage that refreshes its OpenDAL operator when the referenced
/// Settings binding changes. Each operation re-reads the reference, so a
/// running worker observes credential rotation/revocation without a process
/// restart. A Vault/read-model outage fails closed instead of using a stale
/// operator.
#[derive(Clone)]
pub struct VaultBackedReportArchiveStorage {
    vault: Arc<dyn CredentialVault>,
    settings_repo: Arc<dyn SettingsRepository>,
    settings_id: Uuid,
    // Lazy-resolved handle shared across cheap clones of this storage: the
    // first operation resolves the operator, every later clone reuses it until
    // the Settings binding rotates (non-DI shared state, AGENTS.md §1).
    cached: Arc<RwLock<Option<CachedVaultStorage>>>, // ast-grep-ignore: arc-non-di-container
}

struct CachedVaultStorage {
    vault_key_id: String,
    vault_version: u64,
    storage: OpenDalReportArchiveStorage,
}

impl fmt::Debug for VaultBackedReportArchiveStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultBackedReportArchiveStorage")
            .field("settings_id", &self.settings_id)
            .finish_non_exhaustive()
    }
}

impl VaultBackedReportArchiveStorage {
    pub fn new(
        vault: Arc<dyn CredentialVault>,
        settings_repo: Arc<dyn SettingsRepository>,
        settings_id: Uuid,
    ) -> Self {
        Self {
            vault,
            settings_repo,
            settings_id,
            // Construction of the justified lazy handle cache (see the field
            // comment): all clones resolve through the same cell.
            cached: Arc::new(RwLock::new(None)), // ast-grep-ignore: arc-non-di-container
        }
    }

    async fn resolve(&self) -> Result<OpenDalReportArchiveStorage, ReportStorageError> {
        let view = self
            .settings_repo
            .find_by_id(self.settings_id)
            .await
            .map_err(|error| {
                ReportStorageError::provider_failure(format!(
                    "GDrive Settings binding unavailable: {error}"
                ))
            })?;
        if view.provider != "gdrive"
            || view.binding_state
                == breakdown_core::settings::views::CredentialBindingState::Revoked
        {
            return Err(ReportStorageError::provider_failure(
                "GDrive Settings binding is not active",
            ));
        }

        if let Some(cached) = self.cached.read().await.as_ref()
            && cached.vault_key_id == view.vault_key_id
            && cached.vault_version == view.vault_version
        {
            return Ok(cached.storage.clone());
        }

        let storage = OpenDalReportArchiveStorage::external_from_vault(
            &*self.vault,
            self.settings_id,
            &VaultBinding {
                vault_key_id: view.vault_key_id.clone(),
                vault_version: view.vault_version,
            },
        )
        .await?;
        let mut cached = self.cached.write().await;
        *cached = Some(CachedVaultStorage {
            vault_key_id: view.vault_key_id,
            vault_version: view.vault_version,
            storage: storage.clone(),
        });
        Ok(storage)
    }
}

#[async_trait]
impl ReportArchiveStorage for VaultBackedReportArchiveStorage {
    async fn put(
        &self,
        key: &ReportArtifactKey,
        bytes: &[u8],
        content_type: &str,
        digest: &ContentDigest,
    ) -> Result<(), ReportStorageError> {
        self.resolve()
            .await?
            .put(key, bytes, content_type, digest)
            .await
    }

    async fn fetch(&self, key: &ReportArtifactKey) -> Result<ReportArtifact, ReportStorageError> {
        self.resolve().await?.fetch(key).await
    }

    async fn delete(&self, key: &ReportArtifactKey) -> Result<(), ReportStorageError> {
        self.resolve().await?.delete(key).await
    }

    async fn exists(&self, key: &ReportArtifactKey) -> Result<bool, ReportStorageError> {
        self.resolve().await?.exists(key).await
    }
}

/// Fail-closed storage used when a configured external provider cannot be
/// constructed. In particular, GDrive never falls back to memory storage when
/// Vault or its Settings binding is unavailable; queued jobs can retry through
/// the normal worker policy instead.
#[derive(Clone, Debug)]
pub struct UnavailableReportArchiveStorage {
    detail: String,
}

impl UnavailableReportArchiveStorage {
    pub fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }

    fn error(&self) -> ReportStorageError {
        ReportStorageError::provider_failure(self.detail.clone())
    }
}

#[async_trait]
impl ReportArchiveStorage for UnavailableReportArchiveStorage {
    async fn put(
        &self,
        _key: &ReportArtifactKey,
        _bytes: &[u8],
        _content_type: &str,
        _digest: &ContentDigest,
    ) -> Result<(), ReportStorageError> {
        Err(self.error())
    }

    async fn fetch(&self, _key: &ReportArtifactKey) -> Result<ReportArtifact, ReportStorageError> {
        Err(self.error())
    }

    async fn delete(&self, _key: &ReportArtifactKey) -> Result<(), ReportStorageError> {
        Err(self.error())
    }

    async fn exists(&self, _key: &ReportArtifactKey) -> Result<bool, ReportStorageError> {
        Err(self.error())
    }
}

fn build_s3_operator(
    endpoint: &str,
    access_key: &str,
    secret_key: &str,
    bucket: &str,
) -> Result<Operator, ReportStorageError> {
    // Pin the internal step-ca root on https:// endpoints (ADR-024): both the
    // photo storage and the report-archival S3 links run through the Caddy
    // internal TLS site, whose cert is signed by the private CA.
    let root_cert = crate::tls::root_cert_from_env("S3_TLS_ROOT_CERT").map_err(|e| {
        ReportStorageError::provider_failure(format!("invalid S3_TLS_ROOT_CERT: {e}"))
    })?;

    crate::tls::s3_builder(
        endpoint,
        access_key,
        secret_key,
        bucket,
        root_cert.as_deref(),
    )
    .map_err(ReportStorageError::provider_failure)
}

fn env_first(keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Ok(v) = std::env::var(k)
            && !v.is_empty()
        {
            return Some(v);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// In-memory adapter (unit tests + dry-run external)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct MemoryEntry {
    bytes: Vec<u8>,
    content_type: String,
    digest: ContentDigest,
}

/// In-process `ReportArchiveStorage` for tests and optional dry-run external.
#[derive(Clone, Default)]
pub struct MemoryReportArchiveStorage {
    // In-process double: clones share one map, otherwise `put` on one clone
    // would be invisible to the next `get` on another.
    inner: Arc<Mutex<HashMap<String, MemoryEntry>>>, // ast-grep-ignore: arc-non-di-container
    /// When true, `put` fails with ProviderFailure (for retry tests).
    // The fault switch and the counter are observed from clones of the double
    // (retry/idempotency tests), so the state must be shared.
    fail_puts: Arc<Mutex<bool>>, // ast-grep-ignore: arc-non-di-container
    /// Count of successful puts (for idempotency assertions).
    put_count: Arc<Mutex<u64>>, // ast-grep-ignore: arc-non-di-container
}

impl fmt::Debug for MemoryReportArchiveStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryReportArchiveStorage")
            .finish_non_exhaustive()
    }
}

impl MemoryReportArchiveStorage {
    pub fn new() -> Self {
        Self::default()
    }

    /// Force subsequent puts to fail (until cleared).
    pub async fn set_fail_puts(&self, fail: bool) {
        *self.fail_puts.lock().await = fail;
    }

    /// Number of successful put operations.
    pub async fn put_count(&self) -> u64 {
        *self.put_count.lock().await
    }
}

#[async_trait]
impl ReportArchiveStorage for MemoryReportArchiveStorage {
    async fn put(
        &self,
        key: &ReportArtifactKey,
        bytes: &[u8],
        content_type: &str,
        digest: &ContentDigest,
    ) -> Result<(), ReportStorageError> {
        if *self.fail_puts.lock().await {
            return Err(ReportStorageError::provider_failure("injected put failure"));
        }
        let mut guard = self.inner.lock().await;
        guard.insert(
            key.as_str().to_string(),
            MemoryEntry {
                bytes: bytes.to_vec(),
                content_type: content_type.to_string(),
                digest: digest.clone(),
            },
        );
        *self.put_count.lock().await += 1;
        Ok(())
    }

    async fn fetch(&self, key: &ReportArtifactKey) -> Result<ReportArtifact, ReportStorageError> {
        let guard = self.inner.lock().await;
        let entry = guard
            .get(key.as_str())
            .ok_or_else(|| ReportStorageError::NotFound {
                key: key.as_str().into(),
            })?;
        Ok(ReportArtifact {
            bytes: entry.bytes.clone(),
            content_type: entry.content_type.clone(),
            digest: Some(entry.digest.clone()),
        })
    }

    async fn delete(&self, key: &ReportArtifactKey) -> Result<(), ReportStorageError> {
        self.inner.lock().await.remove(key.as_str());
        Ok(())
    }

    async fn exists(&self, key: &ReportArtifactKey) -> Result<bool, ReportStorageError> {
        Ok(self.inner.lock().await.contains_key(key.as_str()))
    }
}

/// Compute a hex SHA-256 digest of `bytes`.
/// Lower-case hex of a byte slice.
///
/// `format!("{b:02x}")` per byte in a `collect()` would allocate a temporary
/// `String` per byte (clippy::format_collect); writing straight into one
/// pre-sized buffer does not.
fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing into a `String` cannot fail.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub fn sha256_hex(bytes: &[u8]) -> ContentDigest {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let out = hasher.finalize();
    // Hex encode without pulling an extra crate.
    let hex = hex_lower(&out);
    #[expect(
        clippy::expect_used,
        reason = "sha256 hex output is always a valid `ContentDigest`"
    )]
    ContentDigest::new(hex).expect("sha256 hex is always valid")
}

/// Build the deterministic staging key for a job.
pub fn staging_key(
    shooting_day_id: uuid::Uuid,
    kind: &str,
    locale: &str,
    template_version: &str,
    digest: &ContentDigest,
) -> Result<ReportArtifactKey, ReportStorageError> {
    // Include digest so content-addressed retries land on the same object.
    ReportArtifactKey::new(format!(
        "{shooting_day_id}/{kind}/{locale}/{template_version}/{digest}.pdf"
    ))
}

/// Build the deterministic external destination key (idempotent overwrite).
pub fn external_key(
    shooting_day_id: uuid::Uuid,
    kind: &str,
    locale: &str,
    template_version: &str,
) -> Result<ReportArtifactKey, ReportStorageError> {
    ReportArtifactKey::new(format!(
        "{shooting_day_id}/{kind}/{locale}/v{template_version}.pdf"
    ))
}
