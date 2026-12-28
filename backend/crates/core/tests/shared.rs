// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: mimo-v2.5 (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    reason = "test binary: unwrap/expect/panic (and stdout/eprintln where listed) are the assertion mechanism, AGENTS.md §3"
)]
use breakdown_core::shared::*;

#[expect(
    dead_code,
    reason = "test-support item: not every test binary in the harness uses it"
)]
fn assert_between(a: &str, mid: &str, b: &str) {
    let ka = LexicalSortKey::new(a).unwrap();
    let kb = LexicalSortKey::new(b).unwrap();
    let kmid = LexicalSortKey::new(mid).unwrap();
    assert!(
        ka < kmid && kmid < kb,
        "expected {a:?} < {mid:?} < {b:?} (got {ka:?} < {kmid:?} < {kb:?})"
    );
}

fn key(s: &str) -> LexicalSortKey {
    LexicalSortKey::new(s).unwrap()
}

#[test]
fn midpoint_returns_exact_expected_keys() {
    // Adjacent bytes (no shared prefix): append the alphabet minimum.
    assert_eq!(
        LexicalSortKey::midpoint(&key("a"), &key("b")),
        Ok(key("a!"))
    );
    // Gap of >= 2 (no shared prefix): emit lo + 1.
    assert_eq!(LexicalSortKey::midpoint(&key("a"), &key("z")), Ok(key("b")));
    // Adjacent bytes with a shared prefix: append the alphabet minimum to `a`.
    assert_eq!(
        LexicalSortKey::midpoint(&key("ab"), &key("ac")),
        Ok(key("ab!"))
    );
    // Gap of >= 2 with a shared prefix: emit prefix + (lo + 1).
    assert_eq!(
        LexicalSortKey::midpoint(&key("ab"), &key("ad")),
        Ok(key("ac"))
    );
    // `a` is a strict prefix of `b`: extend `a` with the alphabet minimum.
    assert_eq!(
        LexicalSortKey::midpoint(&key("a"), &key("aa")),
        Ok(key("a!"))
    );
    assert_eq!(
        LexicalSortKey::midpoint(&key("abc"), &key("abd")),
        Ok(key("abc!"))
    );
    // A prefix pair with no gap between the bound and the appended minimum
    // must be rejected instead of returning the upper bound.
    assert_eq!(
        LexicalSortKey::midpoint(&key("a"), &key("a!")),
        Err(LexicalSortKeyError::NoRoom)
    );
    assert_eq!(
        LexicalSortKey::midpoint(&key("!"), &key("!!")),
        Err(LexicalSortKeyError::NoRoom)
    );
}

#[test]
fn midpoint_maps_length_limit_to_no_room() {
    let a = format!("{}a", "a".repeat(63));
    let b = format!("{}b", "a".repeat(63));
    let a_key = LexicalSortKey::new(a).unwrap();
    let b_key = LexicalSortKey::new(b).unwrap();
    assert_eq!(a_key.as_str().len(), 64);
    assert_eq!(b_key.as_str().len(), 64);
    assert_eq!(
        LexicalSortKey::midpoint(&a_key, &b_key),
        Err(LexicalSortKeyError::NoRoom)
    );
}

#[test]
fn lexical_sort_key_display_roundtrip() {
    // Display must surface the underlying key verbatim (kills the `Display`
    // mutant that returns `Ok(Default::default())` → empty string).
    let k = LexicalSortKey::from_static("a!b");
    assert_eq!(format!("{k}"), "a!b");
    assert_eq!(format!("{}", LexicalSortKey::from_static("z")), "z");
}

#[test]
fn midpoint_rejects_unordered_bounds() {
    let a = LexicalSortKey::new("b").unwrap();
    let b = LexicalSortKey::new("a").unwrap();
    assert_eq!(
        LexicalSortKey::midpoint(&a, &b),
        Err(LexicalSortKeyError::NoRoom)
    );

    // Equal bounds have no room between them.
    let same = LexicalSortKey::new("x").unwrap();
    assert_eq!(
        LexicalSortKey::midpoint(&same, &same),
        Err(LexicalSortKeyError::NoRoom)
    );
}

#[test]
fn lexical_sort_key_rejects_invalid_inputs() {
    // Empty string.
    assert_eq!(LexicalSortKey::new(""), Err(LexicalSortKeyError::Empty));

    // Whitespace is outside the alphabet.
    assert_eq!(
        LexicalSortKey::new("a b"),
        Err(LexicalSortKeyError::InvalidChar)
    );

    // Non-ASCII character.
    assert_eq!(
        LexicalSortKey::new("café"),
        Err(LexicalSortKeyError::InvalidChar)
    );

    // Too long.
    let too_long = "a".repeat(65);
    assert_eq!(
        LexicalSortKey::new(too_long),
        Err(LexicalSortKeyError::TooLong(64))
    );
}

#[test]
fn lexical_sort_key_compares_lexicographically() {
    let a = LexicalSortKey::new("a").unwrap();
    let b = LexicalSortKey::new("b").unwrap();
    let aa = LexicalSortKey::new("aa").unwrap();
    assert!(a < aa);
    assert!(aa < b);
    assert!(a < b);
}

#[test]
fn shooting_day_id_display_and_parse_roundtrip() {
    let id = ShootingDayId::new();
    let s = id.to_string();
    let back: ShootingDayId = s
        .parse()
        .expect("ShootingDayId must parse its Display output");
    assert_eq!(id, back);
    assert_eq!(back.0, id.0);
    // Display is the bare UUID string.
    assert_eq!(s, id.0.to_string());
}

#[test]
fn shooting_day_id_rejects_non_uuid() {
    assert!("not-a-uuid".parse::<ShootingDayId>().is_err());
}

#[test]
fn empty_lexical_sort_key_is_rejected_by_constructor_and_deserialization() {
    assert_eq!(LexicalSortKey::new(""), Err(LexicalSortKeyError::Empty));
    assert!(serde_json::from_str::<LexicalSortKey>("\"\"").is_err());
}

#[test]
fn lexical_sort_key_serde_roundtrips_as_plain_string_and_validates() {
    let key = LexicalSortKey::new("a!").unwrap();
    let json = serde_json::to_string(&key).unwrap();
    assert_eq!(json, "\"a!\"");
    let back: LexicalSortKey = serde_json::from_str(&json).unwrap();
    assert_eq!(back, key);

    assert!(serde_json::from_str::<LexicalSortKey>("\"a b\"").is_err());
    let too_long = format!("\"{}\"", "a".repeat(65));
    assert!(serde_json::from_str::<LexicalSortKey>(&too_long).is_err());
}

#[test]
fn midpoint_exhaustive_over_reduced_alphabet() {
    let alphabet = *b"!\"#";
    let mut level = vec![String::new()];
    let mut keys = Vec::new();
    for _ in 0..4 {
        let mut next = Vec::new();
        for prefix in &level {
            for byte in alphabet {
                let mut key = prefix.clone();
                key.push(char::from(byte));
                next.push(key);
            }
        }
        for key in &next {
            keys.push(LexicalSortKey::new(key.clone()).expect("generated key is valid"));
        }
        level = next;
    }

    for a in &keys {
        for b in &keys {
            if a >= b {
                continue;
            }
            let adjacent_prefix = b.as_str() == format!("{}!", a.as_str());
            match LexicalSortKey::midpoint(a, b) {
                Ok(mid) => {
                    assert!(
                        a < &mid && &mid < b,
                        "midpoint({}, {}) = {} is not strictly between",
                        a.as_str(),
                        b.as_str(),
                        mid.as_str()
                    );
                    assert!(
                        LexicalSortKey::new(mid.as_str()).is_ok(),
                        "midpoint({}, {}) produced invalid key {}",
                        a.as_str(),
                        b.as_str(),
                        mid.as_str()
                    );
                    assert!(
                        !adjacent_prefix,
                        "midpoint({}, {}) must be NoRoom for an adjacent prefix",
                        a.as_str(),
                        b.as_str()
                    );
                }
                Err(error) => assert!(
                    adjacent_prefix && error == LexicalSortKeyError::NoRoom,
                    "unexpected midpoint error for {} < {}: {error:?}",
                    a.as_str(),
                    b.as_str()
                ),
            }
        }
    }
}

#[test]
fn shooting_day_id_from_uuid_preserves_value() {
    let raw = uuid::Uuid::now_v7();
    assert_eq!(ShootingDayId::from_uuid(raw).0, raw);
}

#[test]
fn shooting_day_id_is_uuidv7() {
    let id = ShootingDayId::new();
    assert_ne!(id.0, uuid::Uuid::nil());
}

#[test]
fn initial_is_one() {
    assert_eq!(AggregateVersion::INITIAL.0, 1);
}

#[test]
fn next_increments_by_one() {
    let v0 = AggregateVersion::INITIAL;
    let v1 = v0.next();
    assert_eq!(v1.0, 2);

    let v2 = v1.next();
    assert_eq!(v2.0, 3);
}

#[test]
fn default_is_initial() {
    assert_eq!(AggregateVersion::default(), AggregateVersion::INITIAL);
}

#[test]
fn project_id_is_uuidv7() {
    let id = ProjectId::new();
    assert_ne!(id.0, uuid::Uuid::nil());
}

#[test]
fn season_id_is_uuidv7() {
    let id = SeasonId::new();
    assert_ne!(id.0, uuid::Uuid::nil());
}

#[test]
fn block_id_is_uuidv7() {
    let id = BlockId::new();
    assert_ne!(id.0, uuid::Uuid::nil());
}

#[test]
fn episode_id_is_uuidv7() {
    let id = EpisodeId::new();
    assert_ne!(id.0, uuid::Uuid::nil());
}

#[test]
fn project_id_from_uuid_preserves_value() {
    let raw = uuid::Uuid::now_v7();
    assert_eq!(ProjectId::from_uuid(raw).0, raw);
}

#[test]
fn season_id_from_uuid_preserves_value() {
    let raw = uuid::Uuid::now_v7();
    assert_eq!(SeasonId::from_uuid(raw).0, raw);
}

#[test]
fn block_id_from_uuid_preserves_value() {
    let raw = uuid::Uuid::now_v7();
    assert_eq!(BlockId::from_uuid(raw).0, raw);
}

#[test]
fn user_id_serializes_transparent_like_sub() {
    let id = UserId::from_sub("user_8xK2".to_string());
    let json = serde_json::to_string(&id).unwrap();
    assert_eq!(json, "\"user_8xK2\"");
    // Round-trips back to the same subject (parity with the IdP `sub`).
    let back: UserId = serde_json::from_str(&json).unwrap();
    assert_eq!(back, id);
    assert_eq!(back.as_str(), "user_8xK2");
}

#[test]
fn user_id_preserves_opaque_sub_through_clone() {
    let id = UserId::from_sub("auth0|abc123".to_string());
    let cloned = id.clone();
    assert_eq!(id, cloned);
    assert_eq!(format!("{id}"), "auth0|abc123");
}

#[test]
fn episode_id_from_uuid_preserves_value() {
    let raw = uuid::Uuid::now_v7();
    assert_eq!(EpisodeId::from_uuid(raw).0, raw);
}

#[test]
fn costume_category_id_from_uuid_preserves_value() {
    let raw = uuid::Uuid::now_v7();
    assert_eq!(CostumeCategoryId::from_uuid(raw).0, raw);
}

#[test]
fn costume_category_id_display_roundtrip() {
    let id = CostumeCategoryId::new();
    assert_eq!(format!("{id}"), id.0.to_string());
}

#[test]
fn photo_id_from_uuid_preserves_value() {
    let raw = uuid::Uuid::now_v7();
    assert_eq!(PhotoId::from_uuid(raw).0, raw);
}

#[test]
fn photo_id_display_and_parse_roundtrip() {
    let id = PhotoId::new();
    let s = id.to_string();
    let back: PhotoId = s.parse().expect("PhotoId must parse its Display output");
    assert_eq!(id, back);
    assert_eq!(back.0, id.0);
    assert_eq!(s, id.0.to_string());
}

#[test]
fn photo_id_rejects_non_uuid() {
    assert!("not-a-uuid".parse::<PhotoId>().is_err());
}

#[test]
fn photo_variant_as_str_returns_expected_values() {
    assert_eq!(PhotoVariant::Original.as_str(), "original");
    assert_eq!(PhotoVariant::Thumb.as_str(), "thumb");
    assert_eq!(PhotoVariant::Medium.as_str(), "medium");
}
