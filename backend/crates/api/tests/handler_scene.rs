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

use api::auth::CurrentUser;
use api::handlers::{CreateSceneRequest, create_scene, get_scene};
use api::problems::Json; // test-only alias for the wrapper extractor (ADR-031)
use api::state::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use breakdown_core::scene::events::{SceneDetails, SceneSource};
use breakdown_core::scene::views::SceneView;
use breakdown_core::shared::{AggregateVersion, EpisodeId};
use jiff::Timestamp;
use uuid::Uuid;

use crate::common;
#[tokio::test]
async fn create_scene_returns_201_with_id_and_version() {
    let state = AppState::new(common::FakePorts::default());
    let req = CreateSceneRequest {
        episode_id: EpisodeId::new(),
        details: SceneDetails::default(),
    };
    let current_user = CurrentUser::dummy("test-user");

    let result = create_scene(State(state), current_user, Json(req)).await;
    let (status, Json(body)) = result.expect("handler should succeed");

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body.version, AggregateVersion::INITIAL);
    assert_eq!(body.id.get_version(), Some(uuid::Version::SortRand));
}

#[tokio::test]
async fn get_scene_returns_view_from_repo() {
    let ports = common::FakePorts::default();
    let scene_id = Uuid::now_v7();
    let view = SceneView {
        scene_score: None,
        synopsis_score: None,
        id: scene_id,
        episode_id: EpisodeId::new(),
        scene_number: None,
        location: None,
        mood: None,
        is_schedule_set: false,
        summary: None,
        script_day: None,
        shooting_day_ids: Vec::new(),
        assigned_characters: Vec::new(),
        outfit_beats: Vec::new(),
        version: AggregateVersion::INITIAL,
        updated_at: Timestamp::now(),
        source: Some(SceneSource::Manual),
    };
    ports
        .scene_repo
        .scenes
        .lock()
        .await
        .insert(scene_id, view.clone());
    let state = AppState::new(ports);

    let result = get_scene(State(state), api::problems::Path(scene_id)).await;
    let (status, Json(body)) = result.expect("handler should succeed");

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.id, scene_id);
}

#[tokio::test]
async fn get_scene_returns_404_when_missing() {
    let state = AppState::new(common::FakePorts::default());

    let result = get_scene(State(state), api::problems::Path(Uuid::now_v7())).await;
    let problem = result.expect_err("handler should fail").into_problem();

    assert_eq!(problem.status, 404);
    assert_eq!(problem.code, "scene.not-found");
    assert!(!problem.detail.is_empty());
}
