// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'completeness_character.g.dart';

/// The figure a [`CompletenessField::CastLook`] gap belongs to.
///
/// Properties:
/// * [identity] - Preview-wide identity key ([`super::preview::character_identity`]).
/// * [name] - The figure's name as the document wrote it (display only).
@BuiltValue()
abstract class CompletenessCharacter
    implements Built<CompletenessCharacter, CompletenessCharacterBuilder> {
  /// Preview-wide identity key ([`super::preview::character_identity`]).
  @BuiltValueField(wireName: r'identity')
  String get identity;

  /// The figure's name as the document wrote it (display only).
  @BuiltValueField(wireName: r'name')
  String get name;

  CompletenessCharacter._();

  factory CompletenessCharacter(
      [void updates(CompletenessCharacterBuilder b)]) = _$CompletenessCharacter;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(CompletenessCharacterBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<CompletenessCharacter> get serializer =>
      _$CompletenessCharacterSerializer();
}

class _$CompletenessCharacterSerializer
    implements PrimitiveSerializer<CompletenessCharacter> {
  @override
  final Iterable<Type> types = const [
    CompletenessCharacter,
    _$CompletenessCharacter
  ];

  @override
  final String wireName = r'CompletenessCharacter';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    CompletenessCharacter object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    yield r'identity';
    yield serializers.serialize(
      object.identity,
      specifiedType: const FullType(String),
    );
    yield r'name';
    yield serializers.serialize(
      object.name,
      specifiedType: const FullType(String),
    );
  }

  @override
  Object serialize(
    Serializers serializers,
    CompletenessCharacter object, {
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
    required CompletenessCharacterBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'identity':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.identity = valueDes;
          break;
        case r'name':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.name = valueDes;
          break;
        default:
          unhandled.add(key);
          unhandled.add(value);
          break;
      }
    }
  }

  @override
  CompletenessCharacter deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = CompletenessCharacterBuilder();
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
