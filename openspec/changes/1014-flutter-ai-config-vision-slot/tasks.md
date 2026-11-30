<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# Tasks — 1014 (Flutter AI-configuration vision slot)

## 1. Part A — honest copy + disclosure

- [x] 1.1 ARB (de + en, parity): rename `aiConfigImageModelLabel` /
      `aiConfigImageSuffix` to the *generation* wording; add
      `aiConfigImageGenerationHint`, `aiConfigAssistantVisionHint`,
      `aiConfigVisionMissingHint`.
- [x] 1.2 `_ModelPickers`: the assistant-vision hint under the assistant picker,
      the generation hint under the image picker, and the `supports_vision`
      capability marker on assistant model rows (hint only).
- [x] 1.3 `_ConfiguredForm` summary line: generation suffix + the new vision
      suffix `aiConfigVisionSuffix`.
- [x] 1.4 `AiVisionModelWarning` in `naming_line.dart` + render it on the
      SUBMIT screen, gated on `DocumentKind.schedule` AND a known
      `AiScheduleSource.pdf` (issue #1014 review: a CSV schedule sends text, so
      the page-image claim would be false; the preview cannot tell them apart —
      `AiImportPreviewResponse` carries `document_kind` only — and is silent).
- [x] 1.5 ARB keys for the warning (title / body / action).

## 2. Part B — the fourth slot

- [x] 2.1 `AiConfigRepository.listVisionModels` (`list_ai_vision_models`).
- [x] 2.2 `aiVisionProviderModels` provider (`@riverpod`), watched by the
      controller only once a vision provider is picked.
- [x] 2.3 Hand-off store: `vision:` credential namespace
      (`visionCredentialKey`, `visionCredentialFor`, `rememberVisionCredential`).
- [x] 2.4 `AiConfigScreenState`: `selectedVisionProviderKey`,
      `selectedVisionModelId`, `useSameVisionKey`, `visionZdrAttested`,
      `visionModels`; `copyWith`; `hasUnsavedChanges`;
      `storedVisionUsesSameKey`.
- [x] 2.5 `AiConfigDraftData`: vision drafts + touched flags; `mutate` copy;
      `reset`.
- [x] 2.6 `AiConfigController`: seed from the stored view, `selectVisionProvider`,
      `selectVisionModel`, `setUseSameVisionKey`, `setVisionZdrAttested`;
      provider change resets the model + the ZDR draft.
- [x] 2.7 `create()` / `edit()`: resolve the vision triple (fallback /
      same-key / remembered / newly bound), refuse a missing key with
      `ai_config.vision_key_missing`, send the vision fields (the stored-triple
      guard becomes the editor's own values).
- [x] 2.8 `_VisionSection` + `_VisionModelPicker` + `_VisionKeyField` +
      the vision ZDR switch; wired into `_ConfiguredForm` and `_FirstRunForm`,
      with a `_visionKeyController` in both forms.
- [x] 2.9 `aiConfigErrorCopy`: arms for the six `ai-config.vision-*` codes and
      `ai_config.vision_key_missing`; extend the server-code list in the
      contract test.

## 3. Tests

- [x] 3.1 `test/features/ai_import/vision_model_warning_test.dart` — mirrors
      `decision_model_warning_test.dart` (renders / configured slot / unconfigured
      account / pending / failed / non-schedule job / action callback).
- [x] 3.2 `ai_config_screen_test.dart` — vision section group: stored triple
      seeding, fallback pick round-trip (clear), touched-flag isolation,
      empty vision catalogue (never the assistant list), pending/failed
      catalogue states, same-key derivation + hidden key field, distinct-provider
      key field + remembered key, ZDR draft + reset on provider change, the
      `ai-config.vision-provider-unsupported` narrative.
- [x] 3.3 Goldens: regenerate the AI-config screen goldens (configured +
      first run, de template locale).

## 4. Docs

- [x] 4.1 `docs/design/screens/ai-config.md`: vision section wireframe,
      components, states, and the two documented deviations.
- [x] 4.2 `docs/design/glossary.md`: the vision/generation terminology.
- [x] 4.3 `docs/design/screens/ai-import-jobs.md` (preview surface): the
      disclosure widget.

## 5. Validation

- [x] 5.1 `dart format --set-exit-if-changed .`
- [x] 5.2 `flutter analyze`
- [x] 5.3 `flutter test`
- [x] 5.4 `flutter gen-l10n` + ARB parity + generated drift
- [x] 5.5 `flutter test tool/breakdown_lints_runner` (custom lints)
- [x] 5.6 `scripts/add-spdx-headers.sh --check`
- [x] 5.7 Client-regen drift: no diff (no wire change, no `CLIENT_VERSION` bump)
- [x] 5.8 `flutter pubspec.yaml` 0.5.0-alpha.3+158 → 0.5.0-alpha.4+159
