// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:breakdown_api/src/model/uncertainty_acknowledgement.dart';
import 'package:built_collection/built_collection.dart';
import 'package:breakdown_api/src/model/apply_episode_group_request.dart';
import 'package:breakdown_api/src/model/apply_shooting_day_request.dart';
import 'package:breakdown_api/src/model/apply_mapping.dart';
import 'package:breakdown_api/src/model/outfit_continuity_selection.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'apply_ai_import_request.g.dart';

/// ApplyAiImportRequest
///
/// Properties:
/// * [acceptAsIs]
/// * [continuitySelections] - Reviewer resolutions of the wardrobe gaps Pass 2 surfaced (OpenSpec `ai-import-decision-outfit-continuity`). Each entry names a gap scene, the figure, and which of the candidates the preview offered for it to wear. The server validates every entry against the preview's own candidate list: a stale screen (409 `ai-import.apply-unknown-continuity-candidate`) is refused, never silently dropped. Old clients omit the field (serde default = empty), so their previews still apply — every gap simply stays without an outfit.
/// * [editDistance]
/// * [episodeGroups] - Per-episode-group targets (issue #581). Absent or empty → every draft row applies to `episode_id` (the single-episode flow). Each malformed shape answers its own registered code (issue #1047), so the apply card can name the offending group instead of the generic `domain.validation`: a group the preview does not carry is `409 ai-import.apply-unknown-episode-group`, a repeated ref `409 ai-import.apply-duplicate-episode-group`, two groups creating the same episode number `409 ai-import.apply-duplicate-create-number`, and a longer list than the preview has groups `422 ai-import.apply-episode-group-count-exceeded`. A create number already taken in the series is a `409 episode.number-already-exists` pre-check (#404 doctrine — the projection unique index stays authoritative).
/// * [episodeId] - Opaque identifier for an `Episode` aggregate.
/// * [mappings]
/// * [projectId] - Opaque identifier for a `Project` — the tenant-level production container.  `ProjectId` is an opaque UUIDv7 value type introduced by the `introduce-season-block-episode-hierarchy` change and renamed from `SeriesId` by issue #591 (ADR-035 D1/S1). The rename is **1:1**: the position, the UUIDv7 values and the tenant boundary are unchanged (ADR-035 B1) — only the production-form-specific *word* is gone, so the container no longer claims to be a TV show.  It remains a seam rather than an aggregate: every hierarchy entity (Season, Block, Episode) references it, but no `Project` aggregate exists yet. The children below it stay `Season`/`Block`/`Episode` until a second production form actually lands (ADR-035 D2/D3).  **Wire and storage spelling (issues #591 and #599).** The *type* is `#[serde(transparent)]` over `Uuid`, so a field typed `ProjectId` serializes as a bare UUID string. Issue #599 (ADR-035 S1, layer 3) renamed the projection columns and every wire-visible property/query parameter from `series_id` to `project_id`. Persisted *event payloads* deliberately keep the historical key — see the note on [`EventMetadata::project_id`].
/// * [shootingDays] - Per-shooting-day-group decisions (issue #706). Absent or empty → a preview carrying day groups is still appliable for its scenes, but the apply gate refuses while a referenced group has no decision (`409 ai-import.apply-missing-shooting-day-group` — same client-bug class as the episode groups). A day group the preview does not carry answers `409 ai-import.apply-unknown-shooting-day-group`, a repeated ref `409 ai-import.apply-duplicate-shooting-day-group`, and a list longer than the preview's group count `422 ai-import.apply-shooting-day-group-count-exceeded` (issue #1047). Old clients omit the field (serde default = empty), so previews stored before this change still apply when they carry no day metadata.
/// * [uncertaintyAcknowledgements] - Reviewer acknowledgements of blocking `field_ambiguity` uncertainties (issue #663). Acknowledge semantics: the listed ambiguity is accepted as-is and its row applies as extracted (`suggested_value` is display-only; correcting a wrong value happens post-apply via normal scene editing). Request-carried because a stored preview is an immutable payload blob. Every entry must reference a blocking uncertainty the preview actually carries; anything else answers `409 ai-import.apply-unknown-acknowledgement` with the S0 `scene_index` / `field` extensions naming the pair (issue #1047). A repeated `(scene_index, field)` pair is a no-op (issue #821): the list is set-shaped, the pair is the entire payload, and the existence check still runs on every entry, so a duplicate can never smuggle in an unknown pair. Refusing duplicates with the content-free `422 domain.validation` turned a valid apply into a dead end (the client emitted one entry per preview ENTRY). Old clients omit the field (serde default = empty), so previews stored before this change still apply.
@BuiltValue()
abstract class ApplyAiImportRequest
    implements Built<ApplyAiImportRequest, ApplyAiImportRequestBuilder> {
  @BuiltValueField(wireName: r'accept_as_is')
  bool get acceptAsIs;

  /// Reviewer resolutions of the wardrobe gaps Pass 2 surfaced (OpenSpec `ai-import-decision-outfit-continuity`). Each entry names a gap scene, the figure, and which of the candidates the preview offered for it to wear. The server validates every entry against the preview's own candidate list: a stale screen (409 `ai-import.apply-unknown-continuity-candidate`) is refused, never silently dropped. Old clients omit the field (serde default = empty), so their previews still apply — every gap simply stays without an outfit.
  @BuiltValueField(wireName: r'continuity_selections')
  BuiltList<OutfitContinuitySelection>? get continuitySelections;

  @BuiltValueField(wireName: r'edit_distance')
  int get editDistance;

  /// Per-episode-group targets (issue #581). Absent or empty → every draft row applies to `episode_id` (the single-episode flow). Each malformed shape answers its own registered code (issue #1047), so the apply card can name the offending group instead of the generic `domain.validation`: a group the preview does not carry is `409 ai-import.apply-unknown-episode-group`, a repeated ref `409 ai-import.apply-duplicate-episode-group`, two groups creating the same episode number `409 ai-import.apply-duplicate-create-number`, and a longer list than the preview has groups `422 ai-import.apply-episode-group-count-exceeded`. A create number already taken in the series is a `409 episode.number-already-exists` pre-check (#404 doctrine — the projection unique index stays authoritative).
  @BuiltValueField(wireName: r'episode_groups')
  BuiltList<ApplyEpisodeGroupRequest>? get episodeGroups;

  /// Opaque identifier for an `Episode` aggregate.
  @BuiltValueField(wireName: r'episode_id')
  String get episodeId;

  @BuiltValueField(wireName: r'mappings')
  BuiltList<ApplyMapping> get mappings;

  /// Opaque identifier for a `Project` — the tenant-level production container.  `ProjectId` is an opaque UUIDv7 value type introduced by the `introduce-season-block-episode-hierarchy` change and renamed from `SeriesId` by issue #591 (ADR-035 D1/S1). The rename is **1:1**: the position, the UUIDv7 values and the tenant boundary are unchanged (ADR-035 B1) — only the production-form-specific *word* is gone, so the container no longer claims to be a TV show.  It remains a seam rather than an aggregate: every hierarchy entity (Season, Block, Episode) references it, but no `Project` aggregate exists yet. The children below it stay `Season`/`Block`/`Episode` until a second production form actually lands (ADR-035 D2/D3).  **Wire and storage spelling (issues #591 and #599).** The *type* is `#[serde(transparent)]` over `Uuid`, so a field typed `ProjectId` serializes as a bare UUID string. Issue #599 (ADR-035 S1, layer 3) renamed the projection columns and every wire-visible property/query parameter from `series_id` to `project_id`. Persisted *event payloads* deliberately keep the historical key — see the note on [`EventMetadata::project_id`].
  @BuiltValueField(wireName: r'project_id')
  String? get projectId;

  /// Per-shooting-day-group decisions (issue #706). Absent or empty → a preview carrying day groups is still appliable for its scenes, but the apply gate refuses while a referenced group has no decision (`409 ai-import.apply-missing-shooting-day-group` — same client-bug class as the episode groups). A day group the preview does not carry answers `409 ai-import.apply-unknown-shooting-day-group`, a repeated ref `409 ai-import.apply-duplicate-shooting-day-group`, and a list longer than the preview's group count `422 ai-import.apply-shooting-day-group-count-exceeded` (issue #1047). Old clients omit the field (serde default = empty), so previews stored before this change still apply when they carry no day metadata.
  @BuiltValueField(wireName: r'shooting_days')
  BuiltList<ApplyShootingDayRequest>? get shootingDays;

  /// Reviewer acknowledgements of blocking `field_ambiguity` uncertainties (issue #663). Acknowledge semantics: the listed ambiguity is accepted as-is and its row applies as extracted (`suggested_value` is display-only; correcting a wrong value happens post-apply via normal scene editing). Request-carried because a stored preview is an immutable payload blob. Every entry must reference a blocking uncertainty the preview actually carries; anything else answers `409 ai-import.apply-unknown-acknowledgement` with the S0 `scene_index` / `field` extensions naming the pair (issue #1047). A repeated `(scene_index, field)` pair is a no-op (issue #821): the list is set-shaped, the pair is the entire payload, and the existence check still runs on every entry, so a duplicate can never smuggle in an unknown pair. Refusing duplicates with the content-free `422 domain.validation` turned a valid apply into a dead end (the client emitted one entry per preview ENTRY). Old clients omit the field (serde default = empty), so previews stored before this change still apply.
  @BuiltValueField(wireName: r'uncertainty_acknowledgements')
  BuiltList<UncertaintyAcknowledgement>? get uncertaintyAcknowledgements;

  ApplyAiImportRequest._();

  factory ApplyAiImportRequest([void updates(ApplyAiImportRequestBuilder b)]) =
      _$ApplyAiImportRequest;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(ApplyAiImportRequestBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<ApplyAiImportRequest> get serializer =>
      _$ApplyAiImportRequestSerializer();
}

class _$ApplyAiImportRequestSerializer
    implements PrimitiveSerializer<ApplyAiImportRequest> {
  @override
  final Iterable<Type> types = const [
    ApplyAiImportRequest,
    _$ApplyAiImportRequest
  ];

  @override
  final String wireName = r'ApplyAiImportRequest';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    ApplyAiImportRequest object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    yield r'accept_as_is';
    yield serializers.serialize(
      object.acceptAsIs,
      specifiedType: const FullType(bool),
    );
    if (object.continuitySelections != null) {
      yield r'continuity_selections';
      yield serializers.serialize(
        object.continuitySelections,
        specifiedType:
            const FullType(BuiltList, [FullType(OutfitContinuitySelection)]),
      );
    }
    yield r'edit_distance';
    yield serializers.serialize(
      object.editDistance,
      specifiedType: const FullType(int),
    );
    if (object.episodeGroups != null) {
      yield r'episode_groups';
      yield serializers.serialize(
        object.episodeGroups,
        specifiedType:
            const FullType(BuiltList, [FullType(ApplyEpisodeGroupRequest)]),
      );
    }
    yield r'episode_id';
    yield serializers.serialize(
      object.episodeId,
      specifiedType: const FullType(String),
    );
    yield r'mappings';
    yield serializers.serialize(
      object.mappings,
      specifiedType: const FullType(BuiltList, [FullType(ApplyMapping)]),
    );
    if (object.projectId != null) {
      yield r'project_id';
      yield serializers.serialize(
        object.projectId,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.shootingDays != null) {
      yield r'shooting_days';
      yield serializers.serialize(
        object.shootingDays,
        specifiedType:
            const FullType(BuiltList, [FullType(ApplyShootingDayRequest)]),
      );
    }
    if (object.uncertaintyAcknowledgements != null) {
      yield r'uncertainty_acknowledgements';
      yield serializers.serialize(
        object.uncertaintyAcknowledgements,
        specifiedType:
            const FullType(BuiltList, [FullType(UncertaintyAcknowledgement)]),
      );
    }
  }

  @override
  Object serialize(
    Serializers serializers,
    ApplyAiImportRequest object, {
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
    required ApplyAiImportRequestBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'accept_as_is':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(bool),
          ) as bool;
          result.acceptAsIs = valueDes;
          break;
        case r'continuity_selections':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(
                BuiltList, [FullType(OutfitContinuitySelection)]),
          ) as BuiltList<OutfitContinuitySelection>?;
          if (valueDes == null) continue;
          result.continuitySelections.replace(valueDes);
          break;
        case r'edit_distance':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.editDistance = valueDes;
          break;
        case r'episode_groups':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(
                BuiltList, [FullType(ApplyEpisodeGroupRequest)]),
          ) as BuiltList<ApplyEpisodeGroupRequest>?;
          if (valueDes == null) continue;
          result.episodeGroups.replace(valueDes);
          break;
        case r'episode_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.episodeId = valueDes;
          break;
        case r'mappings':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(BuiltList, [FullType(ApplyMapping)]),
          ) as BuiltList<ApplyMapping>;
          result.mappings.replace(valueDes);
          break;
        case r'project_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.projectId = valueDes;
          break;
        case r'shooting_days':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(
                BuiltList, [FullType(ApplyShootingDayRequest)]),
          ) as BuiltList<ApplyShootingDayRequest>?;
          if (valueDes == null) continue;
          result.shootingDays.replace(valueDes);
          break;
        case r'uncertainty_acknowledgements':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(
                BuiltList, [FullType(UncertaintyAcknowledgement)]),
          ) as BuiltList<UncertaintyAcknowledgement>?;
          if (valueDes == null) continue;
          result.uncertaintyAcknowledgements.replace(valueDes);
          break;
        default:
          unhandled.add(key);
          unhandled.add(value);
          break;
      }
    }
  }

  @override
  ApplyAiImportRequest deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = ApplyAiImportRequestBuilder();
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
