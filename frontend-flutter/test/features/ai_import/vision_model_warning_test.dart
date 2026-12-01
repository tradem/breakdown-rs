// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

// Tier-2 widget tests for the "no vision model configured" disclosure of the
// AI-import path (issue #1014): the warning renders ONLY for a PDF SCHEDULE
// import whose configuration has no vision slot, states the two factual
// consequences, offers the way into the AI configuration, and stays silent for a
// configured vision slot, an unconfigured account, a pending discovery, a FAILED
// discovery (a failed read is not the fact "unset"), a document kind that is not
// a schedule (a Drehbuch import sends no page images), a schedule that is not a
// PDF (a CSV schedule travels as text — issue #1014 review), and an UNKNOWN
// source (a caller that cannot tell must not claim pages).

import 'dart:async';

import 'package:breakdown_api/breakdown_api.dart';
import 'package:built_collection/built_collection.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:frontend_flutter/data/ai_import_providers.dart';
import 'package:frontend_flutter/data/ai_import_repository.dart';
import 'package:frontend_flutter/features/ai_import/naming_line.dart';
import 'package:frontend_flutter/l10n/app_localizations_delegates.dart';
import 'package:frontend_flutter/l10n/generated/app_localizations.dart';

AiConfigView _config({
  LlmProvider? visionProvider,
  String? visionModel,
  String? visionVaultKeyId,
}) => AiConfigView(
  (b) => b
    ..id = 'config-1'
    ..userId = 'dev-user'
    ..assistantModel = 'assistant-model-1'
    ..provider = LlmProvider.openai
    ..vaultKeyId = 'vk-1'
    ..prompts.replace(BuiltMap<String, String>())
    ..promptKinds.replace(BuiltList<DocumentKind>())
    ..revoked = false
    ..version = 1
    // The additive Vision slot (issue #1013): all three null = the assistant
    // fallback, i.e. exactly the pre-slot contract.
    ..visionProvider = visionProvider
    ..visionModel = visionModel
    ..visionVaultKeyId = visionVaultKeyId,
);

Future<void> pumpWarning(
  WidgetTester tester,
  ProviderContainer container, {
  DocumentKind? documentKind = DocumentKind.schedule,
  AiScheduleSource? scheduleSource = AiScheduleSource.pdf,
  VoidCallback? onConfigure,

  /// Pins the rendered locale. Omitted, no delegate is installed and the test
  /// binding's `en_US` default applies (the language the assertions above use).
  /// Pass `Locale('de')` for the TEMPLATE locale — the delivery language, whose
  /// labels are the longest ones the layout has to survive.
  Locale? locale,
  ThemeMode mode = ThemeMode.light,
}) async {
  addTearDown(container.dispose);
  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: ThemeData.light(),
        darkTheme: ThemeData.dark(),
        themeMode: mode,
        locale: locale,
        localizationsDelegates: locale == null
            ? null
            : appLocalizationsDelegates,
        supportedLocales: locale == null
            ? const [Locale('en')]
            : AppLocalizations.supportedLocales,
        home: Scaffold(
          body: AiVisionModelWarning(
            documentKind: documentKind,
            scheduleSource: scheduleSource,
            onConfigure: onConfigure,
          ),
        ),
      ),
    ),
  );
  await tester.pump();
}

ProviderContainer _container(FutureOr<AiConfigView?> Function() discovery) =>
    ProviderContainer(
      overrides: [
        configuredAiNamingProvider.overrideWith(
          (ref) => Future<AiConfigView?>.value(discovery()),
        ),
      ],
    );

void main() {
  testWidgets('a schedule job WITHOUT a vision slot: the warning names the two '
      'page-image consequences and the way into the configuration', (
    tester,
  ) async {
    await pumpWarning(tester, _container(() => _config()));

    expect(
      tester
          .widget<Text>(
            find.byKey(const Key('ai-preview-vision-model-warning-title')),
          )
          .data,
      'Schedule import without a dedicated vision model',
    );
    final body = tester
        .widget<Text>(
          find.byKey(const Key('ai-preview-vision-model-warning-body')),
        )
        .data;
    // Exactly the two facts: the images go to the assistant model, and a model
    // without image understanding fails on the FIRST page. No speculation about
    // quality, and no claim that the import is blocked.
    expect(body, contains('page images go to the assistant model'));
    expect(body, contains('fails on the first page'));
    expect(body, contains('dedicated vision model'));
  });

  testWidgets('the action opens the AI configuration (callback seam)', (
    tester,
  ) async {
    var configured = 0;
    await pumpWarning(
      tester,
      _container(() => _config()),
      onConfigure: () => configured++,
    );

    await tester.tap(
      find.byKey(const Key('ai-preview-vision-model-warning-action')),
    );
    await tester.pump();
    expect(configured, 1);
  });

  testWidgets('a configured vision slot renders NOTHING — the slot is what the '
      'warning asks for', (tester) async {
    await pumpWarning(
      tester,
      _container(
        () => _config(
          visionProvider: LlmProvider.ovhcloud,
          visionModel: 'qwen3-vl-30b-a3b',
          visionVaultKeyId: 'vk-vision',
        ),
      ),
    );

    expect(
      find.byKey(const Key('ai-preview-vision-model-warning-title')),
      findsNothing,
    );
  });

  testWidgets('a vision provider without a model still counts as unset (all '
      'three fields belong together)', (tester) async {
    await pumpWarning(
      tester,
      _container(() => _config(visionProvider: LlmProvider.ovhcloud)),
    );

    expect(
      find.byKey(const Key('ai-preview-vision-model-warning-title')),
      findsOneWidget,
    );
  });

  testWidgets('an UNCONFIGURED account: nothing to warn about — the naming '
      'card states the missing configuration', (tester) async {
    await pumpWarning(tester, _container(() => null));

    expect(
      find.byKey(const Key('ai-preview-vision-model-warning-title')),
      findsNothing,
    );
  });

  testWidgets('a PENDING discovery renders nothing (never a premature claim)', (
    tester,
  ) async {
    final container = ProviderContainer(
      overrides: [
        configuredAiNamingProvider.overrideWith((ref) {
          final Completer<AiConfigView?> never = Completer<AiConfigView?>();
          return never.future;
        }),
      ],
    );
    await pumpWarning(tester, container);

    expect(
      find.byKey(const Key('ai-preview-vision-model-warning-title')),
      findsNothing,
    );
  });

  testWidgets('a FAILED discovery renders nothing: a failed read is not the '
      'fact "no vision model is set"', (tester) async {
    final container = ProviderContainer(
      overrides: [
        configuredAiNamingProvider.overrideWith((ref) {
          final Future<AiConfigView?> failed = Future.error(
            StateError('discovery down'),
          );
          return failed;
        }),
      ],
    );
    await pumpWarning(tester, container);
    await tester.pump();

    expect(
      find.byKey(const Key('ai-preview-vision-model-warning-title')),
      findsNothing,
    );
  });

  // A Drehbuch (script) import never renders pages, so the disclosure would be
  // noise — it is a fact about the SCHEDULE path only (issue #1014 Q2).
  for (final kind in <DocumentKind>[DocumentKind.script]) {
    testWidgets(
      'a ${kind.name} job renders nothing even without a vision slot',
      (tester) async {
        await pumpWarning(
          tester,
          _container(() => _config()),
          documentKind: kind,
        );

        expect(
          find.byKey(const Key('ai-preview-vision-model-warning-title')),
          findsNothing,
        );
      },
    );
  }

  testWidgets(
    'an UNKNOWN document kind renders nothing: the job fact has to be '
    'read before anything is claimed about its pages',
    (tester) async {
      await pumpWarning(
        tester,
        _container(() => _config()),
        documentKind: null,
      );

      expect(
        find.byKey(const Key('ai-preview-vision-model-warning-title')),
        findsNothing,
      );
    },
  );

  // Only a PDF schedule renders pages (issue #1014 review): a CSV schedule
  // travels as text, so both facts the card states are false for it and it would
  // invite a vision model the import never uses.
  testWidgets(
    'a CSV schedule renders nothing: it sends text, not page images',
    (tester) async {
      await pumpWarning(
        tester,
        _container(() => _config()),
        scheduleSource: AiScheduleSource.csv,
      );

      expect(
        find.byKey(const Key('ai-preview-vision-model-warning-title')),
        findsNothing,
      );
    },
  );

  testWidgets(
    'an UNKNOWN schedule source renders nothing: a caller that cannot tell '
    'must not claim the import sends page images',
    (tester) async {
      await pumpWarning(
        tester,
        _container(() => _config()),
        scheduleSource: null,
      );

      expect(
        find.byKey(const Key('ai-preview-vision-model-warning-title')),
        findsNothing,
      );
    },
  );

  // Goldens (AGENTS.md §6): the warning renders domain state (a RESOLVED
  // configuration without a vision slot) and is reachable only in that one
  // state, so a layout or rendering regression keeps every text assertion above
  // green. German template locale + dark theme (AGENTS.md §9).
  testWidgets('golden: the warning in the German template locale, dark theme', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(800, 600);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);
    await pumpWarning(
      tester,
      _container(() => _config()),
      locale: const Locale('de'),
      mode: ThemeMode.dark,
    );

    await expectLater(
      find.byType(AiVisionModelWarning),
      matchesGoldenFile('goldens/ai_preview_vision_model_warning_dark.png'),
    );
  });
}
