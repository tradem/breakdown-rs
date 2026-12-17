// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'update_scene_outfit_beat_request.g.dart';

/// Request body for updating a outfit beat in place at the path-addressed `(character_id, order)` (issue #546).
///
/// Properties:
/// * [note]
/// * [outfitId]
/// * [version] - Aggregate version for optimistic locking.  The canonical version contract is **1-based**: `AggregateVersion::INITIAL = 1`, and every mutation increments the version by one.  The SierraDB stream version (0-based) is an infrastructure-internal detail. The translation rule is: `domain_version = stream_version + 1` (and inversely `stream_version = domain_version - 1`) which is performed exclusively inside `crates::infra` at the `*Commands` adapter boundary. `core` does not reference `stream_version`, `ExpectedVersion`, or `CurrentVersion`.
@BuiltValue()
abstract class UpdateSceneOutfitBeatRequest
    implements
        Built<UpdateSceneOutfitBeatRequest,
            UpdateSceneOutfitBeatRequestBuilder> {
  @BuiltValueField(wireName: r'note')
  String? get note;

  @BuiltValueField(wireName: r'outfit_id')
  String get outfitId;

  /// Aggregate version for optimistic locking.  The canonical version contract is **1-based**: `AggregateVersion::INITIAL = 1`, and every mutation increments the version by one.  The SierraDB stream version (0-based) is an infrastructure-internal detail. The translation rule is: `domain_version = stream_version + 1` (and inversely `stream_version = domain_version - 1`) which is performed exclusively inside `crates::infra` at the `*Commands` adapter boundary. `core` does not reference `stream_version`, `ExpectedVersion`, or `CurrentVersion`.
  @BuiltValueField(wireName: r'version')
  int get version;

  UpdateSceneOutfitBeatRequest._();

  factory UpdateSceneOutfitBeatRequest(
          [void updates(UpdateSceneOutfitBeatRequestBuilder b)]) =
      _$UpdateSceneOutfitBeatRequest;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(UpdateSceneOutfitBeatRequestBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<UpdateSceneOutfitBeatRequest> get serializer =>
      _$UpdateSceneOutfitBeatRequestSerializer();
}

class _$UpdateSceneOutfitBeatRequestSerializer
    implements PrimitiveSerializer<UpdateSceneOutfitBeatRequest> {
  @override
  final Iterable<Type> types = const [
    UpdateSceneOutfitBeatRequest,
    _$UpdateSceneOutfitBeatRequest
  ];

  @override
  final String wireName = r'UpdateSceneOutfitBeatRequest';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    UpdateSceneOutfitBeatRequest object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    if (object.note != null) {
      yield r'note';
      yield serializers.serialize(
        object.note,
        specifiedType: const FullType.nullable(String),
      );
    }
    yield r'outfit_id';
    yield serializers.serialize(
      object.outfitId,
      specifiedType: const FullType(String),
    );
    yield r'version';
    yield serializers.serialize(
      object.version,
      specifiedType: const FullType(int),
    );
  }

  @override
  Object serialize(
    Serializers serializers,
    UpdateSceneOutfitBeatRequest object, {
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
    required UpdateSceneOutfitBeatRequestBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'note':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType.nullable(String),
          ) as String?;
          if (valueDes == null) continue;
          result.note = valueDes;
          break;
        case r'outfit_id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.outfitId = valueDes;
          break;
        case r'version':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.version = valueDes;
          break;
        default:
          unhandled.add(key);
          unhandled.add(value);
          break;
      }
    }
  }

  @override
  UpdateSceneOutfitBeatRequest deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = UpdateSceneOutfitBeatRequestBuilder();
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
