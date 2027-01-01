// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: longcat-2.0 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Globally shared Value Objects and Domain Primitives.

use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;
use utoipa::ToSchema;
use uuid::Uuid;

/// Cross-cutting metadata attached to every event-sourced command.
///
/// `EventMetadata` captures *who* triggered each event (`actor`), *how*
/// (`provenance`), and *where* (`project_id` for tenant scoping). Every
/// aggregate's `Entity::Metadata` is set to this shared type so the audit
/// projector can extract actor/provenance/project uniformly.
///
/// Pre-existing events of formerly `()`-aggregates carry `provenance = System`,
/// `actor = None`, `project_id = None` (honest state, no fabrication).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventMetadata {
    /// The authenticated OIDC `sub` claim, if dispatched by a human actor.
    pub actor: Option<UserId>,
    /// Discriminates human-initiated, saga-initiated, and system-initiated commands.
    pub provenance: Provenance,
    /// Denormalized tenant key — populated by command adapters at dispatch time.
    ///
    /// `#[serde(rename = "series_id")]` is **load-bearing, not cosmetic**
    /// (issue #591, layer 2). This type is the metadata of *every* persisted
    /// event, so the serialized key cannot change: ADR-002 forbids rewriting
    /// history, and a rename here would make every already-stored event
    /// un-deserializable — surfacing as a projector dying with SQLSTATE 22 and
    /// dead-lettering via the #37 path rather than as a compile error.
    #[serde(rename = "series_id")]
    pub project_id: Option<ProjectId>,
}

/// Discriminates who/what initiated a command.
///
/// - `Human` — dispatched by an authenticated user.
/// - `Saga` — dispatched by a named saga (stable string identifier).
/// - `System` — dispatched by an internal system path (neither human nor named saga).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Provenance {
    #[default]
    Human,
    Saga(String),
    System,
}

impl Provenance {
    /// Create a `Saga` provenance with a static name.
    pub fn saga(name: &'static str) -> Self {
        Provenance::Saga(name.to_string())
    }

    /// Canonical string representation for the `projection_audit.provenance` column.
    pub fn as_str(&self) -> &str {
        match self {
            Provenance::Human => "Human",
            Provenance::Saga(name) => name,
            Provenance::System => "System",
        }
    }
}

/// Opaque identifier for a user, wrapping the OIDC `sub` claim.
///
/// `UserId` references the authenticated principal without ever decoding,
/// storing, or dereferencing identity attributes in `core`. The backend only
/// trusts the IdP-issued `sub`; account lifecycle lives exclusively in the
/// OIDC provider (ADR-010). Unlike the hierarchy ids, `UserId` is *not* a
/// UUIDv7 — it is the raw string subject the IdP assigns.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(transparent)]
pub struct UserId(pub String);

impl UserId {
    /// Construct a `UserId` from an OIDC `sub` claim string.
    pub fn from_sub(sub: impl Into<String>) -> Self {
        Self(sub.into())
    }

    /// Borrow the underlying `sub` string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::str::FromStr for UserId {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.to_string()))
    }
}

/// Opaque identifier for a `Project` — the tenant-level production container.
///
/// `ProjectId` is an opaque UUIDv7 value type introduced by the
/// `introduce-season-block-episode-hierarchy` change and renamed from
/// `SeriesId` by issue #591 (ADR-035 D1/S1). The rename is **1:1**: the
/// position, the UUIDv7 values and the tenant boundary are unchanged (ADR-035
/// B1) — only the production-form-specific *word* is gone, so the container no
/// longer claims to be a TV show.
///
/// It remains a seam rather than an aggregate: every hierarchy entity
/// (Season, Block, Episode) references it, but no `Project` aggregate exists
/// yet. The children below it stay `Season`/`Block`/`Episode` until a second
/// production form actually lands (ADR-035 D2/D3).
///
/// **Wire and storage spelling (issues #591 and #599).** The *type* is
/// `#[serde(transparent)]` over `Uuid`, so a field typed `ProjectId` serializes
/// as a bare UUID string. Issue #599 (ADR-035 S1, layer 3) renamed the
/// projection columns and every wire-visible property/query parameter from
/// `series_id` to `project_id`. Persisted *event payloads* deliberately keep the
/// historical key — see the note on [`EventMetadata::project_id`].
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
pub struct ProjectId(pub Uuid);

impl ProjectId {
    /// Create a new UUIDv7 `ProjectId`.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Construct from a raw `Uuid`.
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }
}

impl Default for ProjectId {
    fn default() -> Self {
        Self::new()
    }
}

/// Opaque identifier for a `Season` aggregate.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
pub struct SeasonId(pub Uuid);

impl SeasonId {
    /// Create a new UUIDv7 `SeasonId`.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Construct from a raw `Uuid`.
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }
}

impl Default for SeasonId {
    fn default() -> Self {
        Self::new()
    }
}

/// Opaque identifier for a `Block` aggregate.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
pub struct BlockId(pub Uuid);

impl BlockId {
    /// Create a new UUIDv7 `BlockId`.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Construct from a raw `Uuid`.
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }
}

impl Default for BlockId {
    fn default() -> Self {
        Self::new()
    }
}

/// Opaque identifier for an `Episode` aggregate.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
pub struct EpisodeId(pub Uuid);

impl EpisodeId {
    /// Create a new UUIDv7 `EpisodeId`.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Construct from a raw `Uuid`.
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }
}

impl Default for EpisodeId {
    fn default() -> Self {
        Self::new()
    }
}

/// Opaque identifier for a `CostumeCategory` aggregate.
///
/// A `CostumeCategory` is a season-scoped, user-editable vocabulary of part
/// types (Oberteil, Schuhe, …) used to categorise `CostumeDetail`s. Like the
/// other hierarchy ids it is a UUIDv7 opaque value type that is never decoded
/// inside `core`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
pub struct CostumeCategoryId(pub Uuid);

impl CostumeCategoryId {
    /// Create a new UUIDv7 `CostumeCategoryId`.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Construct from a raw `Uuid`.
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }
}

impl Default for CostumeCategoryId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for CostumeCategoryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Opaque identifier for a `ShootingDay` aggregate.
///
/// A `ShootingDay` is an Episode-scoped scheduling unit (a Drehtag). It is its
/// own event-sourced aggregate, so it gets a dedicated UUIDv7 opaque id that
/// is never decoded inside `core`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
pub struct ShootingDayId(pub Uuid);

impl ShootingDayId {
    /// Create a new UUIDv7 `ShootingDayId`.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Construct from a raw `Uuid`.
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }
}

impl Default for ShootingDayId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for ShootingDayId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::str::FromStr for ShootingDayId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(Uuid::from_str(s)?))
    }
}

/// Opaque identifier for a `SceneShoot` aggregate.
///
/// A `SceneShoot` models the association between a `Scene` and a
/// `ShootingDay`, carrying both planned and actual execution data.
/// Each `(scene_id, shooting_day_id)` pair gets its own stream.
/// Like the other identifiers it is a UUIDv7 opaque value type
/// never decoded inside `core`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
pub struct SceneShootId(pub Uuid);

impl SceneShootId {
    /// Create a new UUIDv7 `SceneShootId`.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Construct from a raw `Uuid`.
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }
}

impl Default for SceneShootId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for SceneShootId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::str::FromStr for SceneShootId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(Uuid::from_str(s)?))
    }
}

/// Opaque identifier for a `Photo` aggregate.
///
/// A `Photo` is an event-sourced aggregate that tracks the lifecycle
/// (upload, normalisation, variant generation, deletion) of a costume
/// photo. Like the other identifiers it is a UUIDv7 opaque value type
/// never decoded inside `core`. The actual bytes are stored in Garage
/// via the `PhotoStorage` port.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
pub struct PhotoId(pub Uuid);

impl PhotoId {
    /// Create a new UUIDv7 `PhotoId`.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Construct from a raw `Uuid`.
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }
}

impl Default for PhotoId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for PhotoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::str::FromStr for PhotoId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(Uuid::from_str(s)?))
    }
}

/// The three image variants stored for each photo.
///
/// `Original` is the re-encoded, upright, EXIF-stripped source image
/// (quality ~95). `Thumb` is a ~200×200 JPEG (quality 80). `Medium` is
/// an ~800×800 JPEG (quality 85). Adding a new variant is additive —
/// only the enum gains a variant and the saga gains a generation step.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
pub enum PhotoVariant {
    /// Re-encoded original, upright, EXIF stripped (quality ~95).
    Original,
    /// ~200×200 JPEG thumbnail (quality 80).
    Thumb,
    /// ~800×800 JPEG medium (quality 85).
    Medium,
}

impl PhotoVariant {
    /// Return the storage-key suffix as a static string.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Thumb => "thumb",
            Self::Medium => "medium",
        }
    }
}

/// The shoot status lifecycle of a `SceneShoot`.
///
/// `Planned` — the scene is planned (Dispo), no execution data yet.
/// `Scheduled` — the scene is scheduled but not yet in progress.
/// `InProgress` — execution has started (`start_dt` or `actual_order` set).
/// `Shot` — the scene shoot is finished (terminal for this pair).
/// `Skipped` — the scene was skipped on this shooting day.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
pub enum SceneShootStatus {
    /// The scene is planned (Dispo), no execution data yet.
    Planned,
    /// The scene is scheduled but not yet in progress.
    Scheduled,
    /// Execution has started (`start_dt` or `actual_order` set).
    InProgress,
    /// The scene shoot is finished (terminal for this pair).
    Shot,
    /// The scene was skipped on this shooting day.
    Skipped,
}

impl SceneShootStatus {
    /// Return a static string representation for use in SQL projection columns.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Planned => "Planned",
            Self::Scheduled => "Scheduled",
            Self::InProgress => "InProgress",
            Self::Shot => "Shot",
            Self::Skipped => "Skipped",
        }
    }
}

/// The generation status of a single photo variant.
///
/// Every variant starts as `Pending` on upload. The thumbnail saga
/// transitions it to `Ready` on success or `Failed` on error.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
pub enum VariantStatus {
    /// Variant generation is in progress (the saga is running).
    Pending,
    /// Variant has been generated and stored successfully.
    Ready,
    /// Variant generation failed; an error message is recorded.
    Failed,
}

/// Aggregate version for optimistic locking.
///
/// The canonical version contract is **1-based**: `AggregateVersion::INITIAL = 1`,
/// and every mutation increments the version by one.
///
/// The SierraDB stream version (0-based) is an infrastructure-internal detail.
/// The translation rule is: `domain_version = stream_version + 1`
/// (and inversely `stream_version = domain_version - 1`) which is performed
/// exclusively inside `crates::infra` at the `*Commands` adapter boundary.
/// `core` does not reference `stream_version`, `ExpectedVersion`, or `CurrentVersion`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(transparent)]
pub struct AggregateVersion(pub u64);

impl AggregateVersion {
    /// Initial version applied on aggregate instantiation.
    pub const INITIAL: Self = Self(1);

    /// Increment the version by one.
    #[must_use]
    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

impl Default for AggregateVersion {
    fn default() -> Self {
        Self::INITIAL
    }
}

/// A validated, lexicographically-sortable key used for ordering entities
/// (e.g. `ShootingDay`s within an `Episode`) without renumbering siblings.
///
/// The key is a non-empty string over a fixed printable-ASCII alphabet
/// (`!`..`~`, i.e. bytes `33..=126`). It carries **no** ordering semantics of
/// its own beyond raw byte/lexicographic order, which matches the SQL
/// `ORDER BY order_key ASC` semantics of the read model. To insert an entity
/// between two existing siblings, use [`LexicalSortKey::midpoint`], which
/// produces a key strictly between the two in exactly one event.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, ToSchema)]
#[serde(try_from = "String")]
pub struct LexicalSortKey(String);

/// Smallest byte value of the fixed printable-ASCII alphabet (`'!'`, `0x21`).
const LEXICAL_MIN_BYTE: u8 = b'!';
/// Largest byte value of the fixed printable-ASCII alphabet (`'~'`, `0x7E`).
const LEXICAL_MAX_BYTE: u8 = b'~';
/// Bounded length to stop pathological key growth under repeated midpoints.
const LEXICAL_MAX_LEN: usize = 64;

/// Validation / generation errors for [`LexicalSortKey`].
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum LexicalSortKeyError {
    /// The key must not be empty.
    #[error("LexicalSortKey must not be empty")]
    Empty,
    /// The key contains a character outside the printable-ASCII alphabet.
    #[error("LexicalSortKey contains a character outside the printable-ASCII alphabet")]
    InvalidChar,
    /// The key exceeds the bounded length.
    #[error("LexicalSortKey exceeds the maximum length of {0}")]
    TooLong(usize),
    /// No key fits strictly between the two bounds (degenerate case;
    /// a compaction pass is required).
    #[error("no LexicalSortKey fits between the given bounds; compaction required")]
    NoRoom,
}

impl LexicalSortKey {
    /// Construct a `LexicalSortKey`, validating the fixed-alphabet / length rules.
    pub fn new(s: impl Into<String>) -> Result<Self, LexicalSortKeyError> {
        let s = s.into();
        if s.is_empty() {
            return Err(LexicalSortKeyError::Empty);
        }
        if s.len() > LEXICAL_MAX_LEN {
            return Err(LexicalSortKeyError::TooLong(LEXICAL_MAX_LEN));
        }
        if !s
            .bytes()
            .all(|b| (LEXICAL_MIN_BYTE..=LEXICAL_MAX_BYTE).contains(&b))
        {
            return Err(LexicalSortKeyError::InvalidChar);
        }
        Ok(Self(s))
    }

    /// Construct a `LexicalSortKey`, panicking on invalid input.
    ///
    /// Intended for `const`-friendly seeds and tests where the literal is known
    /// to be valid.
    #[expect(
        clippy::expect_used,
        reason = "const-time seed construction from a known-valid literal"
    )]
    pub fn from_static(s: &'static str) -> Self {
        Self::new(s).expect("static LexicalSortKey must be valid")
    }

    /// Borrow the validated key string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Produce a key strictly between `a` and `b` (`a < result < b`).
    ///
    /// Uses a fractional-key algorithm over the fixed alphabet:
    /// - If `a` is a prefix of `b`, append the alphabet's minimum character.
    /// - If the differing bytes are adjacent (`b[i] == a[i] + 1`), append the
    ///   alphabet's minimum character to `a`.
    /// - Otherwise (`b[i] - a[i] >= 2`) emit `a[i] + 1` at the differing
    ///   position, which is strictly between the two.
    ///
    /// Returns [`LexicalSortKeyError::NoRoom`] when the candidate does not fit
    /// strictly below `b` (including `b == a + "!"`) or would exceed the
    /// maximum length. The candidate is validated before it is returned.
    #[expect(
        clippy::expect_used,
        reason = "bytes are from the controlled LEXICAL alphabet; char is guaranteed valid"
    )]
    pub fn midpoint(a: &Self, b: &Self) -> Result<Self, LexicalSortKeyError> {
        if a.as_str().is_empty() || b.as_str().is_empty() {
            return Err(LexicalSortKeyError::Empty);
        }
        if a.as_str() >= b.as_str() {
            // No strict ordering → no key can sit strictly between them.
            return Err(LexicalSortKeyError::NoRoom);
        }
        let av = a.as_str().as_bytes();
        let bv = b.as_str().as_bytes();

        // Longest common prefix.
        let mut i = 0;
        while i < av.len() && i < bv.len() && av[i] == bv[i] {
            i += 1;
        }
        let prefix = &a.as_str()[..i];

        let candidate = if i < av.len() && i < bv.len() {
            // Both bounds have a byte at `i`, with `av[i] < bv[i]`.
            let (lo, hi) = (av[i], bv[i]);
            if hi > lo + 1 {
                // Gap of >= 2: a single character strictly between the two.
                let mut c = String::with_capacity(i + 1);
                c.push_str(prefix);
                c.push(char::from_u32(u32::from(lo + 1)).expect("alphabet byte is valid char"));
                c
            } else {
                // Adjacent bytes: append the alphabet minimum to `a`.
                let mut c = a.as_str().to_owned();
                c.push(
                    char::from_u32(u32::from(LEXICAL_MIN_BYTE))
                        .expect("alphabet byte is valid char"),
                );
                c
            }
        } else {
            // `a` is a strict prefix of `b`: extend `a` with the alphabet minimum.
            let mut c = a.as_str().to_owned();
            c.push(
                char::from_u32(u32::from(LEXICAL_MIN_BYTE)).expect("alphabet byte is valid char"),
            );
            c
        };

        let candidate = match Self::new(candidate) {
            Ok(candidate) => candidate,
            Err(LexicalSortKeyError::TooLong(_)) => return Err(LexicalSortKeyError::NoRoom),
            Err(error) => return Err(error),
        };
        if candidate.as_str() >= b.as_str() {
            return Err(LexicalSortKeyError::NoRoom);
        }
        Ok(candidate)
    }
}

impl TryFrom<String> for LexicalSortKey {
    type Error = LexicalSortKeyError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl Serialize for LexicalSortKey {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl std::fmt::Display for LexicalSortKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    // Test code lifts the workspace clippy panics/unwrap lints via
    // `#![cfg_attr(test, allow(...))]` in `crates/core/src/lib.rs`.

    use std::str::FromStr;

    use super::*;

    /// Kills `replace SceneShootId::from_uuid -> Self with Default::default()`:
    /// wrapping a specific UUID must round-trip, not yield a fresh UUIDv7.
    #[test]
    fn scene_shoot_id_from_uuid_wraps_specific_uuid() {
        let id = uuid::Uuid::now_v7();
        assert_eq!(SceneShootId::from_uuid(id).0, id);
    }

    /// Kills `replace Display for SceneShootId` and `FromStr` replacements:
    /// UUID must round-trip through its string form.
    #[test]
    fn scene_shoot_id_display_and_fromstr_roundtrip() {
        let id = SceneShootId::new();
        let s = id.to_string();
        let parsed = SceneShootId::from_str(&s).expect("round-trip parses");
        assert_eq!(parsed.0, id.0);
    }

    /// Kills `replace SceneShootStatus::as_str -> &'static str with ""` / `"xyzzy"`:
    /// each variant must map to its exact, non-empty projection string.
    #[test]
    fn scene_shoot_status_as_str_matches_projection_strings() {
        assert_eq!(SceneShootStatus::Planned.as_str(), "Planned");
        assert_eq!(SceneShootStatus::Scheduled.as_str(), "Scheduled");
        assert_eq!(SceneShootStatus::InProgress.as_str(), "InProgress");
        assert_eq!(SceneShootStatus::Shot.as_str(), "Shot");
        assert_eq!(SceneShootStatus::Skipped.as_str(), "Skipped");
    }
}
