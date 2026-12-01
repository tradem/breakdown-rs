// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

// The regression CATALOG for the AI-config review rounds (PR #1020).
//
// This test asserts nothing about the product: it asserts that the TESTS which
// pin each review finding still exist. It exists because one of them did not —
// a bad patch silently deleted a regression test while the suite stayed green,
// and the only reason it surfaced was a reviewer remembering it.
//
// The mechanism is deliberately dumb: read the sibling test sources and require
// each catalogued name to appear. That is enough, because the failure mode is
// DELETION or renaming, not weakening — a weakened assertion inside a
// still-named test is what the assertion itself must be reviewed for.
//
// When a finding's test is legitimately renamed, update the entry in the SAME
// commit. Adding a finding means adding an entry here; a finding with no named
// test is not regression-guarded, whatever the PR thread says.

import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

/// One catalogued regression test: the review finding it guards, the source it
/// lives in, and a fragment that must appear inside ONE string literal of that
/// source (so a line-wrapped test name is still matched).
class _Entry {
  const _Entry({
    required this.finding,
    required this.source,
    required this.nameFragment,
    required this.guards,
  });

  /// The GitHub review comment id of PR #1020, or the issue that introduced the
  /// rule when the guard predates the vision slot.
  final String finding;

  /// Test-file path, relative to the package root (`flutter test` runs there).
  final String source;

  /// A fragment of the test's NAME, contiguous within one literal.
  final String nameFragment;

  /// What silently breaks if this test disappears.
  final String guards;
}

const _screenTest = 'test/features/ai_import/ai_config_screen_test.dart';
const _signOutTest = 'test/features/auth/sign_out_test.dart';
const _accountTest = 'test/features/ai_import/ai_config_account_test.dart';

const _catalog = <_Entry>[
  // --- axis 1: recovery-record lifetime and scope -------------------------
  _Entry(
    finding: '4741075075',
    source: _screenTest,
    nameFragment: 'the unresolved record keeps the backend scope of its DISPATCH even when ',
    guards:
        'A record is keyed by account + backend + aggregate; a base switch that '
        're-scoped it would offer Clean up for a credential on another server.',
  ),
  _Entry(
    finding: '4741075011',
    source: _screenTest,
    nameFragment: 'an unresolved create on ANOTHER backend keeps its record',
    guards:
        'Hiding a record for another backend must never DELETE it; switching '
        'back has to restore the recovery actions.',
  ),
  _Entry(
    finding: '4741075106',
    source: _screenTest,
    nameFragment: 'the recovery guards survive the controller: a REOPENED screen cannot Clean ',
    guards:
        'The in-flight and completed-cleanup markers live in a keep-alive owner, '
        'so a new controller instance cannot resurrect a deleted record.',
  ),
  _Entry(
    finding: '4741075106',
    source: _screenTest,
    nameFragment: 'a Re-check is a NO-OP while a Clean up is deleting the same credentials',
    guards: 'The two recovery actions exclude each other in one direction.',
  ),
  _Entry(
    finding: '4741075106',
    source: _screenTest,
    nameFragment: 'a Clean up is a NO-OP while a Re-check is reading the same credentials',
    guards: '… and in the other direction.',
  ),
  _Entry(
    finding: '4741075089',
    source: _screenTest,
    nameFragment:
        'a vision DELETE that exhausts its retries KEEPS the unresolved card, ',
    guards:
        'A partially failed clean-up keeps the record (its only in-app handle) '
        'and reports the orphan instead of silently dropping the action.',
  ),
  _Entry(
    finding: '4741075041',
    source: _screenTest,
    nameFragment: 'an ambiguous create settles the attestation it SUBMITTED, not the one the ',
    guards:
        'Recovery dependencies — the submitted value, the generations, the token, '
        'the scope, the transport — are captured BEFORE the POST, so a resolution '
        'in flight cannot settle a later draft.',
  ),
  _Entry(
    finding: '4741075041',
    source: _screenTest,
    nameFragment: 'the unresolved record survives a PENDING Re-check and is retired only by ',
    guards: 'A pending Re-check never retires the record it is still reading.',
  ),

  // --- axis 2: vision attestation identity -------------------------------
  _Entry(
    finding: '4741075025',
    source: _screenTest,
    nameFragment: 'a typed-and-attested vision key does not carry its attestation onto a ',
    guards:
        'A statement given for a key the operator typed describes THAT key; a '
        'remembered credential of the same provider is a different account.',
  ),
  _Entry(
    finding: '4741075025',
    source: _screenTest,
    nameFragment:
        'attesting the shared extraction key does not travel to a VISION key ',
    guards:
        'The two slots can share a provider, so an unsaved extraction key and an '
        'unsaved vision key must stay distinct accounts.',
  ),
  _Entry(
    finding: '4741075025',
    source: _screenTest,
    nameFragment: 'attesting the REMEMBERED vision account works',
    guards:
        'The relaxation exists for a reason: a remembered account CAN be attested, '
        'and the statement then reaches the wire.',
  ),
  _Entry(
    finding: '4741075121',
    source: _screenTest,
    nameFragment: 'switching the vision provider DISCARDS a key typed for the previous one — ',
    guards:
        'A provider change resets the fail-closed attestation and the typed key, so '
        'no statement outlives the account it was given for.',
  ),
  _Entry(
    finding: '4741075121',
    source: _screenTest,
    nameFragment:
        'the ZDR attestation is dispatched as a value and RESET when ',
    guards:
        'A revocation is expressible, and an unrelated edit never revokes or '
        're-asserts an attestation.',
  ),
  _Entry(
    finding: '4741075025',
    source: _screenTest,
    nameFragment:
        'a PATCH that fails AFTER creating the vision credential rebinds the ',
    guards:
        'A rebind follows the account the retry will actually reuse, or the retry '
        'submits `false` for the key the operator attested.',
  ),
  _Entry(
    finding: '4741075025',
    source: _screenTest,
    nameFragment: 'a SHARED vision attestation survives a 409 on a save that created the ',
    guards: 'The same rule for a shared slot whose extraction key the save created.',
  ),
  _Entry(
    finding: '4741075089',
    source: _screenTest,
    nameFragment: 'the fail-closed vision reset never overwrites a NEWER attestation the ',
    guards:
        'A settlement from an older dispatch never rewrites a draft the operator '
        're-attested while it was in flight.',
  ),

  // --- findings landed on top of the foundation model ---------------------
  _Entry(
    finding: '4741075053',
    source: _screenTest,
    nameFragment:
        'a Clean up NEVER deletes a page-image credential another ACTIVE ',
    guards:
        'A vision credential an active configuration still bills is never '
        'destroyed by an ambiguous create\'s clean-up — the one outcome the app '
        'cannot undo.',
  ),
  _Entry(
    finding: '4741075053',
    source: _screenTest,
    nameFragment:
        'a Clean up does NOT delete the page-image credential when the ',
    guards:
        'The reference check fails CLOSED: an unreadable list is not evidence '
        'that nothing references the credential.',
  ),
  _Entry(
    finding: '4741075131',
    source: _screenTest,
    nameFragment: 'a key pasted after the PICKER emptied the field is the FIRST key in it — ',
    guards:
        'A field the picker emptied programmatically is empty again: the next key '
        'is a first entry, not a replacement, so it does not fail-close the '
        'attestation the operator just gave.',
  ),

  // --- the discarded-edit and record-preservation rules -------------------
  _Entry(
    finding: '4741075145',
    source: _screenTest,
    nameFragment:
        'discard resets the form drafts but never the unresolved-create ',
    guards:
        'Discard drops form drafts and PRESERVES the recovery record — the only '
        'in-app handle on an ambiguous create.',
  ),
  _Entry(
    finding: '1014',
    source: _screenTest,
    nameFragment: 'the ambiguous-create unresolved card offers both actions; ',
    guards:
        'Both recovery actions are offered, and neither destroys a credential '
        'implicitly.',
  ),

  // --- the identity vocabulary itself ------------------------------------
  _Entry(
    finding: '4741075025',
    source: _accountTest,
    nameFragment:
        'a typed extraction key is a different account from a typed vision ',
    guards:
        'The two typed slots are distinct accounts — the invariant the string '
        'markers used to encode, now typed.',
  ),
  _Entry(
    finding: '4741075025',
    source: _accountTest,
    nameFragment:
        'an unsaved statement is not satisfied by an issued credential of the ',
    guards:
        'A typed statement never binds a remembered/stored credential of the same '
        'provider.',
  ),
  _Entry(
    finding: '4741075011',
    source: _accountTest,
    nameFragment: 'same-key reuse bills the EXTRACTION account',
    guards: 'The vision slot bills the extraction account only while sharing.',
  ),

  // --- the sign-out survival --------------------------------------------
  _Entry(
    finding: '4741075106',
    source: _signOutTest,
    nameFragment: 'the AI-config drafts do not survive sign-out (issue #1014 review): the ',
    guards:
        'A form of the previous identity is dropped, while the ambiguous-create '
        'handle — not a draft — is kept.',
  ),
];

void main() {
  group('AI-config regression catalog (PR #1020)', () {
    final sources = <String, String>{};

    test('every catalogued regression test still exists', () {
      final missing = <String>[];
      for (final entry in _catalog) {
        final source = sources[entry.source] ??= File(entry.source)
            .readAsStringSync()
            // A name left behind in a COMMENT does not run (review finding on
            // this test): only code counts.
            .split('\n')
            .where((line) => !line.trimLeft().startsWith('//'))
            .join('\n');
        if (!source.contains(entry.nameFragment)) {
          missing.add(
            '${entry.finding}: "${entry.nameFragment}" is gone from '
            '${entry.source}\n    it guards: ${entry.guards}',
          );
        }
      }
      expect(
        missing,
        isEmpty,
        reason:
            'A catalogued regression test disappeared from the suite. If the '
            'rename is deliberate, update the catalog entry in the same commit; '
            'if not, restore the test — a green suite without it says nothing '
            'about the finding it was written for.\n\n${missing.join('\n\n')}',
      );
    });

    test('the catalog itself is not empty and names distinct tests', () {
      expect(_catalog, isNotEmpty);
      final keys = _catalog
          .map((e) => '${e.source}|${e.nameFragment}')
          .toList(growable: false);
      expect(
        keys.toSet(),
        hasLength(keys.length),
        reason:
            'Two entries guard the same test — one of them is a copy-paste.',
      );
    });

    test('the dead credential-identity vocabulary stays dead', () {
      // The refactor's whole point: no call site may re-introduce a string
      // identity, because a string cannot say WHICH slot a typed key belongs to.
      final libDir = Directory('lib/features/ai_import/ai_config');
      final offenders = <String>[];
      for (final entity in libDir.listSync(recursive: true)) {
        if (entity is! File || !entity.path.endsWith('.dart')) continue;
        if (entity.path.endsWith('.g.dart')) continue;
        // Comments are stripped first (review finding on this test): a doc
        // comment that EXPLAINS why an identifier was removed must not fail the
        // suite — only a real USE of it may.
        final text = entity
            .readAsStringSync()
            .split('\n')
            .where((line) => !line.trimLeft().startsWith('//'))
            .join('\n');
        for (final dead in const [
          'kUnsavedVisionKeyMarker',
          'kUnsavedExtractionKeyMarker',
          'aiConfigRecoveryGuardProvider',
          'unresolvedScopeKeyOf',
          'unresolvedRecordKeyOf',
        ]) {
          if (text.contains(dead)) offenders.add('${entity.path}: $dead');
        }
      }
      expect(offenders, isEmpty, reason: offenders.join('\n'));
    });
  });
}
