// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! WHAT a preview's shooting-day metadata promises, and HOW MANY rows that is.
//!
//! Two questions that look like one, and the difference is a whole test failure
//! (CodeRabbit review, PR #1101):
//!
//! * **Which day REFS the apply request carries** — a document-wide list. The
//!   endpoint wants one `{ day_ref, accepted }` decision per ref the preview
//!   states, and the same `Tag 1` in two episodes is ONE ref, not two.
//! * **How many DAYS the worker then creates** — one per `(episode, day_ref)`.
//!   Days are episode-scoped on purpose: `infra::ai::workers` keys the day draft
//!   `{episode_id}:{day_ref}`, because a script repeats `Tag 1` per episode and
//!   episode 2's scenes must not land on episode 1's day (issue #706).
//!
//! Counting distinct `day_ref` values therefore under-counts a two-episode
//! document by one per repeated ref. That number is the read-back's settle
//! predicate (`expected.days` must EQUAL the days found), so an under-count is
//! not a wrong label — it is a 600 s wait for a count that never arrives.
//!
//! Both live here rather than in the harness so the fast `contract` target tests
//! them without Docker, a composed backend and ~30 projectors (issue #1083).

use serde_json::Value;

/// The `group_key` one preview row states for `field`, or `None` when it states
/// none.
///
/// The key derivation is the wire's, not ours: `core::ai::DraftEpisode::group_key`
/// formats a stated NUMBER as `{number_prefix}{n}` and falls back to the LABEL
/// (`{label_prefix}{text}`, also read off `title`, which is what a heading states).
/// Both refs travel verbatim in the apply request, so the prefixes are not
/// interchangeable and must match the ones `episode_group_decisions` uses
/// (`ep:` / `ep-t:` for episodes, `day:` / `day-l:` for days).
fn group_key(row: &Value, field: &str, number_prefix: &str, label_prefix: &str) -> Option<String> {
    let group = row.get(field).filter(|value| !value.is_null())?;
    group
        .get("number")
        .and_then(Value::as_i64)
        .map(|number| format!("{number_prefix}{number}"))
        .or_else(|| {
            group
                .get("label")
                .or_else(|| group.get("title"))
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .map(|text| format!("{label_prefix}{}", text.trim()))
        })
}

/// The distinct keys `rows` state for `field`, in first-seen order.
fn group_keys(rows: &[Value], field: &str, number_prefix: &str, label_prefix: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for row in rows {
        if let Some(key) = group_key(row, field, number_prefix, label_prefix)
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }
    keys
}

/// The day REFS the apply request must decide, in the preview's own order.
#[must_use]
pub fn day_refs(rows: &[Value]) -> Vec<String> {
    group_keys(rows, "shooting_day", "day:", "day-l:")
}

/// How many shooting days the apply will CREATE.
///
/// One per distinct `(resolved episode, day_ref)` pair — the RESOLVED episode, not
/// the group ref: a row with no episode metadata and a row in a group that names the
/// number the run already created (`bootstrap_number`) both land in the SAME episode,
/// so they share one scope and one day (CodeRabbit review, PR #1101 — counting their
/// refs apart over-counted by one and the settle predicate then waited for a day that
/// never comes). `core::ai::preview` plans both
/// `PlannedEpisode::Existing(episode_id)`, and `episode_group_decisions` answers
/// `existing` for exactly the bootstrap number.
///
/// A group that CREATES an episode gets a scope of its own, identified by its ref.
/// A `title`-only group never reaches an apply (`Harness::begin` refuses an
/// unresolved group), and it keeps its own ref here rather than silently joining the
/// request's episode.
///
/// A document with no episode metadata is unaffected: every row shares one scope,
/// so the answer stays the number of distinct day refs.
#[must_use]
pub fn expected_days(rows: &[Value], fallback_episode: &str, bootstrap_number: i64) -> usize {
    let mut keys: Vec<String> = Vec::new();
    for row in rows {
        let Some(day) = group_key(row, "shooting_day", "day:", "day-l:") else {
            continue;
        };
        let episode = resolved_scope(row, fallback_episode, bootstrap_number);
        let key = format!("{episode}/{day}");
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.len()
}

/// The episode a row's scenes land in, as the scope one day is keyed by — the same
/// identity `infra::ai::workers` formats into `{episode_id}:{day_ref}`.
fn resolved_scope(row: &Value, fallback_episode: &str, bootstrap_number: i64) -> String {
    if row.get("episode").is_none_or(Value::is_null)
        || row.get("episode").and_then(|episode| episode.get("number"))
            == Some(&Value::from(bootstrap_number))
    {
        return fallback_episode.to_owned();
    }
    group_key(row, "episode", "ep:", "ep-t:").unwrap_or_else(|| fallback_episode.to_owned())
}

#[cfg(test)]
mod tests {
    // `#[path]` includes this file in more than one test target, so the importing
    // modules do not share a namespace — the parent path keeps one spelling.
    use serde_json::{Value, json};

    /// One preview row, as the extraction double states it.
    fn row(episode: &Value, day: &Value) -> Value {
        json!({ "draft_ref": "0. I/T - Klinikum", "episode": episode, "shooting_day": day })
    }

    #[test]
    fn one_episode_counts_distinct_day_refs() {
        let rows = vec![
            row(&Value::Null, &json!({ "number": 1 })),
            row(&Value::Null, &json!({ "number": 1 })),
            row(&Value::Null, &json!({ "number": 2 })),
        ];
        assert_eq!(super::day_refs(&rows), vec!["day:1", "day:2"]);
        assert_eq!(super::expected_days(&rows, "begin-episode", 7), 2);
    }

    #[test]
    fn a_day_ref_repeated_per_episode_is_one_day_per_episode() {
        // The finding this module exists for: the same `Tag 1` in two episodes is
        // ONE request decision but TWO days, and the pre-fix count (distinct day
        // refs) said one.
        let rows = vec![
            row(&json!({ "number": 8 }), &json!({ "number": 1 })),
            row(&json!({ "number": 9 }), &json!({ "number": 1 })),
        ];
        assert_eq!(super::day_refs(&rows), vec!["day:1"]);
        assert_eq!(
            super::expected_days(&rows, "begin-episode", 7),
            2,
            "the request carries one decision, the apply creates one day per episode"
        );
    }

    #[test]
    fn a_two_day_two_episode_document_counts_every_pair() {
        let rows = vec![
            row(&json!({ "number": 8 }), &json!({ "number": 1 })),
            row(&json!({ "number": 8 }), &json!({ "number": 2 })),
            row(&json!({ "number": 9 }), &json!({ "number": 1 })),
        ];
        assert_eq!(super::expected_days(&rows, "begin-episode", 7), 3);
    }

    #[test]
    fn a_bootstrap_numbered_group_shares_the_request_episode_scope() {
        // One row states no episode, the other names the number the run already
        // created: both land in the SAME episode (`episode_group_decisions` answers
        // `existing` for exactly that number and `core::ai::preview` plans both as
        // `PlannedEpisode::Existing(episode_id)`), so a shared `day_ref` is ONE day,
        // not two. Counting the two group refs apart over-counted by one, and the
        // settle predicate then waited 600 s for a day that never comes (CodeRabbit
        // review, PR #1101).
        let rows = vec![
            row(&Value::Null, &json!({ "number": 1 })),
            row(&json!({ "number": 7 }), &json!({ "number": 1 })),
        ];
        assert_eq!(super::day_refs(&rows), vec!["day:1"]);
        assert_eq!(super::expected_days(&rows, "begin-episode", 7), 1);
        // …and the same rows against a DIFFERENT bootstrap number are a create group
        // plus the request's own episode, i.e. two days. The rule is the RESOLVED
        // episode, not "this row has a number".
        assert_eq!(super::expected_days(&rows, "begin-episode", 6), 2);
    }

    #[test]
    fn rows_without_episode_metadata_share_the_request_episode() {
        // `core::ai::preview` plans them as `PlannedEpisode::Existing(request
        // episode)`, so they are ONE scope even though the fallback is an id.
        let rows = vec![
            row(&Value::Null, &json!({ "label": "Tag 1" })),
            row(
                &json!({ "title": "Zweite Folge" }),
                &json!({ "label": "Tag 1" }),
            ),
            row(
                &json!({ "title": "Zweite Folge" }),
                &json!({ "label": "Tag 2" }),
            ),
        ];
        assert_eq!(super::day_refs(&rows), vec!["day-l:Tag 1", "day-l:Tag 2"]);
        assert_eq!(super::expected_days(&rows, "begin-episode", 7), 3);
    }

    #[test]
    fn a_row_without_day_metadata_promises_no_day() {
        let rows = vec![
            row(&json!({ "number": 8 }), &Value::Null),
            row(&json!({ "number": 8 }), &json!({ "number": 1 })),
            row(&json!({}), &json!({ "label": "   " })),
        ];
        assert_eq!(super::day_refs(&rows), vec!["day:1"]);
        assert_eq!(super::expected_days(&rows, "begin-episode", 7), 1);
    }
}
