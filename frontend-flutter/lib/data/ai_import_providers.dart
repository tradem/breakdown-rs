// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: omen-alpha (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'package:breakdown_api/breakdown_api.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import 'ai_config_repository.dart';
import 'ai_import_handoff_store.dart';
import 'ai_import_repository.dart';
import 'cache/ai_import_jobs_cache_dao.dart';
import 'cache/seasons_cache_providers.dart';

part 'ai_import_providers.g.dart';

/// AI-import **configuration** repository: owns the discovery, credential
/// hand-off, config CRUD and rollback routes (task 1.1).
@riverpod
AiConfigRepository aiConfigRepository(Ref ref) =>
    AiConfigRepository(ref.watch(apiClientProvider));

/// How ONE dispatch's transport is pinned to the account it started for (issue
/// #1014 review, finding 10.2).
///
/// A provider rather than a direct call so the pin is a single named decision
/// that a test can bind to a fake per account: the interceptor resolves the
/// bearer token per REQUEST, so a sign-out/sign-in while a save is in flight
/// would otherwise move its reconciliation read and its rollback DELETEs to the
/// new account.
@Riverpod(keepAlive: true)
AiConfigTransportPin aiConfigTransportPin(Ref ref) => pinAiConfigTransport;

/// AI-import **workflow** repository: owns the raw-body uploads, job
/// status, preview and apply routes plus the Drift job cache (tasks
/// 1.2/1.4).
@riverpod
AiImportRepository aiImportRepository(Ref ref) => AiImportRepository(
  ref.watch(apiClientProvider),
  AiImportJobsCacheDao(ref.watch(cacheDatabaseProvider)),
);

/// The caller's configured AI naming for the About-AI disclosure screen
/// (EU AI Act Art. 50, issue #538): provider + assistant model — NON-secret
/// wire values only (never the vault reference, never prompt texts). `null`
/// when no configuration exists or discovery fails: the disclosure screen
/// renders its honest "unconfigured" state and NEVER invents a name.
///
/// The list contract only guarantees NEWEST-FIRST ordering, so a revoked
/// configuration can head the list while an active one follows. Revoked
/// entries are filtered before the first pick — otherwise the disclosure
/// could name a configuration the caller can no longer use.
@riverpod
Future<AiConfigView?> configuredAiNaming(Ref ref) async {
  final res = await ref.watch(aiConfigRepositoryProvider).listConfigs();
  return res.match((_) => null, (configs) {
    for (final config in configs) {
      if (!config.revoked) return config;
    }
    return null;
  });
}

/// The active configuration's preferred primary cost display metric
/// (issue #675): `energy` switches the compact jobs-list badge and the
/// job-detail primary figure to the energy cost where one exists;
/// anything else (including a failed or absent configuration — the list
/// read is shared with [configuredAiNaming], so no extra call is made)
/// degrades to the `token` default.
@riverpod
CostDisplayPreference aiCostDisplayPreference(Ref ref) =>
    switch (ref.watch(configuredAiNamingProvider)) {
      AsyncData(:final value) =>
        value?.costDisplayPreference ?? CostDisplayPreference.token,
      _ => CostDisplayPreference.token,
    };

/// The AI-import secure-storage hand-off seam (task 1.3 — manual provider,
/// no codegen, so tests override with an in-memory double via
/// `overrideWithValue`; same pattern as `activeBlockStoreProvider`).
final aiImportHandoffStoreProvider = Provider<AiImportHandoffStore>(
  (ref) => AiImportHandoffStore.secure(),
  name: 'aiImportHandoffStore',
);
