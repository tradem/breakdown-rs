// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:breakdown_api/src/model/character_category.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'update_character_category_request.g.dart';

/// UpdateCharacterCategoryRequest
///
/// Properties:
/// * [category]
/// * [version] - Aggregate version for optimistic locking.  The canonical version contract is **1-based**: `AggregateVersion::INITIAL = 1`, and every mutation increments the version by one.  The SierraDB stream version (0-based) is an infrastructure-internal detail. The translation rule is: `domain_version = stream_version + 1` (and inversely `stream_version = domain_version - 1`) which is performed exclusively inside `crates::infra` at the `*Commands` adapter boundary. `core` does not reference `stream_version`, `ExpectedVersion`, or `CurrentVersion`.
@BuiltValue()
abstract class UpdateCharacterCategoryRequest
    implements
        Built<UpdateCharacterCategoryRequest,
            UpdateCharacterCategoryRequestBuilder> {
  @BuiltValueField(wireName: r'category')
  CharacterCategory get category;
  // enum categoryEnum {  main_cast,  guest,  extra,  };

  /// Aggregate version for optimistic locking.  The canonical version contract is **1-based**: `AggregateVersion::INITIAL = 1`, and every mutation increments the version by one.  The SierraDB stream version (0-based) is an infrastructure-internal detail. The translation rule is: `domain_version = stream_version + 1` (and inversely `stream_version = domain_version - 1`) which is performed exclusively inside `crates::infra` at the `*Commands` adapter boundary. `core` does not reference `stream_version`, `ExpectedVersion`, or `CurrentVersion`.
  @BuiltValueField(wireName: r'version')
  int get version;

  UpdateCharacterCategoryRequest._();

  factory UpdateCharacterCategoryRequest(
          [void updates(UpdateCharacterCategoryRequestBuilder b)]) =
      _$UpdateCharacterCategoryRequest;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(UpdateCharacterCategoryRequestBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<UpdateCharacterCategoryRequest> get serializer =>
      _$UpdateCharacterCategoryRequestSerializer();
}

class _$UpdateCharacterCategoryRequestSerializer
    implements PrimitiveSerializer<UpdateCharacterCategoryRequest> {
  @override
  final Iterable<Type> types = const [
    UpdateCharacterCategoryRequest,
    _$UpdateCharacterCategoryRequest
  ];

  @override
  final String wireName = r'UpdateCharacterCategoryRequest';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    UpdateCharacterCategoryRequest object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    yield r'category';
    yield serializers.serialize(
      object.category,
      specifiedType: const FullType(CharacterCategory),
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
    UpdateCharacterCategoryRequest object, {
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
    required UpdateCharacterCategoryRequestBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'category':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(CharacterCategory),
          ) as CharacterCategory;
          result.category = valueDes;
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
  UpdateCharacterCategoryRequest deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = UpdateCharacterCategoryRequestBuilder();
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
