// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:breakdown_api/src/model/document_kind.dart';
import 'package:breakdown_api/src/model/llm_provider.dart';
import 'package:built_collection/built_collection.dart';
import 'package:breakdown_api/src/model/cost_display_preference.dart';
import 'package:breakdown_api/src/model/reasoning_effort_choice.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'ai_config_view.g.dart';

/// Public AI configuration view. It contains only the opaque vault reference, never a key or other secret material.  The [prompts] map carries the *stored prompt texts* (the same map the create/update commands accept) so the client's configured/edit form can render what is persisted instead of starting from empty fields (issue #490) — saving an untouched edit must not clear them.
///
/// Properties:
/// * [assistantModel]
/// * [costDisplayPreference] - Preferred primary cost display metric (issue #675). Additive with `serde(default)`: views serialized before the field existed deserialize as `Token`.
/// * [decisionModel]
/// * [decisionProvider] - Optional Decision Model configuration (issue #722). Additive with `serde(default)`: views serialized before the fields existed deserialize with no decision model configured.
/// * [decisionVaultKeyId]
/// * [id]
/// * [imageModel]
/// * [promptKinds]
/// * [prompts] - Stored prompt texts by document kind (`script`/`schedule`). Mirrors the create/update request `prompts` payload so an edit can round-trip the persisted texts. Prompts are user-authored extraction seeds, not secrets — the vault reference is the only opaque material.
/// * [provider]
/// * [reasoningEffort] - The configured `reasoning_effort` for the assistant model (2026-11-20 investigation). `Auto` = no explicit level. Additive with `serde(default)`: a view serialized before the field existed deserializes as `Auto`.
/// * [revoked]
/// * [storedPromptKinds] - Kinds whose extraction is driven by a **stored** prompt (design D6).  A stored prompt is a snapshot taken when the configuration was written: it wins over the deployment default and therefore does **not** follow updates to `config/default_ai_prompts.toml`. That was observed live — a configuration kept the previous three-line prompt and silently ignored a hardened default, invalidating a whole test round. The surface must say so, and offer a reset (write the current text from `GET /v1/ai-import/defaults`). A kind absent here has no stored prompt and follows the deployment default on every run.  Additive with `serde(default)` so an older client reading a newer view still deserialises.
/// * [userId] - Opaque identifier for a user, wrapping the OIDC `sub` claim.  `UserId` references the authenticated principal without ever decoding, storing, or dereferencing identity attributes in `core`. The backend only trusts the IdP-issued `sub`; account lifecycle lives exclusively in the OIDC provider (ADR-010). Unlike the hierarchy ids, `UserId` is *not* a UUIDv7 — it is the raw string subject the IdP assigns.
/// * [vaultKeyId]
/// * [version] - Aggregate version for optimistic locking.  The canonical version contract is **1-based**: `AggregateVersion::INITIAL = 1`, and every mutation increments the version by one.  The SierraDB stream version (0-based) is an infrastructure-internal detail. The translation rule is: `domain_version = stream_version + 1` (and inversely `stream_version = domain_version - 1`) which is performed exclusively inside `crates::infra` at the `*Commands` adapter boundary. `core` does not reference `stream_version`, `ExpectedVersion`, or `CurrentVersion`.
/// * [visionModel]
/// * [visionProvider] - Optional Vision slot (issue #1013): the provider, model and vault key that carry PAGE IMAGES. `None`/`None`/`None` means \"use the assistant pair\", which is the behaviour of every configuration that predates the slot. Additive with `serde(default)`.
/// * [visionVaultKeyId]
/// * [visionZdrAttested] - The operator's zero-data-retention attestation for the VISION provider account (issue #1013). Additive with `serde(default)`; separate from `zdr_attested` because the vision provider can be a different account.
/// * [zdrAttested] - The operator's zero-data-retention attestation for this provider account (issue #968). Additive with `serde(default)`: a view serialized before the field existed attests nothing. The client renders the toggle from this value, and the vision egress gate resolves `vision_egress_policy_for_config(provider, zdr_attested)` from it.
@BuiltValue()
abstract class AiConfigView
    implements Built<AiConfigView, AiConfigViewBuilder> {
  @BuiltValueField(wireName: r'assistant_model')
  String get assistantModel;

  /// Preferred primary cost display metric (issue #675). Additive with `serde(default)`: views serialized before the field existed deserialize as `Token`.
  @BuiltValueField(wireName: r'cost_display_preference')
  CostDisplayPreference? get costDisplayPreference;
  // enum costDisplayPreferenceEnum {  token,  energy,  };

  @BuiltValueField(wireName: r'decision_model')
  String? get decisionModel;

  /// Optional Decision Model configuration (issue #722). Additive with `serde(default)`: views serialized before the fields existed deserialize with no decision model configured.
  @BuiltValueField(wireName: r'decision_provider')
  LlmProvider? get decisionProvider;
  // enum decisionProviderEnum {  openai,  gemini,  openrouter,  eurouter,  scaleway,  ovhcloud,  nebius,  neuralwatt,  opencode-go,  opencode,  ollama,  };

  @BuiltValueField(wireName: r'decision_vault_key_id')
  String? get decisionVaultKeyId;

  @BuiltValueField(wireName: r'id')
  String get id;

  @BuiltValueField(wireName: r'image_model')
  String? get imageModel;

  @BuiltValueField(wireName: r'prompt_kinds')
  BuiltList<DocumentKind> get promptKinds;

  /// Stored prompt texts by document kind (`script`/`schedule`). Mirrors the create/update request `prompts` payload so an edit can round-trip the persisted texts. Prompts are user-authored extraction seeds, not secrets — the vault reference is the only opaque material.
  @BuiltValueField(wireName: r'prompts')
  BuiltMap<String, String> get prompts;

  @BuiltValueField(wireName: r'provider')
  LlmProvider get provider;
  // enum providerEnum {  openai,  gemini,  openrouter,  eurouter,  scaleway,  ovhcloud,  nebius,  neuralwatt,  opencode-go,  opencode,  ollama,  };

  /// The configured `reasoning_effort` for the assistant model (2026-11-20 investigation). `Auto` = no explicit level. Additive with `serde(default)`: a view serialized before the field existed deserializes as `Auto`.
  @BuiltValueField(wireName: r'reasoning_effort')
  ReasoningEffortChoice? get reasoningEffort;
  // enum reasoningEffortEnum {  auto,  minimal,  low,  medium,  high,  };

  @BuiltValueField(wireName: r'revoked')
  bool get revoked;

  /// Kinds whose extraction is driven by a **stored** prompt (design D6).  A stored prompt is a snapshot taken when the configuration was written: it wins over the deployment default and therefore does **not** follow updates to `config/default_ai_prompts.toml`. That was observed live — a configuration kept the previous three-line prompt and silently ignored a hardened default, invalidating a whole test round. The surface must say so, and offer a reset (write the current text from `GET /v1/ai-import/defaults`). A kind absent here has no stored prompt and follows the deployment default on every run.  Additive with `serde(default)` so an older client reading a newer view still deserialises.
  @BuiltValueField(wireName: r'stored_prompt_kinds')
  BuiltList<DocumentKind>? get storedPromptKinds;

  /// Opaque identifier for a user, wrapping the OIDC `sub` claim.  `UserId` references the authenticated principal without ever decoding, storing, or dereferencing identity attributes in `core`. The backend only trusts the IdP-issued `sub`; account lifecycle lives exclusively in the OIDC provider (ADR-010). Unlike the hierarchy ids, `UserId` is *not* a UUIDv7 — it is the raw string subject the IdP assigns.
  @BuiltValueField(wireName: r'user_id')
  String get userId;

  @BuiltValueField(wireName: r'vault_key_id')
  String get vaultKeyId;

  /// Aggregate version for optimistic locking.  The canonical version contract is **1-based**: `AggregateVersion::INITIAL = 1`, and every mutation increments the version by one.  The SierraDB stream version (0-based) is an infrastructure-internal detail. The translation rule is: `domain_version = stream_version + 1` (and inversely `stream_version = domain_version - 1`) which is performed exclusively inside `crates::infra` at the `*Commands` adapter boundary. `core` does not reference `stream_version`, `ExpectedVersion`, or `CurrentVersion`.
  @BuiltValueField(wireName: r'version')
  int get version;

  @BuiltValueField(wireName: r'vision_model')
  String? get visionModel;

  /// Optional Vision slot (issue #1013): the provider, model and vault key that carry PAGE IMAGES. `None`/`None`/`None` means \"use the assistant pair\", which is the behaviour of every configuration that predates the slot. Additive with `serde(default)`.
  @BuiltValueField(wireName: r'vision_provider')
  LlmProvider? get visionProvider;
  // enum visionProviderEnum {  openai,  gemini,  openrouter,  eurouter,  scaleway,  ovhcloud,  nebius,  neuralwatt,  opencode-go,  opencode,  ollama,  };

  @BuiltValueField(wireName: r'vision_vault_key_id')
  String? get visionVaultKeyId;

  /// The operator's zero-data-retention attestation for the VISION provider account (issue #1013). Additive with `serde(default)`; separate from `zdr_attested` because the vision provider can be a different account.
  @BuiltValueField(wireName: r'vision_zdr_attested')
  bool? get visionZdrAttested;

  /// The operator's zero-data-retention attestation for this provider account (issue #968). Additive with `serde(default)`: a view serialized before the field existed attests nothing. The client renders the toggle from this value, and the vision egress gate resolves `vision_egress_policy_for_config(provider, zdr_attested)` from it.
  @BuiltValueField(wireName: r'zdr_attested')
  bool? get zdrAttested;

  AiConfigView._();

  factory AiConfigView([void updates(AiConfigViewBuilder b)]) = _$AiConfigView;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(AiConfigViewBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<AiConfigView> get serializer => _$AiConfigViewSerializer();
}

class _$AiConfigViewSerializer implements PrimitiveSerializer<AiConfigView> {
  @override
  final Iterable<Type> types = const [AiConfigView, _$AiConfigView];

  @override
  final String wireName = r'AiConfigView';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    AiConfigView object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    yield r'assistant_model';
    yield serializers.serialize(
      object.assistantModel,
      specifiedType: const FullType(String),
    );
    if (object.costDisplayPreference != null) {
      yield r'cost_display_preference';
      yield serializers.serialize(
        object.costDisplayPreference,
        specifiedType: const FullType(CostDisplayPreference),
      );
    }
    if (object.decisionModel != null) {
      yield r'decision_model';
      yield serializers.serialize(
        object.decisionModel,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.decisionProvider != null) {
      yield r'decision_provider';
      yield serializers.serialize(
        object.decisionProvider,
        specifiedType: const FullType.nullable(LlmProvider),
      );
    }
    if (object.decisionVaultKeyId != null) {
      yield r'decision_vault_key_id';
      yield serializers.serialize(
        object.decisionVaultKeyId,
        specifiedType: const FullType.nullable(String),
      );
    }
    yield r'id';
    yield serializers.serialize(
      object.id,
      specifiedType: const FullType(String),
    );
    if (object.imageModel != null) {
      yield r'image_model';
      yield serializers.serialize(
        object.imageModel,
        specifiedType: const FullType.nullable(String),
      );
    }
    yield r'prompt_kinds';
    yield serializers.serialize(
      object.promptKinds,
      specifiedType: const FullType(BuiltList, [FullType(DocumentKind)]),
    );
    yield r'prompts';
    yield serializers.serialize(
      object.prompts,
      specifiedType:
          const FullType(BuiltMap, [FullType(String), FullType(String)]),
    );
    yield r'provider';
    yield serializers.serialize(
      object.provider,
      specifiedType: const FullType(LlmProvider),
    );
    if (object.reasoningEffort != null) {
      yield r'reasoning_effort';
      yield serializers.serialize(
        object.reasoningEffort,
        specifiedType: const FullType(ReasoningEffortChoice),
      );
    }
    yield r'revoked';
    yield serializers.serialize(
      object.revoked,
      specifiedType: const FullType(bool),
    );
    if (object.storedPromptKinds != null) {
      yield r'stored_prompt_kinds';
      yield serializers.serialize(
        object.storedPromptKinds,
        specifiedType: const FullType(BuiltList, [FullType(DocumentKind)]),
      );
    }
    yield r'user_id';
    yield serializers.serialize(
      object.userId,
      specifiedType: const FullType(String),
    );
    yield r'vault_key_id';
    yield serializers.serialize(
      object.vaultKeyId,
      specifiedType: const FullType(String),
    );
    yield r'version';
    yield serializers.serialize(
      object.version,
      specifiedType: const FullType(int),
    );
    if (object.visionModel != null) {
      yield r'vision_model';
      yield serializers.serialize(
        object.visionModel,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.visionProvider != null) {
      yield r'vision_provider';
      yield serializers.serialize(
        object.visionProvider,
        specifiedType: const FullType.nullable(LlmProvider),
      );
    }
    if (object.visionVaultKeyId != null) {
      yield r'vision_vault_key_id';
      yield serializers.serialize(
        object.visionVaultKeyId,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.visionZdrAttested != null) {
      yield r'vision_zdr_attested';
      yield serializers.serialize(
        object.visionZdrAttested,
        specifiedType: const FullType(bool),
      );
    }
    if (object.zdrAttested != null) {
      yield r'zdr_attested';
      yield serializers.serialize(
        object.zdrAttested,
        specifiedType: const FullType(bool),
      );
    }
  }

  @override
  Object serialize(
    Serializers serializers,
    AiConfigView object, {
    FullType specifiedType = FullType.unspecified,
  }) {
    return _serializeProperties(serializers, object,
            specifiedType: specifiedType)
        .toList();
  }

  void _deserializeProperties(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
    required List<Object?> serializedList,
    required AiConfigViewBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'assistant_model':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.assistantModel = valueDes;
          break;
        case r'cost_display_preference':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(CostDisplayPreference),
          ) as CostDisplayPreference?;
          if (valueDes == null) continue;
          result.costDisplayPreference = valueDes;
          break;
        case r'decision_model':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.decisionModel = valueDes;
          break;
        case r'decision_provider':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(LlmProvider),
          ) as LlmProvider?;
          if (valueDes == null) continue;
          result.decisionProvider = valueDes;
          break;
        case r'decision_vault_key_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.decisionVaultKeyId = valueDes;
          break;
        case r'id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.id = valueDes;
          break;
        case r'image_model':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.imageModel = valueDes;
          break;
        case r'prompt_kinds':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(BuiltList, [FullType(DocumentKind)]),
          ) as BuiltList<DocumentKind>;
          result.promptKinds.replace(valueDes);
          break;
        case r'prompts':
          final valueDes = serializers.deserialize(
            value,
            specifiedType:
                const FullType(BuiltMap, [FullType(String), FullType(String)]),
          ) as BuiltMap<String, String>;
          result.prompts.replace(valueDes);
          break;
        case r'provider':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(LlmProvider),
          ) as LlmProvider;
          result.provider = valueDes;
          break;
        case r'reasoning_effort':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(ReasoningEffortChoice),
          ) as ReasoningEffortChoice?;
          if (valueDes == null) continue;
          result.reasoningEffort = valueDes;
          break;
        case r'revoked':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(bool),
          ) as bool;
          result.revoked = valueDes;
          break;
        case r'stored_prompt_kinds':
          final valueDes = serializers.deserialize(
            value,
            specifiedType:
                const FullType.nullable(BuiltList, [FullType(DocumentKind)]),
          ) as BuiltList<DocumentKind>?;
          if (valueDes == null) continue;
          result.storedPromptKinds.replace(valueDes);
          break;
        case r'user_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.userId = valueDes;
          break;
        case r'vault_key_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.vaultKeyId = valueDes;
          break;
        case r'version':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.version = valueDes;
          break;
        case r'vision_model':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.visionModel = valueDes;
          break;
        case r'vision_provider':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(LlmProvider),
          ) as LlmProvider?;
          if (valueDes == null) continue;
          result.visionProvider = valueDes;
          break;
        case r'vision_vault_key_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.visionVaultKeyId = valueDes;
          break;
        case r'vision_zdr_attested':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(bool),
          ) as bool?;
          if (valueDes == null) continue;
          result.visionZdrAttested = valueDes;
          break;
        case r'zdr_attested':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(bool),
          ) as bool?;
          if (valueDes == null) continue;
          result.zdrAttested = valueDes;
          break;
        default:
          unhandled.add(key);
          unhandled.add(value);
          break;
      }
    }
  }

  @override
  AiConfigView deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = AiConfigViewBuilder();
    final serializedList = (serialized as Iterable<Object?>).toList();
    final unhandled = <Object?>[];
    _deserializeProperties(
      serializers,
      serialized,
      specifiedType: specifiedType,
      serializedList: serializedList,
      unhandled: unhandled,
      result: result,
    );
    return result.build();
  }
}
