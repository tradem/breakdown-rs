// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'package:breakdown_api/breakdown_api.dart';
import 'package:meta/meta.dart';

/// Where an [AiConfigAccount] came from — the ONE fact a bare
/// `<provider>|<vault_key_id>` string could never express.
///
/// The AI-config screen keeps a zero-data-retention attestation next to the
/// provider picker. An attestation is a statement about a provider **account**,
/// not about a provider, so it may only ever be submitted for the exact account
/// it was given for. Before this type existed that relationship was an implicit
/// string convention spread over six stores (`AiConfigDraftData`, the built
/// screen state, the credential hand-off store, the unresolved-create records,
/// the acknowledged-config marker and the recovery guard), and every call site
/// re-derived it — which is what turned one review round into seven.
///
/// [stored] and [retained] name a credential the SERVER already issued, so they
/// are interchangeable descriptions of the same real account (whichever route
/// this client took to it). [typedExtraction] and [typedVision] name a key the
/// operator has TYPED into a field but not yet submitted: there is no vault key
/// id yet, and — because both slots can sit on the same provider — the two are
/// **different accounts**. Only a credential THIS save creates for a slot may
/// satisfy a typed account of that same slot; see
/// [AiConfigAccount.satisfiedBy].
enum AiConfigAccountSource {
  /// Read off the stored configuration (`AiConfigView.provider` /
  /// `vaultKeyId`, or the vision slot's own key pair).
  stored,

  /// Handed off by a previous save (the keep-alive credential store) and
  /// reused instead of creating a new credential.
  retained,

  /// Typed into the extraction key field, not yet submitted — no vault key id
  /// exists yet.
  typedExtraction,

  /// Typed into the vision slot's own key field, not yet submitted. A
  /// different account from [typedExtraction] even for the same provider.
  typedVision;

  /// Whether this source names a credential the server already issued.
  bool get isIssued => this == stored || this == retained;
}

/// The credential slot an account is being resolved FOR.
///
/// Only used where the two slots must not be confused: a typed extraction key
/// and a typed vision key can share a provider, so "an unsaved `<provider>`"
/// alone cannot say which of the two an attestation was given for.
enum AiConfigSlot { extraction, vision }

/// One provider credential, as an IDENTITY rather than a string.
///
/// Identity, not transport: two accounts compare equal exactly when they
/// describe the same statement subject — the same provider and the same vault
/// key id, or — while no key has been issued — the same slot of the same
/// provider. [debugId] is the only string rendering, and it exists for logs and
/// test failure messages, never for comparisons.
///
/// The SOURCE is deliberately NOT part of an issued account's identity: the same
/// real credential is reachable through the stored binding and through the
/// keep-alive hand-off store, and a statement given while only one route could
/// answer must keep applying once the other can. It IS part of a typed account's
/// identity, because "a key typed into the vision field" and "a key typed into
/// the extraction field" are two different accounts even on one provider.
@immutable
class AiConfigAccount {
  const AiConfigAccount({
    required this.provider,
    required this.vaultKeyId,
    required this.source,
  }) : assert(
         (source == AiConfigAccountSource.typedExtraction ||
                 source == AiConfigAccountSource.typedVision) ==
             (vaultKeyId == null),
         'A typed account has no vault key id yet, an issued one always has '
         'one: $source / $vaultKeyId',
       );

  /// A credential the stored configuration already binds.
  factory AiConfigAccount.stored({
    required LlmProvider provider,
    required String vaultKeyId,
  }) => AiConfigAccount(
    provider: provider,
    vaultKeyId: vaultKeyId,
    source: AiConfigAccountSource.stored,
  );

  /// A credential a previous save left in the keep-alive hand-off store.
  factory AiConfigAccount.retained({
    required LlmProvider provider,
    required String vaultKeyId,
  }) => AiConfigAccount(
    provider: provider,
    vaultKeyId: vaultKeyId,
    source: AiConfigAccountSource.retained,
  );

  /// A key the operator has typed but not submitted — [source] must be
  /// [AiConfigAccountSource.typedExtraction] or
  /// [AiConfigAccountSource.typedVision], i.e. WHICH field it was typed into.
  factory AiConfigAccount.typed({
    required LlmProvider provider,
    required AiConfigAccountSource source,
  }) {
    assert(
      source == AiConfigAccountSource.typedExtraction ||
          source == AiConfigAccountSource.typedVision,
      'A typed account must name the slot it was typed into: $source',
    );
    return AiConfigAccount(
      provider: provider,
      vaultKeyId: null,
      source: source,
    );
  }

  /// The provider whose account this is. `LlmProvider` is an `EnumClass`
  /// (non-exhaustive by design), but its instances are singletons, so using it
  /// in an equality check cannot go stale when a provider is added.
  final LlmProvider provider;

  /// The opaque vault key id, or `null` while the key is only typed.
  final String? vaultKeyId;

  /// Where this account was observed ([AiConfigAccountSource]).
  final AiConfigAccountSource source;

  /// No vault key id yet: the key lives only in the operator's key field.
  bool get isUnsaved => vaultKeyId == null;

  /// The rendered identity — **logs and test failure messages only**. Never
  /// parse it, never compare it: that convention is exactly what this type
  /// replaced.
  String get debugId => '${provider.name}|${vaultKeyId ?? source.name}';

  /// The same real credential, reached by another route.
  ///
  /// [stored] and [retained] describe one account from two directions (the
  /// stored binding vs. the hand-off store), and both carry the server's vault
  /// key id — so they are the same statement subject. A typed account never is:
  /// it has no identity beyond "a key that will be submitted for this slot".
  bool describesSameCredential(AiConfigAccount? other) =>
      other != null &&
      provider == other.provider &&
      vaultKeyId != null &&
      vaultKeyId == other.vaultKeyId;

  /// Whether an attestation given for **this** account may be submitted for
  /// [credential], the credential a save resolved for [slot].
  ///
  /// The two rules that used to be re-derived at six call sites, now typed:
  ///
  /// * an ISSUED account is satisfied by exactly that credential — never by a
  ///   different vault key id, and never by a credential this save creates;
  /// * a TYPED account is satisfied only by a credential **this dispatch
  ///   submitted** ([createdByThisDispatch]) for its OWN slot. That relaxation
  ///   exists because a typed key's identity cannot see key material: "the key
  ///   in the field" and "the credential the hand-off returned" are one account
  ///   seen before and after submission. It must name the slot, because an
  ///   extraction key and a vision key on the same provider are different
  ///   accounts ([AiConfigAccountSource.typedExtraction] vs
  ///   [AiConfigAccountSource.typedVision]).
  ///
  /// [createdByThisDispatch] is what keeps the relaxation from swallowing a
  /// REMEMBERED or STORED credential of the same provider: those are different
  /// accounts, and treating "the operator typed a key for this slot" as
  /// "whatever credential this slot ends up billing" is the finding-4741075025
  /// bug class, where a first-run extraction attestation bound a retained key
  /// nobody had attested.
  bool satisfiedBy({
    required AiConfigAccount credential,
    required AiConfigSlot slot,
    required bool createdByThisDispatch,
  }) {
    if (describesSameCredential(credential)) return true;
    if (!isUnsaved || !createdByThisDispatch) return false;
    final createdForSlot = switch (slot) {
      AiConfigSlot.extraction => AiConfigAccountSource.typedExtraction,
      AiConfigSlot.vision => AiConfigAccountSource.typedVision,
    };
    return source == createdForSlot && provider == credential.provider;
  }

  @override
  bool operator ==(Object other) {
    if (identical(this, other)) return true;
    if (other is! AiConfigAccount || other.provider != provider) return false;
    // An ISSUED account's identity is (provider, vault key id): the vault key id
    // names a real credential, and the route this client took to learn it —
    // stored binding vs. keep-alive hand-off store — is provenance, not
    // identity. Two accounts that differ only in source therefore describe one
    // and the same statement subject, which is what lets a draft recorded from
    // one route keep applying after a save makes the other route able to answer.
    if (vaultKeyId != null && other.vaultKeyId != null) {
      return vaultKeyId == other.vaultKeyId;
    }
    // A TYPED account has no server-issued identity yet, so the SLOT the key was
    // typed into is the only thing that distinguishes it: an extraction key and
    // a vision key on the same provider are different accounts, and the two
    // markers this class replaced (`<extraction>` / `<vision>`) existed for
    // exactly that reason.
    return vaultKeyId == other.vaultKeyId && source == other.source;
  }

  @override
  int get hashCode =>
      Object.hash(provider, vaultKeyId, vaultKeyId == null ? source : null);

  @override
  String toString() => 'AiConfigAccount($debugId)';
}
