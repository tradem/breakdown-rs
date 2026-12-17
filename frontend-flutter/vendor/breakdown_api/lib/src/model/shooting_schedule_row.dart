// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:built_collection/built_collection.dart';
import 'package:breakdown_api/src/model/date.dart';
import 'package:breakdown_api/src/model/schedule_cast_member.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'shooting_schedule_row.g.dart';

/// ShootingScheduleRow
///
/// Properties:
/// * [castRefs] - Cast references on this row that matched an entry in [`ShootingSchedule::cast_legend`] (ADR-041 `D6`, issue #960). Unknown codes are dropped rather than guessed.
/// * [date]
/// * [episodeNumber] - The episode half of a dot-separated `<Episode>.<Scene>` schedule reference (`\"294.10\"` → `Some(294)`, plain `\"10\"` → `None`) — issue #721. Additive on the wire: previews stored before this field existed still deserialize.
/// * [location]
/// * [order]
/// * [rowRef]
/// * [sceneNumber]
/// * [shootingDayLabel]
/// * [shootingDayScore] - Hybrid quality score of this row's day assignment (issue #722), aggregated per `DraftShootingDay` group on the script path. `None` without a decision model / failed pass. Additive on the wire.
/// * [shotSuffix] - Trailing alphabetic shot suffix on a pick-up/insert reference (`\"300.37N\"` → `Some(\"N\")`, `\"294.10\"` → `None` — issue #960).
@BuiltValue()
abstract class ShootingScheduleRow
    implements Built<ShootingScheduleRow, ShootingScheduleRowBuilder> {
  /// Cast references on this row that matched an entry in [`ShootingSchedule::cast_legend`] (ADR-041 `D6`, issue #960). Unknown codes are dropped rather than guessed.
  @BuiltValueField(wireName: r'cast_refs')
  BuiltList<ScheduleCastMember>? get castRefs;

  @BuiltValueField(wireName: r'date')
  Date? get date;

  /// The episode half of a dot-separated `<Episode>.<Scene>` schedule reference (`\"294.10\"` → `Some(294)`, plain `\"10\"` → `None`) — issue #721. Additive on the wire: previews stored before this field existed still deserialize.
  @BuiltValueField(wireName: r'episode_number')
  int? get episodeNumber;

  @BuiltValueField(wireName: r'location')
  String? get location;

  @BuiltValueField(wireName: r'order')
  int? get order;

  @BuiltValueField(wireName: r'row_ref')
  String get rowRef;

  @BuiltValueField(wireName: r'scene_number')
  int? get sceneNumber;

  @BuiltValueField(wireName: r'shooting_day_label')
  String? get shootingDayLabel;

  /// Hybrid quality score of this row's day assignment (issue #722), aggregated per `DraftShootingDay` group on the script path. `None` without a decision model / failed pass. Additive on the wire.
  @BuiltValueField(wireName: r'shooting_day_score')
  double? get shootingDayScore;

  /// Trailing alphabetic shot suffix on a pick-up/insert reference (`\"300.37N\"` → `Some(\"N\")`, `\"294.10\"` → `None` — issue #960).
  @BuiltValueField(wireName: r'shot_suffix')
  String? get shotSuffix;

  ShootingScheduleRow._();

  factory ShootingScheduleRow([void updates(ShootingScheduleRowBuilder b)]) =
      _$ShootingScheduleRow;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(ShootingScheduleRowBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<ShootingScheduleRow> get serializer =>
      _$ShootingScheduleRowSerializer();
}

class _$ShootingScheduleRowSerializer
    implements PrimitiveSerializer<ShootingScheduleRow> {
  @override
  final Iterable<Type> types = const [
    ShootingScheduleRow,
    _$ShootingScheduleRow
  ];

  @override
  final String wireName = r'ShootingScheduleRow';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    ShootingScheduleRow object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    if (object.castRefs != null) {
      yield r'cast_refs';
      yield serializers.serialize(
        object.castRefs,
        specifiedType:
            const FullType(BuiltList, [FullType(ScheduleCastMember)]),
      );
    }
    if (object.date != null) {
      yield r'date';
      yield serializers.serialize(
        object.date,
        specifiedType: const FullType.nullable(Date),
      );
    }
    if (object.episodeNumber != null) {
      yield r'episode_number';
      yield serializers.serialize(
        object.episodeNumber,
        specifiedType: const FullType.nullable(int),
      );
    }
    if (object.location != null) {
      yield r'location';
      yield serializers.serialize(
        object.location,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.order != null) {
      yield r'order';
      yield serializers.serialize(
        object.order,
        specifiedType: const FullType.nullable(int),
      );
    }
    yield r'row_ref';
    yield serializers.serialize(
      object.rowRef,
      specifiedType: const FullType(String),
    );
    if (object.sceneNumber != null) {
      yield r'scene_number';
      yield serializers.serialize(
        object.sceneNumber,
        specifiedType: const FullType.nullable(int),
      );
    }
    if (object.shootingDayLabel != null) {
      yield r'shooting_day_label';
      yield serializers.serialize(
        object.shootingDayLabel,
        specifiedType: const FullType.nullable(String),
      );
    }
    if (object.shootingDayScore != null) {
      yield r'shooting_day_score';
      yield serializers.serialize(
        object.shootingDayScore,
        specifiedType: const FullType.nullable(double),
      );
    }
    if (object.shotSuffix != null) {
      yield r'shot_suffix';
      yield serializers.serialize(
        object.shotSuffix,
        specifiedType: const FullType.nullable(String),
      );
    }
  }

  @override
  Object serialize(
    Serializers serializers,
    ShootingScheduleRow object, {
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
    required ShootingScheduleRowBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'cast_refs':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(
                BuiltList, [FullType(ScheduleCastMember)]),
          ) as BuiltList<ScheduleCastMember>?;
          if (valueDes == null) continue;
          result.castRefs.replace(valueDes);
          break;
        case r'date':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(Date),
          ) as Date?;
          if (valueDes == null) continue;
          result.date = valueDes;
          break;
        case r'episode_number':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(int),
          ) as int?;
          if (valueDes == null) continue;
          result.episodeNumber = valueDes;
          break;
        case r'location':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.location = valueDes;
          break;
        case r'order':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(int),
          ) as int?;
          if (valueDes == null) continue;
          result.order = valueDes;
          break;
        case r'row_ref':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.rowRef = valueDes;
          break;
        case r'scene_number':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(int),
          ) as int?;
          if (valueDes == null) continue;
          result.sceneNumber = valueDes;
          break;
        case r'shooting_day_label':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.shootingDayLabel = valueDes;
          break;
        case r'shooting_day_score':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(double),
          ) as double?;
          if (valueDes == null) continue;
          result.shootingDayScore = valueDes;
          break;
        case r'shot_suffix':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.shotSuffix = valueDes;
          break;
        default:
          unhandled.add(key);
          unhandled.add(value);
          break;
      }
    }
  }

  @override
  ShootingScheduleRow deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = ShootingScheduleRowBuilder();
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
