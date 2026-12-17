// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:built_collection/built_collection.dart';
import 'package:breakdown_api/src/model/completeness_gap.dart';
import 'package:breakdown_api/src/model/applied_episode.dart';
import 'package:breakdown_api/src/model/unapplied_outfit.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'apply_import_summary.g.dart';

/// The counters a finished apply run leaves behind (issues #762, #899).  This is the `POST /ai-import/jobs/{id}/apply` response body of releases before #899 moved it: the run now dispatches (`202 ApplyRunAccepted`) and the outcome is persisted on the run slot, served by the apply stream's terminal frame and by `GET /ai-import/jobs/{id}` (design D4). The type keeps the wire field names it always had.
///
/// Properties:
/// * [appliedCount]
/// * [appliedEpisodes] - The episodes THIS request dispatched rows into, each with its own row count (issue #763).
/// * [completenessRecorded] - Whether a completeness verdict was RECORDED for this run (issue #1045).  The list above is additive (`serde(default)`), so a summary persisted by a release before the verdict existed deserializes with an EMPTY list — the same value a measured, complete run carries. Without this flag the two are indistinguishable, and a historical row would claim a verdict nobody computed (CodeRabbit review, PR #1059).  `true` for every summary this code base writes (both apply paths set it explicitly, and a test pins that); `false` only for a legacy row. [`Self::is_complete`] requires it, so \"not measured\" never reads as \"complete\".
/// * [createdCharacters] - Figures the script apply created. A figure named by several draft rows is created once, so this is not `applied_count`-related. `0` for a schedule apply, which has no figures.
/// * [createdDays]
/// * [createdEpisodes] - Episodes the script apply created for draft episode groups the reviewer mapped to a NEW episode (issue #581). `0` for a schedule apply.
/// * [createdOutfitBeats] - Outfit BEATS this apply appended to the row scenes' streams (issue #546 §5.8) — counted separately from [`Self::created_outfits`], because a CONTINUATION row (OpenSpec `ai-import-decision-outfit-continuity`, D3) creates no look at all: it appends a beat referencing a look an earlier apply created. Without this counter such an apply looks like a no-op, and a replay that re-appends every continued beat is indistinguishable from a correct idempotent replay (CodeRabbit review, PR #1072).  A settled beat (already present from an earlier apply) is not counted again, so the value is what THIS run wrote. `0` for a schedule apply, which appends no beats.
/// * [createdOutfits] - Outfits the script apply created — one look per accepted outfit row, bound to its figure and referencing the pieces above.
/// * [createdPieces] - Fundus pieces the script apply created — the garments of the extracted outfits.
/// * [plannedCharacterAssignments] - Scene→figure links this apply made — one `AssignCharacter` per figure of every applied row.  Distinct from [`Self::created_characters`], which counts the figures THEMSELVES: a figure named by ten rows is one character and ten links. `CreateScene` emits its event with an EMPTY cast and the assignments are separate commands, so a caller that sees the scene row has no evidence that its cast projected — this count is that evidence (CodeRabbit review, PR #1072). `0` for a schedule apply.
/// * [plannedSceneShoots]
/// * [skippedDayGroups] - Day groups the reviewer rejected — their rows applied unscheduled (issue #706). Reported so the reviewer sees the deliberate omission, never a silent one.
/// * [unappliedOutfits] - Outfit rows that were **not** fully applied, each with the reason. An apply that created a piece but could not assemble the look reports the row here while `created_pieces` still counts the pieces — a partially applied row must never look like a fully applied one.  An **empty** list is not a completeness signal (issue #1045): it only records looks the extraction produced and the apply could not bind, so a figure the extraction never dressed leaves no entry. Read [`Self::unresolved_completeness`] — and [`Self::is_complete`] — for the verdict.
/// * [unresolvedCompleteness] - The completeness verdict of a script apply (issue #1045): every accepted scene that applies without a synopsis, without cast, with a cast member that has no look, or without a shooting-day assignment. `[]` is the only value that means \"complete\"; a non-empty list on a `Succeeded` outcome is the machine-readable \"applied, but not complete\" and must never be rendered as a clean success. Empty for a schedule apply, which writes no scenes of its own.  An empty list is only evidence of completeness when [`Self::completeness_recorded`] is `true` — see there.
@BuiltValue()
abstract class ApplyImportSummary
    implements Built<ApplyImportSummary, ApplyImportSummaryBuilder> {
  @BuiltValueField(wireName: r'applied_count')
  int get appliedCount;

  /// The episodes THIS request dispatched rows into, each with its own row count (issue #763).
  @BuiltValueField(wireName: r'applied_episodes')
  BuiltList<AppliedEpisode>? get appliedEpisodes;

  /// Whether a completeness verdict was RECORDED for this run (issue #1045).  The list above is additive (`serde(default)`), so a summary persisted by a release before the verdict existed deserializes with an EMPTY list — the same value a measured, complete run carries. Without this flag the two are indistinguishable, and a historical row would claim a verdict nobody computed (CodeRabbit review, PR #1059).  `true` for every summary this code base writes (both apply paths set it explicitly, and a test pins that); `false` only for a legacy row. [`Self::is_complete`] requires it, so \"not measured\" never reads as \"complete\".
  @BuiltValueField(wireName: r'completeness_recorded')
  bool? get completenessRecorded;

  /// Figures the script apply created. A figure named by several draft rows is created once, so this is not `applied_count`-related. `0` for a schedule apply, which has no figures.
  @BuiltValueField(wireName: r'created_characters')
  int get createdCharacters;

  @BuiltValueField(wireName: r'created_days')
  int get createdDays;

  /// Episodes the script apply created for draft episode groups the reviewer mapped to a NEW episode (issue #581). `0` for a schedule apply.
  @BuiltValueField(wireName: r'created_episodes')
  int get createdEpisodes;

  /// Outfit BEATS this apply appended to the row scenes' streams (issue #546 §5.8) — counted separately from [`Self::created_outfits`], because a CONTINUATION row (OpenSpec `ai-import-decision-outfit-continuity`, D3) creates no look at all: it appends a beat referencing a look an earlier apply created. Without this counter such an apply looks like a no-op, and a replay that re-appends every continued beat is indistinguishable from a correct idempotent replay (CodeRabbit review, PR #1072).  A settled beat (already present from an earlier apply) is not counted again, so the value is what THIS run wrote. `0` for a schedule apply, which appends no beats.
  @BuiltValueField(wireName: r'created_outfit_beats')
  int? get createdOutfitBeats;

  /// Outfits the script apply created — one look per accepted outfit row, bound to its figure and referencing the pieces above.
  @BuiltValueField(wireName: r'created_outfits')
  int get createdOutfits;

  /// Fundus pieces the script apply created — the garments of the extracted outfits.
  @BuiltValueField(wireName: r'created_pieces')
  int get createdPieces;

  /// Scene→figure links this apply made — one `AssignCharacter` per figure of every applied row.  Distinct from [`Self::created_characters`], which counts the figures THEMSELVES: a figure named by ten rows is one character and ten links. `CreateScene` emits its event with an EMPTY cast and the assignments are separate commands, so a caller that sees the scene row has no evidence that its cast projected — this count is that evidence (CodeRabbit review, PR #1072). `0` for a schedule apply.
  @BuiltValueField(wireName: r'planned_character_assignments')
  int? get plannedCharacterAssignments;

  @BuiltValueField(wireName: r'planned_scene_shoots')
  int get plannedSceneShoots;

  /// Day groups the reviewer rejected — their rows applied unscheduled (issue #706). Reported so the reviewer sees the deliberate omission, never a silent one.
  @BuiltValueField(wireName: r'skipped_day_groups')
  BuiltList<String>? get skippedDayGroups;

  /// Outfit rows that were **not** fully applied, each with the reason. An apply that created a piece but could not assemble the look reports the row here while `created_pieces` still counts the pieces — a partially applied row must never look like a fully applied one.  An **empty** list is not a completeness signal (issue #1045): it only records looks the extraction produced and the apply could not bind, so a figure the extraction never dressed leaves no entry. Read [`Self::unresolved_completeness`] — and [`Self::is_complete`] — for the verdict.
  @BuiltValueField(wireName: r'unapplied_outfits')
  BuiltList<UnappliedOutfit>? get unappliedOutfits;

  /// The completeness verdict of a script apply (issue #1045): every accepted scene that applies without a synopsis, without cast, with a cast member that has no look, or without a shooting-day assignment. `[]` is the only value that means \"complete\"; a non-empty list on a `Succeeded` outcome is the machine-readable \"applied, but not complete\" and must never be rendered as a clean success. Empty for a schedule apply, which writes no scenes of its own.  An empty list is only evidence of completeness when [`Self::completeness_recorded`] is `true` — see there.
  @BuiltValueField(wireName: r'unresolved_completeness')
  BuiltList<CompletenessGap>? get unresolvedCompleteness;

  ApplyImportSummary._();

  factory ApplyImportSummary([void updates(ApplyImportSummaryBuilder b)]) =
      _$ApplyImportSummary;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(ApplyImportSummaryBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<ApplyImportSummary> get serializer =>
      _$ApplyImportSummarySerializer();
}

class _$ApplyImportSummarySerializer
    implements PrimitiveSerializer<ApplyImportSummary> {
  @override
  final Iterable<Type> types = const [ApplyImportSummary, _$ApplyImportSummary];

  @override
  final String wireName = r'ApplyImportSummary';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    ApplyImportSummary object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    yield r'applied_count';
    yield serializers.serialize(
      object.appliedCount,
      specifiedType: const FullType(int),
    );
    if (object.appliedEpisodes != null) {
      yield r'applied_episodes';
      yield serializers.serialize(
        object.appliedEpisodes,
        specifiedType: const FullType(BuiltList, [FullType(AppliedEpisode)]),
      );
    }
    if (object.completenessRecorded != null) {
      yield r'completeness_recorded';
      yield serializers.serialize(
        object.completenessRecorded,
        specifiedType: const FullType(bool),
      );
    }
    yield r'created_characters';
    yield serializers.serialize(
      object.createdCharacters,
      specifiedType: const FullType(int),
    );
    yield r'created_days';
    yield serializers.serialize(
      object.createdDays,
      specifiedType: const FullType(int),
    );
    yield r'created_episodes';
    yield serializers.serialize(
      object.createdEpisodes,
      specifiedType: const FullType(int),
    );
    if (object.createdOutfitBeats != null) {
      yield r'created_outfit_beats';
      yield serializers.serialize(
        object.createdOutfitBeats,
        specifiedType: const FullType(int),
      );
    }
    yield r'created_outfits';
    yield serializers.serialize(
      object.createdOutfits,
      specifiedType: const FullType(int),
    );
    yield r'created_pieces';
    yield serializers.serialize(
      object.createdPieces,
      specifiedType: const FullType(int),
    );
    if (object.plannedCharacterAssignments != null) {
      yield r'planned_character_assignments';
      yield serializers.serialize(
        object.plannedCharacterAssignments,
        specifiedType: const FullType(int),
      );
    }
    yield r'planned_scene_shoots';
    yield serializers.serialize(
      object.plannedSceneShoots,
      specifiedType: const FullType(int),
    );
    if (object.skippedDayGroups != null) {
      yield r'skipped_day_groups';
      yield serializers.serialize(
        object.skippedDayGroups,
        specifiedType: const FullType(BuiltList, [FullType(String)]),
      );
    }
    if (object.unappliedOutfits != null) {
      yield r'unapplied_outfits';
      yield serializers.serialize(
        object.unappliedOutfits,
        specifiedType: const FullType(BuiltList, [FullType(UnappliedOutfit)]),
      );
    }
    if (object.unresolvedCompleteness != null) {
      yield r'unresolved_completeness';
      yield serializers.serialize(
        object.unresolvedCompleteness,
        specifiedType: const FullType(BuiltList, [FullType(CompletenessGap)]),
      );
    }
  }

  @override
  Object serialize(
    Serializers serializers,
    ApplyImportSummary object, {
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
    required ApplyImportSummaryBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'applied_count':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.appliedCount = valueDes;
          break;
        case r'applied_episodes':
          final valueDes = serializers.deserialize(
            value,
            specifiedType:
                const FullType.nullable(BuiltList, [FullType(AppliedEpisode)]),
          ) as BuiltList<AppliedEpisode>?;
          if (valueDes == null) continue;
          result.appliedEpisodes.replace(valueDes);
          break;
        case r'completeness_recorded':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(bool),
          ) as bool?;
          if (valueDes == null) continue;
          result.completenessRecorded = valueDes;
          break;
        case r'created_characters':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.createdCharacters = valueDes;
          break;
        case r'created_days':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.createdDays = valueDes;
          break;
        case r'created_episodes':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.createdEpisodes = valueDes;
          break;
        case r'created_outfit_beats':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(int),
          ) as int?;
          if (valueDes == null) continue;
          result.createdOutfitBeats = valueDes;
          break;
        case r'created_outfits':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.createdOutfits = valueDes;
          break;
        case r'created_pieces':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.createdPieces = valueDes;
          break;
        case r'planned_character_assignments':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(int),
          ) as int?;
          if (valueDes == null) continue;
          result.plannedCharacterAssignments = valueDes;
          break;
        case r'planned_scene_shoots':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.plannedSceneShoots = valueDes;
          break;
        case r'skipped_day_groups':
          final valueDes = serializers.deserialize(
            value,
            specifiedType:
                const FullType.nullable(BuiltList, [FullType(String)]),
          ) as BuiltList<String>?;
          if (valueDes == null) continue;
          result.skippedDayGroups.replace(valueDes);
          break;
        case r'unapplied_outfits':
          final valueDes = serializers.deserialize(
            value,
            specifiedType:
                const FullType.nullable(BuiltList, [FullType(UnappliedOutfit)]),
          ) as BuiltList<UnappliedOutfit>?;
          if (valueDes == null) continue;
          result.unappliedOutfits.replace(valueDes);
          break;
        case r'unresolved_completeness':
          final valueDes = serializers.deserialize(
            value,
            specifiedType:
                const FullType.nullable(BuiltList, [FullType(CompletenessGap)]),
          ) as BuiltList<CompletenessGap>?;
          if (valueDes == null) continue;
          result.unresolvedCompleteness.replace(valueDes);
          break;
        default:
          unhandled.add(key);
          unhandled.add(value);
          break;
      }
    }
  }

  @override
  ApplyImportSummary deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = ApplyImportSummaryBuilder();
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
