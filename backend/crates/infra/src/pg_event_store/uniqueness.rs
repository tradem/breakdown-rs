// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Canonical cross-aggregate uniqueness claim keys (ADR-036 / ADR-044).
//!
//! The four migrated invariants — episode/season/block numbering
//! `(project_id, number)` and scene_shoot pair-uniqueness
//! `(scene_id, shooting_day_id)` — are enforced by an atomic insert into
//! `event_store.es_uniqueness_claims` inside the same transaction as the event
//! append. The key builders here define that claim key once so the write
//! boundary and the tests agree on its shape.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Discriminates the four migrated invariants in the uniqueness-claim table
/// and maps a duplicate claim to the invariant's registered 409 problem code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReservationKind {
    EpisodeNumber,
    SeasonNumber,
    BlockNumber,
    SceneShootPair,
}

impl ReservationKind {
    /// Derives the invariant from a claim key's prefix (the key shapes are
    /// fixed in this module's key builders).
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        if key.starts_with("epnum-") {
            Some(Self::EpisodeNumber)
        } else if key.starts_with("seasnum-") {
            Some(Self::SeasonNumber)
        } else if key.starts_with("blocknum-") {
            Some(Self::BlockNumber)
        } else if key.starts_with("sspair-") {
            Some(Self::SceneShootPair)
        } else {
            None
        }
    }

    /// Aggregate event-stream category the claim protects.
    #[must_use]
    pub fn aggregate_category(self) -> &'static str {
        match self {
            Self::EpisodeNumber => "episode",
            Self::SeasonNumber => "season",
            Self::BlockNumber => "block",
            Self::SceneShootPair => "scene_shoot",
        }
    }

    /// Canonical label used in tracing/log output and diagnostics.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EpisodeNumber => "episode_number",
            Self::SeasonNumber => "season_number",
            Self::BlockNumber => "block_number",
            Self::SceneShootPair => "scene_shoot_pair",
        }
    }
}

/// Builds the opaque claim key. Shapes follow ADR-035 B4: the tenant-scoped
/// container id leads the key.
///
/// - the tenant id is emitted as compact UUID hex (32 chars), and
/// - the `(scene_id, shooting_day_id)` pair collapses into a truncated
///   SHA-256 (12 bytes = 24 hex chars) — a birthday collision would need
///   ~2^48 concurrently-planned pairs to matter, far beyond anything this
///   domain models, and a collision errs conservative (one extra 409).
#[must_use]
pub fn episode_number_key(project_id: Uuid, number: i32) -> String {
    format!("epnum-{}-{number}", uuid_simple(project_id))
}

/// Claim key for `(project_id, number)` season numbering.
#[must_use]
pub fn season_number_key(project_id: Uuid, number: i32) -> String {
    format!("seasnum-{}-{number}", uuid_simple(project_id))
}

/// Claim key for `(project_id, number)` block numbering.
#[must_use]
pub fn block_number_key(project_id: Uuid, number: i32) -> String {
    format!("blocknum-{}-{number}", uuid_simple(project_id))
}

/// Lower-case hex of a byte slice.
fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Claim key for `(scene_id, shooting_day_id)` scene-shoot pair uniqueness.
#[must_use]
pub fn scene_shoot_pair_key(scene_id: Uuid, shooting_day_id: Uuid) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(scene_id.as_bytes());
    hasher.update(shooting_day_id.as_bytes());
    let digest = hasher.finalize();
    let hex = hex_lower(&digest[..12]);
    format!("sspair-{hex}")
}

/// Compact (dashless) hex form of a UUID — 32 characters.
fn uuid_simple(id: Uuid) -> impl std::fmt::Display {
    id.simple()
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[test]
    fn key_builders_stay_below_the_stream_id_cap() {
        let big = Uuid::now_v7();
        let max = i32::MAX;
        for (key, kind) in [
            (episode_number_key(big, max), ReservationKind::EpisodeNumber),
            (season_number_key(big, max), ReservationKind::SeasonNumber),
            (block_number_key(big, max), ReservationKind::BlockNumber),
        ] {
            let stream_id = format!("reservation-{key}");
            assert!(stream_id.len() <= 64, "key '{stream_id}' exceeds 64 chars");
            assert_eq!(ReservationKind::from_key(&key), Some(kind));
        }
        let pair = scene_shoot_pair_key(big, Uuid::now_v7());
        let stream_id = format!("reservation-{pair}");
        assert!(stream_id.len() <= 64, "key '{stream_id}' exceeds 64 chars");
        assert_eq!(
            ReservationKind::from_key(&pair),
            Some(ReservationKind::SceneShootPair)
        );
        let hex = pair.strip_prefix("sspair-").unwrap();
        assert_eq!(hex.len(), 24);
        assert!(
            hex.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        );
    }

    #[test]
    fn scene_shoot_pair_key_is_deterministic() {
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        assert_eq!(scene_shoot_pair_key(a, b), scene_shoot_pair_key(a, b));
        assert_ne!(scene_shoot_pair_key(a, b), scene_shoot_pair_key(b, a));
    }
}
