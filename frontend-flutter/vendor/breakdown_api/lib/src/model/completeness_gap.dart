// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:built_collection/built_collection.dart';
import 'package:breakdown_api/src/model/completeness_character.dart';
import 'package:breakdown_api/src/model/outfit_continuity_candidate.dart';
import 'package:breakdown_api/src/model/completeness_field.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'completeness_gap.g.dart';

/// One item of the completeness contract a fully accepted apply did not satisfy.  Every gap names the row it belongs to and the field it violates, so a failure report can be acted on without SQL access or a projection dump — the requirement the acceptance harness is built around (issue #1045).
///
/// Properties:
/// * [character] - The figure the gap belongs to — `Some` exactly for [`CompletenessField::CastLook`].
/// * [draftRef] - The preview row's stable mapping reference ([`super::preview::draft_row_ref`]).
/// * [field]
/// * [offeredCandidates] - For [`CompletenessField::CastLook`]: the candidate kinds the preview offered for this gap, in offer order. Empty means the server had nothing script-grounded to offer, so the reviewer could not have resolved it — the distinction between \"left unselected\" and \"unresolvable\" is what makes the gap actionable instead of an accusation.
/// * [offeredForReview] - Whether the preview offered this gap for review at all (the figure has no extracted look). Since issue #1108 every undressed cast figure is surfaced, so `false` with [`CompletenessField::CastLook`] means the preview and the plan row set drifted apart — the failure mode of issue #1045. An empty `offered_candidates` list on an offered gap is still the unresolvable signal (no prior look and no scene location to derive one from).
/// * [sceneNumber] - The document's own scene number, when the row carries one.
@BuiltValue()
abstract class CompletenessGap
    implements Built<CompletenessGap, CompletenessGapBuilder> {
  /// The figure the gap belongs to — `Some` exactly for [`CompletenessField::CastLook`].
  @BuiltValueField(wireName: r'character')
  CompletenessCharacter? get character;

  /// The preview row's stable mapping reference ([`super::preview::draft_row_ref`]).
  @BuiltValueField(wireName: r'draft_ref')
  String get draftRef;

  @BuiltValueField(wireName: r'field')
  CompletenessField get field;
  // enum fieldEnum {  synopsis,  cast,  cast_look,  shooting_day,  };

  /// For [`CompletenessField::CastLook`]: the candidate kinds the preview offered for this gap, in offer order. Empty means the server had nothing script-grounded to offer, so the reviewer could not have resolved it — the distinction between \"left unselected\" and \"unresolvable\" is what makes the gap actionable instead of an accusation.
  @BuiltValueField(wireName: r'offered_candidates')
  BuiltList<OutfitContinuityCandidate>? get offeredCandidates;

  /// Whether the preview offered this gap for review at all (the figure has no extracted look). Since issue #1108 every undressed cast figure is surfaced, so `false` with [`CompletenessField::CastLook`] means the preview and the plan row set drifted apart — the failure mode of issue #1045. An empty `offered_candidates` list on an offered gap is still the unresolvable signal (no prior look and no scene location to derive one from).
  @BuiltValueField(wireName: r'offered_for_review')
  bool? get offeredForReview;

  /// The document's own scene number, when the row carries one.
  @BuiltValueField(wireName: r'scene_number')
  int? get sceneNumber;

  CompletenessGap._();

  factory CompletenessGap([void updates(CompletenessGapBuilder b)]) =
      _$CompletenessGap;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(CompletenessGapBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<CompletenessGap> get serializer =>
      _$CompletenessGapSerializer();
}

class _$CompletenessGapSerializer
    implements PrimitiveSerializer<CompletenessGap> {
  @override
  final Iterable<Type> types = const [CompletenessGap, _$CompletenessGap];

  @override
  final String wireName = r'CompletenessGap';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    CompletenessGap object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    if (object.character != null) {
      yield r'character';
      yield serializers.serialize(
        object.character,
        specifiedType: const FullType.nullable(CompletenessCharacter),
      );
    }
    yield r'draft_ref';
    yield serializers.serialize(
      object.draftRef,
      specifiedType: const FullType(String),
    );
    yield r'field';
    yield serializers.serialize(
      object.field,
      specifiedType: const FullType(CompletenessField),
    );
    if (object.offeredCandidates != null) {
      yield r'offered_candidates';
      yield serializers.serialize(
        object.offeredCandidates,
        specifiedType:
            const FullType(BuiltList, [FullType(OutfitContinuityCandidate)]),
      );
    }
    if (object.offeredForReview != null) {
      yield r'offered_for_review';
      yield serializers.serialize(
        object.offeredForReview,
        specifiedType: const FullType(bool),
      );
    }
    if (object.sceneNumber != null) {
      yield r'scene_number';
      yield serializers.serialize(
        object.sceneNumber,
        specifiedType: const FullType.nullable(int),
      );
    }
  }

  @override
  Object serialize(
    Serializers serializers,
    CompletenessGap object, {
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
    required CompletenessGapBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'character':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(CompletenessCharacter),
          ) as CompletenessCharacter?;
          if (valueDes == null) continue;
          result.character.replace(valueDes);
          break;
        case r'draft_ref':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.draftRef = valueDes;
          break;
        case r'field':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(CompletenessField),
          ) as CompletenessField;
          result.field = valueDes;
          break;
        case r'offered_candidates':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(
                BuiltList, [FullType(OutfitContinuityCandidate)]),
          ) as BuiltList<OutfitContinuityCandidate>?;
          if (valueDes == null) continue;
          result.offeredCandidates.replace(valueDes);
          break;
        case r'offered_for_review':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(bool),
          ) as bool?;
          if (valueDes == null) continue;
          result.offeredForReview = valueDes;
          break;
        case r'scene_number':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(int),
          ) as int?;
          if (valueDes == null) continue;
          result.sceneNumber = valueDes;
          break;
        default:
          unhandled.add(key);
          unhandled.add(value);
          break;
      }
    }
  }

  @override
  CompletenessGap deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = CompletenessGapBuilder();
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
