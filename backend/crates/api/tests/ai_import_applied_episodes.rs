// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Which episodes did the apply write to — and which one does a REPLAY adopt?
//!
//! Split out of the round-trip harness as two pure functions (issue #1083) for the
//! same reason [`super::projection_floor`] was: the defect they fix is a *harness*
//! defect, and the scenario that covers it end to end needs Docker, a composed
//! backend and ~30 projectors. These two rules are decidable from JSON alone, so
//! they are tested in the fast job instead of only behind
//! `BREAKDOWN_FULL_STACK_TESTS`.
//!
//! The defect: the harness read `applied_episodes.first()` and folded every
//! `create` group of a replay onto that one id. A preview whose headings number TWO
//! episode groups therefore applied its rows into two episodes and read one back —
//! the scene count disagreed with the document and the gate reported the second
//! group's rows as missing. The direction was safe (a false RED, never a false
//! GREEN), which is why it survived until it was ticketed.
//!
//! | Question | Answer | Why it cannot be a single id |
//! |---|---|---|
//! | Which episodes does the read-back read? | [`from_summary`] | a two-group document applies into two, and both hold rows |
//! | Which episode does a replay adopt for a `create` group? | [`adopt`] | each group's OWN number produced one episode, and the client flips them group by group (`adoptCreatedEpisode`, #665) |

use serde_json::Value;

/// One entry of the apply summary's `applied_episodes`
/// (`core::ai::views::AppliedEpisode`), as the wire carries it.
///
/// `number` is `Option` because the summary reports it that way (the entry is
/// derived from the read model, and an episode row the projection does not know yet
/// has no number), and because the fallback entry below carries none on purpose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedEpisode {
    /// The episode the rows landed in.
    pub id: String,
    /// The number the group named, `None` when the summary states none.
    pub number: Option<i64>,
}

/// EVERY episode the apply wrote rows into, in the summary's own order (the route
/// orders by episode number, `NULLS LAST`), or one entry per FALLBACK id when the
/// summary names none.
///
/// `fallbacks` is what the caller expects to be read when the summary is silent:
/// `begin`'s own episode for a first apply, and EVERY episode the previous apply
/// wrote to for a replay. A no-op replay creates nothing, so its
/// `applied_episodes` is empty by design — falling back to an episode nobody wrote
/// to reported "0 of 40 applied scenes" on the eighth live corpus run (#1047), and
/// falling back to only the FIRST of several reported one episode's rows as lost
/// for every other one (CodeRabbit review, PR #1101).
///
/// A fallback entry carries NO number, which is what tells [`adopt`] that it is
/// the summary's absence speaking rather than a group's own target.
#[must_use]
pub fn from_summary(summary: &Value, fallbacks: &[String]) -> Vec<AppliedEpisode> {
    let mut episodes: Vec<AppliedEpisode> = Vec::new();
    for episode in summary
        .get("applied_episodes")
        .and_then(Value::as_array)
        .map_or_default(Vec::as_slice)
    {
        let Some(id) = episode.get("id").and_then(Value::as_str) else {
            continue;
        };
        // Two groups may legally target the SAME existing episode, and a duplicate
        // id would read that episode's rows twice — a union has to be a set.
        if episodes.iter().any(|seen| seen.id == id) {
            continue;
        }
        episodes.push(AppliedEpisode {
            id: id.to_owned(),
            number: episode.get("number").and_then(Value::as_i64),
        });
    }
    if episodes.is_empty() {
        // Every fallback, not just the first: a two-group replay of a document
        // whose no-op summary is silent must read BOTH episodes back
        // (CodeRabbit review, PR #1101). A duplicated id is still one episode.
        for id in fallbacks {
            if episodes.iter().any(|seen| seen.id == *id) {
                continue;
            }
            episodes.push(AppliedEpisode {
                id: id.clone(),
                number: None,
            });
        }
    }
    episodes
}

/// The episode a `create` group must adopt on a replay: the one THAT GROUP'S OWN
/// NUMBER produced.
///
/// `None` for a group that does not create (an `existing` target is the reviewer's
/// own decision and is never rewritten), and `None` for a `create` group whose
/// number produced no episode — re-sending `create(n)` for a group that genuinely
/// created nothing is the honest replay, while inventing an episode for it would
/// apply the rows where the first apply did not.
///
/// The one exception is the summary's FALLBACK entry (no number at all): a no-op
/// replay names no episode, and the episode the caller adopted is the only id there
/// is — the single-group behaviour the harness had before this became per-group.
/// With SEVERAL fallbacks the pairing is unknowable from a silent summary, and the
/// first one is used; it is the only entry for every single-group document, and a
/// multi-group replay's own rows are already placed by their confirmed mappings.
#[must_use]
pub fn adopt<'a>(target: &Value, applied: &'a [AppliedEpisode]) -> Option<&'a str> {
    if target.get("kind").and_then(Value::as_str) != Some("create") {
        return None;
    }
    target
        .get("number")
        .and_then(Value::as_i64)
        .and_then(|number| {
            applied
                .iter()
                .find(|episode| episode.number == Some(number))
        })
        .or_else(|| applied.iter().find(|episode| episode.number.is_none()))
        .map(|episode| episode.id.as_str())
}

#[cfg(test)]
mod tests {
    // No `use super::…` here on purpose: this module is ALSO pulled into the two
    // `harness = false` cucumber targets via `#[path]`, where rustc's unused-import
    // analysis disagrees about whether the `#[cfg(test)]` block is live. Fully
    // qualified paths keep the fast harness testable and the cucumber builds clean
    // (the same reason `ai_import_projection_floor.rs` states).
    use serde_json::json;

    fn two_groups() -> Vec<super::AppliedEpisode> {
        super::from_summary(
            &json!({
                "applied_episodes": [
                    { "id": "ep-8", "number": 8, "name": "Zweite Folge", "applied_count": 1 },
                    { "id": "ep-9", "number": 9, "name": "Dritte Folge", "applied_count": 2 },
                ]
            }),
            &["begin-episode".to_owned()],
        )
    }

    #[test]
    fn every_reported_episode_is_read_back_not_just_the_first() {
        // The regression: `first()` made the second group's rows unreachable.
        assert_eq!(
            two_groups(),
            vec![
                super::AppliedEpisode {
                    id: "ep-8".to_owned(),
                    number: Some(8)
                },
                super::AppliedEpisode {
                    id: "ep-9".to_owned(),
                    number: Some(9)
                },
            ]
        );
    }

    #[test]
    fn a_summary_that_names_no_episode_falls_back_without_a_number() {
        let applied =
            super::from_summary(&json!({ "applied_episodes": [] }), &["adopted".to_owned()]);
        assert_eq!(
            applied,
            vec![super::AppliedEpisode {
                id: "adopted".to_owned(),
                number: None
            }],
            "a no-op replay must read the episode the caller adopted, and mark it as the \
             summary's absence"
        );
    }

    #[test]
    fn a_missing_field_reads_like_an_empty_list() {
        // A summary persisted before the field existed, and an apply that wrote
        // nothing: both name no episode.
        assert_eq!(
            super::from_summary(&json!({}), &["adopted".to_owned()]).len(),
            1
        );
    }

    #[test]
    fn a_duplicated_target_is_read_once() {
        // Two groups pointed at the same existing episode: the union must not read
        // that episode's rows twice.
        let applied = super::from_summary(
            &json!({
                "applied_episodes": [
                    { "id": "ep-7", "number": 7 },
                    { "id": "ep-7", "number": 7 },
                ]
            }),
            &["begin-episode".to_owned()],
        );
        assert_eq!(applied.len(), 1);
    }

    #[test]
    fn each_create_group_adopts_the_episode_its_own_number_produced() {
        let applied = two_groups();
        assert_eq!(
            super::adopt(&json!({ "kind": "create", "number": 8 }), &applied),
            Some("ep-8")
        );
        assert_eq!(
            super::adopt(&json!({ "kind": "create", "number": 9 }), &applied),
            Some("ep-9"),
            "folding the second group onto the first is exactly the defect"
        );
    }

    #[test]
    fn an_existing_target_is_never_rewritten() {
        let applied = two_groups();
        assert_eq!(
            super::adopt(
                &json!({ "kind": "existing", "episode_id": "ep-7" }),
                &applied
            ),
            None
        );
    }

    #[test]
    fn a_create_group_whose_number_produced_nothing_stays_a_create() {
        let applied = two_groups();
        assert_eq!(
            super::adopt(&json!({ "kind": "create", "number": 42 }), &applied),
            None,
            "inventing an episode for it would apply the rows where the first apply did not"
        );
    }

    #[test]
    fn a_no_op_replay_adopts_the_caller_fallback() {
        let applied = super::from_summary(
            &json!({ "applied_episodes": [] }),
            &["adopted-episode".to_owned()],
        );
        assert_eq!(
            super::adopt(&json!({ "kind": "create", "number": 9 }), &applied),
            Some("adopted-episode"),
            "the single-group behaviour must be preserved when the summary names nothing"
        );
    }

    #[test]
    fn every_fallback_is_read_when_the_summary_is_silent() {
        // A two-group replay whose no-op summary names nothing must still read BOTH
        // episodes back; keeping only the first reported one episode's rows as lost
        // (CodeRabbit review, PR #1101).
        let applied = super::from_summary(
            &json!({ "applied_episodes": [] }),
            &["ep-8".to_owned(), "ep-9".to_owned()],
        );
        assert_eq!(
            applied,
            vec![
                super::AppliedEpisode {
                    id: "ep-8".to_owned(),
                    number: None
                },
                super::AppliedEpisode {
                    id: "ep-9".to_owned(),
                    number: None
                },
            ]
        );
        // A repeated id is one episode: the union must not read its rows twice.
        assert_eq!(
            super::from_summary(
                &json!({ "applied_episodes": [] }),
                &["ep-8".to_owned(), "ep-8".to_owned()]
            )
            .len(),
            1
        );
    }
}
