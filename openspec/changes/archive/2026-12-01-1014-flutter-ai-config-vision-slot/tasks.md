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

## 6. Foundation refactor (PR #1020 review debt)

> **§6.11 — acknowledged, not yet acted on.** The fresh review of the refactored
> code produced a batch of findings about the NEW TESTS being weaker than they
> look (a row that can pass without reaching the branch it names, an assertion
> that also accepts the case it means to exclude, a fake whose two backends issue
> the same ids). Those are valid and are listed here so the residual test-debt is
> visible instead of implied. The code findings in that batch were fixed in
> `3a652a91`/`87633c48`; the test-strength ones are the remainder.

The vision slot's review rounds (7 rounds, 59 findings, ~22 distinct root
causes) showed the AI-config screen was carrying an **implicit credential
identity**: a ZDR attestation belongs to exactly one provider ACCOUNT, and that
relationship was a string convention (`<provider>|<vault_key_id>` plus two
marker constants) re-derived at ~21 call sites across six stores. This section
pays that debt down BEFORE the remaining review findings, so a fix cannot
recreate the class it is meant to close. No wire, layout, l10n, golden or doc
change — Phase 1 is a pure refactor with every test green at each step.

- [x] 6.1 `AiConfigAccount` — the credential identity as a value
      (`provider`, optional `vault_key_id`, `source`), with
      `isUnsaved`, `describesSameCredential`, `satisfiedBy(credential:, slot:,
      createdByThisDispatch:)` and a `debugId` that exists for logs and test
      failure messages only. Equality is `(provider, vault_key_id)` once a key is
      ISSUED — stored and retained are two routes to ONE account, so a draft given
      through one keeps applying when a save makes the other able to answer — and
      `(provider, slot)` while the key is only typed.
- [x] 6.2 Every identity derivation moved onto it:
      `kUnsavedExtractionKeyMarker` / `kUnsavedVisionKeyMarker`,
      `_credentialIdentityOf`, `_selectionCredentialIdentity`,
      `_visionSelectionCredentialIdentity` and `storedVisionCredentialIdentityOf`
      are gone. `build` and every draft-recording mutator now share ONE pair of
      derivations (`extractionAccountOf`, `visionAccountOf`), so a draft can no
      longer describe a different account than the next render derives.
      `AiConfigScreenState.visionZdrAttestedCredential`, the drafts'
      `zdrCredential` / `visionZdrCredential`, the settle/rebind/fail-closed
      parameters and the unresolved record are typed by it; the record carries
      the extraction and vision provider ENUMS, because a Re-check runs after the
      creating controller may be gone and an account is typed by the enum.
- [x] 6.3 ONE owner for the ambiguous-create recovery: `AiConfigRecoveryGuard`
      and `aiConfigRecoveryGuardProvider` are deleted. The keep-alive form
      notifier owns `AiConfigRecoveryState` (in-flight flags PER scope, the
      completed-cleanup marker, the acknowledged aggregate version, the save
      token) — as a plain field, deliberately outside its watched `state`,
      because a watched mutation rebuilds every listener and a rebuild drops an
      ephemeral `commandError`. `unresolvedScopeKeyOf` / `unresolvedRecordKeyOf`
      / `unresolvedForScope` are replaced by `AiConfigKey = ({accountSub,
      apiBase, settingsId})` and `unresolvedRecordFor`. The save-dispatch token
      is minted by the keep-alive notifier, so two controller instances can no
      longer mint the same one.
- [x] 6.4 Test strategy: the account derivations are driven as a state matrix
      (`ai_config_account_test.dart`), and `ai_config_regression_catalog_test.dart`
      asserts that the 22 tests pinning the review findings still EXIST — one of
      them was silently deleted by a bad patch while the suite stayed green.
      It also asserts the dead identity vocabulary never returns.
- [x] 6.5 `AiConfigDispatch` — one object per save dispatch, captured before the
      first suspension and completed once the save knows which credentials it
      created (`capture` → `resolved`, the second phase COPYING the first so it
      cannot re-read anything). `_reconcileFreshCreate` lost its ~15 named
      parameters, and the create path no longer keeps parallel
      `dispatchRepo` / `dispatchAccountSub` locals. The controller is down to ONE
      instance field, documented and deliberate: `_rememberedFallbackRun`, whose
      per-instance semantics a #1014 review round established (a keep-alive guard
      would leave a reopened screen unable to retry the fallback).
- [x] 6.6 `4741075089` — the Clean up deletes through ONE transport: it read
      `ref` for each of its three DELETEs after two suspensions, which throws on
      a disposed controller and can aim a DELETE at a backend the client switched
      to.
- [x] 6.7 `4741075053` — a page-image credential another ACTIVE configuration
      still references is never destroyed by a clean-up, and the check fails
      CLOSED: an unreadable list is not evidence that nothing references it.
- [x] 6.8 `4741075131` — `_SecretKeyField._previous` no longer survives the
      picker's programmatic clear, so a key pasted into the emptied field is a
      FIRST entry and does not fail-close the attestation just given.
- [x] 6.9 Constrained-state coverage: `ai_config_state_machine_test.dart` drives
      the controller against a gated fake server (projection lag, one server per
      backend behind a repository family) across nine matrix rows, asserting the
      invariants over the server's own request log rather than the
      implementation. Those rows also found a real post-dispose `ref` use in the
      recovery path, now fixed.
- [x] 6.10a **Account pinning across the save dispatch** (was deferred, closed by
      `6.11.2`). The dispatch captured its transport, but the transport resolved
      the OAuth token per HTTPS request (`AuthTokenInterceptor.onRequest`), so a
      session change between the config POST and the reconciliation could list
      ANOTHER account's configurations, read "not committed" and roll the
      credentials back in that account.
- [x] 6.10 The remaining review findings, re-validated against the model above:
      `4741075011`, `4741075025`, `4741075041`, `4741075075`, `4741075106`,
      `4741075121`, `4741075145` all have a named regression test that the
      catalog (`ai_config_regression_catalog_test.dart`) now pins. What is left
      is the PR bookkeeping: one threaded reply per finding on #1020, each either
      `Fixed:` (with the commit) or `Not applicable: made impossible by the
      account/state model`.
      **Closed:** all ten findings of that review round
      (`4741075011/25/41/53/75/89/106/121/131/145`) carry a threaded `tradem`
      reply on #1020 (`Fixed:` / `Not applicable:`), and the one reply that said
      `Deferred:` (the decision credential a later configuration reuses) is
      closed by §6.11 / PR #1021 — tasks `10.1a`–`10.1e`.

Validation after 6.1–6.9: `dart format --set-exit-if-changed` clean,
`flutter analyze` 0 errors / 0 warnings, `flutter test test/features/ai_import
test/features/auth` = 878 green (was 835), and the four dead symbols
(`kUnsavedVisionKeyMarker`, `kUnsavedExtractionKeyMarker`,
`aiConfigRecoveryGuardProvider`, `unresolvedScopeKeyOf` /
`unresolvedRecordKeyOf`) return 0 hits under `lib/` — asserted by the catalog,
not by hand.

## 6.11 The remaining review findings (issue #1014 §10)

PR #1020 shipped Parts A and B plus the foundation refactor. This section closes
the three blocks the issue still lists; nothing here re-implements anything from
§1–§6.

### 10.1 The reference check is not symmetric — every DELETE asks first

- [x] 10.1a `_billedVaultKeys(transport)` reads the read model ONCE and
      `_configBills` / `_billedSlots` match all three slots
      (`vault_key_id`, `vision_vault_key_id`, `decision_vault_key_id`).
      `_visionCredentialInUse` (page-image only) is gone; the symmetric predicate
      is `_mayDelete(billed, vaultKeyId)`.
- [x] 10.1b Every DELETE is preceded by it: the extraction delete in
      `_cleanupCredentials`, the decision delete there, and the extraction /
      decision deletes in the `ConfigNotCommitted` branch of
      `_reconcileFreshCreate` (the page-image delete already asked).
- [x] 10.1c Fail-closed direction kept: an UNREADABLE list keeps the credential
      AND the record — never "delete". A credential deliberately kept counts as
      surviving, so the record with the action that can still destroy it stays.
- [x] 10.1d Fixtures that encoded the narrower rule updated
      (`ai_config_screen_test.dart`, the `4741075053` rows): distinct vault keys
      per credential via `settingsVaultKeyIdScript`, and the unreadable-list row
      now asserts that NOTHING is deleted.
- [x] 10.1e Tests: a Clean up and a Re-check each leave a DECISION credential
      alone while another active configuration bills it, and destroy it once
      nothing does (`ai_config_state_machine_test.dart`, rows 8 and 9).

### 10.2 The account is not pinned across a dispatch

- [x] 10.2a `AuthTokenInterceptor.pinned(token)` — a fixed bearer that NEVER
      falls back to the store (a dev-auth dispatch with no token must not send
      the account that signed in later), same https-only rule.
- [x] 10.2b `pinnedBearerDio(base, accessToken)` clones the transport: same
      `BaseOptions`, same pinned-CA adapter (ADR-024), every non-credential
      interceptor kept, the store-backed credential interceptor replaced.
- [x] 10.2c `AiConfigAccountPin` + `AiConfigTransportPin` +
      `pinAiConfigTransport` (`data/ai_config_repository.dart`, plus
      `AiConfigRepository.pinned`), exposed as `aiConfigTransportPinProvider` so
      the pin is one named decision a test can bind to a fake per account.
- [x] 10.2d The controller captures account + token together (`_sessionNow()`,
      one synchronous read) and pins: `create()` (hand-offs, POST, reconciliation,
      every rollback DELETE), `recheckUnresolved()` and `_cleanupCredentials` via
      `_pinnedTransportFor(record.accountSub)`, which answers `null` when this
      session no longer holds the record's account — "no pin" means "no request".
- [x] 10.2e Tests: two fake servers with DISTINCT accounts. A sign-out/sign-in
      during the POST, during the credential hand-off read and during the
      reconciliation each leaves the record recoverable, deletes nothing in the
      wrong account, and pins the account and token captured at dispatch
      (asserted against the recorded pins and against the other account's own
      request log). Verified to fail with the pin removed.
- [x] 10.2f Transport-level tests (`auth_token_interceptor_test.dart`): the
      pinned token survives a store change, a pinned `null` never falls back, and
      the UNPINNED transport still follows the store (so the row cannot pass
      vacuously).

### 10.3 Test-strength debt

- [x] 10.3a Matrix rows assert the branch was REACHED (list / create / DELETE
      counters as deltas), not only the end state.
- [x] 10.3b `getConfigCalls`-style counters are scoped to the stage they
      describe. That exposed a REAL weakness: the "reopened screen" row re-listened
      in the same event-loop turn, so the auto-dispose controller was never
      rebuilt and its one-shot fallback guard suppressed the read the row claimed
      to test. The reopen now lets the disposal happen first.
- [x] 10.3c The fake's servers issue distinct settings ids and vault keys per
      (backend, ACCOUNT) — asserted by an intersection check across two backends.
- [x] 10.3d The "no reset happened" row also exercises the inverse case
      (`replacedText: false`, a first entry into an empty field).
- [x] 10.3e `sign_out_test.dart` asserts the surviving record's
      settings id / account / backend / vault key identity, not `isNotEmpty`.
- [x] 10.3f Harness rows no longer derive the expected attestation account from
      `state.zdrAttestedCredential`: the ROW names the account
      (`_Attestation.typedVision/typedExtraction/issued`), and the product's own
      claim is asserted separately, never fed to the invariant.

### 10.4 Validation

- [x] 10.4a `dart format --set-exit-if-changed` (lib, test, integration_test)
- [x] 10.4b `flutter analyze` — 0 errors / 0 warnings (2 pre-existing info
      diagnostics in generated `lib/l10n/generated/**`)
- [x] 10.4c `flutter test` — 2736 green (baseline 888 in `test/features/ai_import`
      + `test/features/auth`; now 909 there)
- [x] 10.4d `breakdown_lints_runner`: no violations
- [x] 10.4e `scripts/add-spdx-headers.sh --check`: clean for every touched file
      (the 10 offenders it reports are untracked, pre-existing `.pi/skills` /
      `.pi/prompts` files, untouched by this change)
- [x] 10.4f Client drift: no `backend/openapi.yaml` change, no `vendor/`
      regeneration, no `CLIENT_VERSION` bump. `build_runner` regenerated
      `ai_import_providers.g.dart` (the new provider) and refreshed
      `ai_config_controller.g.dart`, whose committed doc-comment copy had already
      drifted from the source in #1020.
