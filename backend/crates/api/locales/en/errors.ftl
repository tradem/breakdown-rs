# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: glm-5.3-flash-flex (neuralwatt)
# Co-authored-by: space-bunny-free (opencode-go)
# Co-authored-by: kimi-k3 (neuralwatt)
# Co-authored-by: omen-alpha (opencode-go)
# Co-authored-by: deepseek-v4-flash (neuralwatt)
# Co-authored-by: deepseek-v4.1-flash (opencode-go)

# Problem-detail messages (ADR-031 D5). One message per registered
# problem code; the key is derived 1:1 from the code
# ({code} -> problem-{code with dashes}). Standard Fluent syntax only
# (Pontoon/Weblate-importable verbatim).

problem-ai-config-already-revoked =
    The AI configuration has already been revoked.

problem-ai-config-empty-model =
    The AI model must not be empty.

problem-ai-config-empty-prompt =
    The AI prompt must not be empty.

problem-ai-config-empty-provider =
    An AI provider must be selected.

problem-ai-config-empty-vault-key =
    The AI vault key reference must not be empty.

problem-ai-config-not-found =
    AI configuration not found.

problem-ai-config-provider-mismatch =
    The AI provider cannot be changed.

problem-ai-config-forbidden =
    Managing AI configuration requires an administrator role.

problem-ai-config-vault-key-forbidden =
    The referenced credential does not belong to you.

problem-ai-config-decision-provider-unsupported =
    This provider does not host decision models.

problem-ai-config-decision-incomplete =
    The decision model configuration is incomplete — provider, model and credential must be set together.

problem-ai-config-decision-model-empty =
    The decision model must not be empty.

problem-ai-config-decision-model-unknown =
    The decision model is not curated for this provider.

problem-ai-config-decision-vault-key-empty =
    The decision model credential reference must not be empty.

problem-ai-config-reasoning-effort-unsupported =
    The selected model does not support this reasoning effort. Choose another level or keep the provider default.

problem-ai-config-vision-incomplete =
    The vision configuration is incomplete — provider, model and credential must be set together (or all three left empty, in which case the import uses the assistant model).

problem-ai-config-vision-provider-unsupported =
    This provider may not receive page images. The image path requires a provider with zero data retention, no training on inputs and EU data residency — saving is refused here so that no paid page call fails later.

problem-ai-config-vision-model-empty =
    The vision model must not be empty.

problem-ai-config-vision-vault-key-empty =
    The vision model credential reference must not be empty.

problem-ai-config-vision-vault-key-mismatch =
    This credential belongs to a different provider. The assistant credential may only be reused for vision when both name the same provider.

problem-ai-config-vision-model-unknown =
    This vision model is not curated for the selected provider. Choose one of the provider's listed models — a text model cannot read page images.

problem-ai-config-extraction-model-out-of-band =
    The model {$model} is measured outside the extraction-quality band: on the reference document it failed the same extraction checks the other measured models pass. Choose a model the catalogue marks as extraction-ready — the import itself is unchanged.

problem-ai-import-disabled =
    AI import is not enabled on this instance.

problem-ai-import-forbidden =
    You are not authorized to use this AI import job.

problem-ai-import-llm-provider-unavailable =
    The AI provider is currently unreachable. This is neither your document nor your configuration — wait for the next retry.

problem-ai-import-provider-quota-exhausted =
    Your AI provider's budget or quota is exhausted. This is not your document — top up the account or switch to another provider in the settings. Automatic retries cannot help here.

problem-ai-import-not-found =
    This AI import job does not exist.

problem-ai-import-job-not-deletable =
    This import is still being processed and cannot be deleted yet. Try again once it has finished.

problem-ai-import-scope-mismatch =
    The declared season does not own this import's active block. Pick the intended season again so the app can switch to its block, then retry.

problem-ai-import-target-missing =
    This import has no target block yet. Choose the block its episodes, scenes and shooting days belong to, then start the import again.

problem-ai-import-target-immutable =
    This import's target is already set and cannot be changed. Start a new import for a different target block.

problem-ai-import-unsupported-media-type =
    This document type is not supported for AI import.

problem-ai-import-apply-blocked =
    The preview still carries unresolved review questions. Confirm them on the apply screen and retry.

problem-ai-import-apply-in-flight =
    An apply is already running for this import. Follow its progress; a second one becomes possible once it ends.

problem-ai-import-apply-missing-mapping =
    A script row has no review decision. Refresh the preview and re-apply.

problem-ai-import-apply-missing-episode-group =
    An episode target no longer matches the preview. Refresh the preview and re-apply.

problem-ai-import-apply-unknown-continuity-candidate =
    A wardrobe suggestion no longer matches the preview. Refresh the preview and re-apply.

problem-ai-import-apply-missing-shooting-day-group =
    A shooting-day group has no review decision. Refresh the preview and re-apply.

problem-ai-import-apply-contradictory-outcome =
    The apply reports itself as unedited but states a non-zero edit distance. Reload the preview and review the decisions again.

problem-ai-import-apply-duplicate-mapping =
    A script row was decided twice. Refresh the preview and re-apply.

problem-ai-import-apply-mapping-count-exceeded =
    The apply decides more script rows than the preview carries. Refresh the preview and re-apply.

problem-ai-import-apply-outfit-decision-count-exceeded =
    The apply decides more outfit rows than the preview carries. Refresh the preview and re-apply.

problem-ai-import-apply-episode-group-count-exceeded =
    The apply decides more episode groups than the preview carries. Refresh the preview and re-apply.

problem-ai-import-apply-duplicate-episode-group =
    An episode group was decided twice. Refresh the preview and re-apply.

problem-ai-import-apply-unknown-episode-group =
    The apply decides an episode group the preview does not carry. Refresh the preview and re-apply.

problem-ai-import-apply-duplicate-create-number =
    Two episode groups create the same episode number. Give each group its own number and try again.

problem-ai-import-apply-unknown-acknowledgement =
    An acknowledged review question is no longer in the preview. Refresh the preview and re-apply.

problem-ai-import-apply-shooting-day-group-count-exceeded =
    The apply decides more shooting-day groups than the preview carries. Refresh the preview and re-apply.

problem-ai-import-apply-duplicate-shooting-day-group =
    A shooting-day group was decided twice. Refresh the preview and re-apply.

problem-ai-import-apply-unknown-shooting-day-group =
    The apply decides a shooting-day group the preview does not carry. Refresh the preview and re-apply.

problem-shooting-day-target-wrapped =
    The target shooting day is already wrapped. A planned day cannot be merged into a finalised day.

problem-shooting-day-episode-mismatch =
    Source and target belong to different episodes. Shooting days can only be merged within one episode.

problem-ai-config-version-mismatch =
    The AI configuration changed elsewhere. Refresh and re-apply your edit.

problem-auth-idp-unavailable =
    The identity provider is currently unavailable.

problem-auth-invalid-active-block =
    The X-Active-Block header is invalid.

problem-auth-missing-active-block =
    The X-Active-Block header is missing.

problem-auth-unauthenticated =
    Authentication required. Please sign in.

problem-block-not-found =
    Block not found.

problem-block-number-already-exists =
    A block with this number already exists for this series.

problem-block-validation =
    The block request is not valid.

problem-character-not-found =
    Character not found.

problem-character-validation =
    The character request is not valid.

problem-concurrency-version-mismatch =
    The data changed in the meantime. Please reload and retry (expected { $expected_version }, current { $current_version }).

problem-costume-category-archived =
    The costume category is archived and can no longer be modified.

problem-costume-category-not-found =
    Costume category not found.

problem-costume-category-season-mismatch =
    The costume category belongs to a season outside the garment's repertoire.

problem-costume-category-validation =
    The costume category request is not valid.

problem-piece-detail-not-found =
    Garment detail not found.

problem-piece-not-found =
    Garment not found.

problem-piece-validation =
    The garment request is not valid.

problem-piece-container-unresolved =
    The garment is not filed into any season repertoire — its owning container cannot be determined. Refetch the wardrobe list and retry.

problem-outfit-not-found =
    Outfit not found.

problem-outfit-validation =
    The outfit request is not valid.

problem-domain-conflict =
    The operation conflicts with the current state.

problem-domain-forbidden =
    You are not allowed to perform this action.

problem-domain-not-found =
    The requested resource was not found.

problem-domain-service-unavailable =
    The service is currently unavailable.

problem-dependency-auth-failed =
    An upstream dependency rejected the configured credentials.

problem-report-renderer-unavailable =
    Report downloads are temporarily unavailable.

problem-domain-validation =
    The request is not valid.

problem-episode-not-found =
    Episode not found.

problem-episode-number-already-exists =
    An episode with this number already exists for this series.

problem-episode-validation =
    The episode request is not valid.

problem-http-bad-json-body =
    The request body is not valid JSON.

problem-http-bad-path-param =
    Invalid path parameter.

problem-http-bad-query-param =
    Invalid or missing query parameter.

problem-http-bad-request =
    Bad request.

problem-http-internal-error =
    Internal server error.

problem-http-payload-too-large =
    The request exceeds the allowed size limit.

problem-http-request-timeout =
    Request processing exceeded the time limit.

problem-http-route-not-found =
    The requested route does not exist.

problem-http-unsupported-media-type =
    Unsupported media type.

problem-membership-already-invited =
    This person already has a pending invitation.

problem-membership-bootstrap-not-allowed =
    Bootstrap is only allowed on an empty block.

problem-membership-missing-actor =
    An authenticated user is required for this operation.

problem-membership-no-pending-invitation =
    There is no pending invitation.

problem-membership-not-active-member =
    You are not an active member of this block.

problem-membership-not-found =
    Membership not found.

problem-membership-validation =
    The membership request is not valid.

problem-photo-already-deleted =
    The photo has already been deleted.

problem-photo-not-found =
    Photo not found.

problem-photo-validation =
    The photo request is not valid.

problem-scene-shoot-already-linked =
    The continuity photo is already linked to this scene shoot.

problem-scene-shoot-already-started =
    The scene shoot has already started.

problem-scene-shoot-not-found =
    Scene shoot not found.

problem-scene-shoot-note-not-found =
    Note not found.

problem-scene-shoot-pair-already-exists =
    A scene shoot already exists for this scene and shooting day.

problem-scene-shoot-planned-order-frozen =
    The planned order is frozen once execution data has been recorded.

problem-scene-shoot-shooting-day-wrapped =
    The shooting day has been wrapped; execution is frozen. Planning remains available.

problem-scene-shoot-terminal-state =
    The scene shoot is in a terminal state.

problem-scene-shoot-validation =
    The scene shoot request is not valid.

problem-scene-already-scheduled =
    The scene is already scheduled on another shooting day (day { $offending_shooting_day_id }).

problem-scene-character-already-assigned =
    The character is already assigned to this scene.

problem-scene-character-not-in-scene =
    The character is not assigned to this scene.

problem-scene-beat-not-found =
    No outfit beat exists for this character at this order.

problem-scene-character-not-found =
    Character not found.

problem-scene-not-found =
    Scene not found.

problem-scene-not-scheduled =
    The scene is not scheduled on this shooting day.

problem-scene-validation =
    The scene request is not valid.

problem-season-not-found =
    Season not found.

problem-season-number-already-exists =
    A season with this number already exists for this series.

problem-season-archived =
    The season is archived and can no longer be changed.

problem-season-validation =
    The season request is not valid.

problem-settings-already-revoked =
    The credentials have already been revoked.

problem-settings-empty-provider =
    The provider must not be empty.

problem-settings-empty-vault-key =
    The vault key reference must not be empty.

problem-settings-not-found =
    Credentials not found.

problem-settings-provider-mismatch =
    The provider cannot change during rotation.

problem-settings-forbidden =
    Managing settings credentials requires an administrator role.

problem-settings-binding-forbidden =
    This credential does not belong to you.

problem-shooting-day-archived =
    The shooting day is archived and can no longer be modified.

problem-shooting-day-duplicate-order-key =
    This order key already exists for the episode.

problem-shooting-day-not-found =
    Shooting day not found.

problem-shooting-day-validation =
    The shooting day request is not valid.
