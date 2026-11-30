// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'package:breakdown_api/breakdown_api.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:frontend_flutter/features/ai_import/ai_config/ai_config_account.dart';

/// The identity vocabulary the AI-config screen uses for a provider ACCOUNT
/// (issue #1014 review, foundation refactor).
///
/// These are the constrained-state tests for the value object itself: every
/// later test in the AI-config suite asserts against this vocabulary, so the
/// invariants it encodes (an issued account is identified by its vault key id,
/// a typed one only by the slot it was typed into) are pinned here rather than
/// re-derived in twenty places.
void main() {
  group('AiConfigAccount equality (issue #1014 review)', () {
    test('stored and retained descriptions of one vault key are THE SAME '
        'account', () {
      final stored = AiConfigAccount.stored(
        provider: LlmProvider.ovhcloud,
        vaultKeyId: 'k1',
      );
      final retained = AiConfigAccount.retained(
        provider: LlmProvider.ovhcloud,
        vaultKeyId: 'k1',
      );

      // The two sources are two ROUTES to one real account, not two accounts:
      // the operator attested the OVHcloud credential, and whether this client
      // learned its vault key id from the stored binding or from the hand-off
      // store does not change what the statement is about. Equality therefore
      // ignores the source once a vault key id exists — the alternative would
      // silently stop applying a draft the moment a save made the other route
      // able to answer.
      expect(stored.describesSameCredential(retained), isTrue);
      expect(stored, retained);
      expect(stored.hashCode, retained.hashCode);
      expect(<AiConfigAccount, String>{stored: 'a'}[retained], 'a');
    });

    test('a typed extraction key is a different account from a typed vision '
        'key on the same provider', () {
      final typedExtraction = AiConfigAccount.typed(
        provider: LlmProvider.openai,
        source: AiConfigAccountSource.typedExtraction,
      );
      final typedVision = AiConfigAccount.typed(
        provider: LlmProvider.openai,
        source: AiConfigAccountSource.typedVision,
      );

      // The bug this type kills: both render as "openai" plus a marker that
      // only strings could tell apart, so a statement given for one field was
      // accepted for the other.
      expect(typedExtraction, isNot(typedVision));
      expect(typedExtraction.hashCode, isNot(typedVision.hashCode));
      expect(typedExtraction.debugId, isNot(typedVision.debugId));
    });

    test('accounts of different providers never compare equal', () {
      final ovh = AiConfigAccount.stored(
        provider: LlmProvider.ovhcloud,
        vaultKeyId: 'k1',
      );
      final openai = AiConfigAccount.stored(
        provider: LlmProvider.openai,
        vaultKeyId: 'k1',
      );

      expect(ovh, isNot(openai));
      expect(ovh.describesSameCredential(openai), isFalse);
    });

    test('equal construction is equal, and usable as a map key', () {
      final a = AiConfigAccount.retained(
        provider: LlmProvider.nebius,
        vaultKeyId: 'vk',
      );
      final b = AiConfigAccount.retained(
        provider: LlmProvider.nebius,
        vaultKeyId: 'vk',
      );

      expect(a, b);
      expect(<AiConfigAccount, int>{a: 1}[b], 1);
    });

    test('an issued account with a different vault key id is a different '
        'account', () {
      final k1 = AiConfigAccount.stored(
        provider: LlmProvider.ovhcloud,
        vaultKeyId: 'k1',
      );
      final k2 = AiConfigAccount.stored(
        provider: LlmProvider.ovhcloud,
        vaultKeyId: 'k2',
      );

      expect(k1, isNot(k2));
      expect(k1.describesSameCredential(k2), isFalse);
    });

    test(
      'an issued account is not equal to a typed one of the same provider',
      () {
        expect(
          AiConfigAccount.stored(
            provider: LlmProvider.openai,
            vaultKeyId: 'k1',
          ),
          isNot(
            AiConfigAccount.typed(
              provider: LlmProvider.openai,
              source: AiConfigAccountSource.typedExtraction,
            ),
          ),
        );
      },
    );
  });

  group('AiConfigAccount.isUnsaved (issue #1014 review)', () {
    test('a typed key is unsaved, an issued one is not', () {
      expect(
        AiConfigAccount.typed(
          provider: LlmProvider.openai,
          source: AiConfigAccountSource.typedExtraction,
        ).isUnsaved,
        isTrue,
      );
      expect(
        AiConfigAccount.stored(
          provider: LlmProvider.openai,
          vaultKeyId: 'k1',
        ).isUnsaved,
        isFalse,
      );
      expect(
        AiConfigAccount.retained(
          provider: LlmProvider.openai,
          vaultKeyId: 'k1',
        ).isUnsaved,
        isFalse,
      );
    });

    test('a typed account cannot be constructed with a vault key id', () {
      // The assert is the invariant, not an inconvenience: "typed" means the
      // server has issued nothing yet, and an account that claimed both would
      // reintroduce the ambiguity the type exists to remove.
      expect(
        () => AiConfigAccount(
          provider: LlmProvider.openai,
          vaultKeyId: 'k1',
          source: AiConfigAccountSource.typedExtraction,
        ),
        throwsA(isA<AssertionError>()),
      );
      expect(
        () => AiConfigAccount(
          provider: LlmProvider.openai,
          vaultKeyId: null,
          source: AiConfigAccountSource.stored,
        ),
        throwsA(isA<AssertionError>()),
      );
    });

    test('typed() refuses an issued source', () {
      expect(
        () => AiConfigAccount.typed(
          provider: LlmProvider.openai,
          source: AiConfigAccountSource.stored,
        ),
        throwsA(isA<AssertionError>()),
      );
    });
  });

  group('AiConfigAccount.satisfiedBy (issue #1014 review)', () {
    final createdExtraction = AiConfigAccount.typed(
      provider: LlmProvider.openai,
      source: AiConfigAccountSource.typedExtraction,
    );
    final createdVision = AiConfigAccount.typed(
      provider: LlmProvider.openai,
      source: AiConfigAccountSource.typedVision,
    );

    test('a statement given for a typed key is satisfied by the credential '
        'this save creates for that slot', () {
      expect(
        createdExtraction.satisfiedBy(
          credential: createdExtraction,
          slot: AiConfigSlot.extraction,
          createdByThisDispatch: true,
        ),
        isTrue,
      );
      expect(
        createdVision.satisfiedBy(
          credential: createdVision,
          slot: AiConfigSlot.vision,
          createdByThisDispatch: true,
        ),
        isTrue,
      );
    });

    test('but never by the credential of the OTHER slot', () {
      // Same provider, one field apart: this was finding 4741075025 (the
      // first-run extraction attestation travelling to a retained vision key).
      expect(
        createdExtraction.satisfiedBy(
          credential: createdVision,
          slot: AiConfigSlot.vision,
          createdByThisDispatch: true,
        ),
        isFalse,
      );
      expect(
        createdVision.satisfiedBy(
          credential: createdExtraction,
          slot: AiConfigSlot.extraction,
          createdByThisDispatch: true,
        ),
        isFalse,
      );
    });

    test('an issued statement is satisfied only by exactly that vault key', () {
      final attested = AiConfigAccount.stored(
        provider: LlmProvider.ovhcloud,
        vaultKeyId: 'k2',
      );

      expect(
        attested.satisfiedBy(
          credential: AiConfigAccount.retained(
            provider: LlmProvider.ovhcloud,
            vaultKeyId: 'k2',
          ),
          slot: AiConfigSlot.vision,
          createdByThisDispatch: false,
        ),
        isTrue,
        reason: 'one account, two routes',
      );
      expect(
        attested.satisfiedBy(
          credential: AiConfigAccount.stored(
            provider: LlmProvider.ovhcloud,
            vaultKeyId: 'k1',
          ),
          slot: AiConfigSlot.vision,
          createdByThisDispatch: false,
        ),
        isFalse,
      );
    });

    test('an issued statement is never satisfied by a credential of another '
        'provider, even at the same vault key id', () {
      final attested = AiConfigAccount.stored(
        provider: LlmProvider.ovhcloud,
        vaultKeyId: 'k1',
      );

      expect(
        attested.satisfiedBy(
          credential: AiConfigAccount.stored(
            provider: LlmProvider.openai,
            vaultKeyId: 'k1',
          ),
          slot: AiConfigSlot.vision,
          createdByThisDispatch: false,
        ),
        isFalse,
      );
    });

    test('an unsaved statement is not satisfied by an issued credential of the '
        'same provider', () {
      final typed = AiConfigAccount.typed(
        provider: LlmProvider.openai,
        source: AiConfigAccountSource.typedExtraction,
      );

      expect(
        typed.satisfiedBy(
          credential: AiConfigAccount.stored(
            provider: LlmProvider.openai,
            vaultKeyId: 'remembered',
          ),
          slot: AiConfigSlot.extraction,
          // The key in the field is NOT what this dispatch would submit: a
          // remembered credential wins the resolution, so the statement dies.
          createdByThisDispatch: false,
        ),
        isFalse,
        reason:
            'A remembered key is a different account: the operator attested '
            'the key in the FIELD, and this dispatch would not submit it.',
      );
    });

    test('a typed statement does not survive a credential of another provider, '
        'even when this dispatch created it', () {
      final typed = AiConfigAccount.typed(
        provider: LlmProvider.openai,
        source: AiConfigAccountSource.typedExtraction,
      );

      expect(
        typed.satisfiedBy(
          credential: AiConfigAccount.stored(
            provider: LlmProvider.ovhcloud,
            vaultKeyId: 'k1',
          ),
          slot: AiConfigSlot.extraction,
          createdByThisDispatch: true,
        ),
        isFalse,
      );
    });
  });

  group('AiConfigAccount.debugId', () {
    test('renders the vault key id for an issued account', () {
      expect(
        AiConfigAccount.stored(
          provider: LlmProvider.ovhcloud,
          vaultKeyId: 'k1',
        ).debugId,
        'ovhcloud|k1',
      );
    });

    test('renders the source when no key has been issued yet, so the two '
        'typed slots stay distinguishable in a log', () {
      expect(
        AiConfigAccount.typed(
          provider: LlmProvider.openai,
          source: AiConfigAccountSource.typedExtraction,
        ).debugId,
        'openai|typedExtraction',
      );
      expect(
        AiConfigAccount.typed(
          provider: LlmProvider.openai,
          source: AiConfigAccountSource.typedVision,
        ).debugId,
        'openai|typedVision',
      );
    });
  });
}
