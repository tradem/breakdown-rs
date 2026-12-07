// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'completeness_field.dart';

// **************************************************************************
// BuiltValueGenerator
// **************************************************************************

const CompletenessField _$synopsis = const CompletenessField._('synopsis');
const CompletenessField _$cast = const CompletenessField._('cast');
const CompletenessField _$castLook = const CompletenessField._('castLook');
const CompletenessField _$shootingDay =
    const CompletenessField._('shootingDay');

CompletenessField _$valueOf(String name) {
  switch (name) {
    case 'synopsis':
      return _$synopsis;
    case 'cast':
      return _$cast;
    case 'castLook':
      return _$castLook;
    case 'shootingDay':
      return _$shootingDay;
    default:
      throw ArgumentError(name);
  }
}

final BuiltSet<CompletenessField> _$values =
    BuiltSet<CompletenessField>(const <CompletenessField>[
  _$synopsis,
  _$cast,
  _$castLook,
  _$shootingDay,
]);

class _$CompletenessFieldMeta {
  const _$CompletenessFieldMeta();
  CompletenessField get synopsis => _$synopsis;
  CompletenessField get cast => _$cast;
  CompletenessField get castLook => _$castLook;
  CompletenessField get shootingDay => _$shootingDay;
  CompletenessField valueOf(String name) => _$valueOf(name);
  BuiltSet<CompletenessField> get values => _$values;
}

abstract class _$CompletenessFieldMixin {
  // ignore: non_constant_identifier_names
  _$CompletenessFieldMeta get CompletenessField =>
      const _$CompletenessFieldMeta();
}

Serializer<CompletenessField> _$completenessFieldSerializer =
    _$CompletenessFieldSerializer();

class _$CompletenessFieldSerializer
    implements PrimitiveSerializer<CompletenessField> {
  static const Map<String, Object> _toWire = const <String, Object>{
    'synopsis': 'synopsis',
    'cast': 'cast',
    'castLook': 'cast_look',
    'shootingDay': 'shooting_day',
  };
  static const Map<Object, String> _fromWire = const <Object, String>{
    'synopsis': 'synopsis',
    'cast': 'cast',
    'cast_look': 'castLook',
    'shooting_day': 'shootingDay',
  };

  @override
  final Iterable<Type> types = const <Type>[CompletenessField];
  @override
  final String wireName = 'CompletenessField';

  @override
  Object serialize(Serializers serializers, CompletenessField object,
          {FullType specifiedType = FullType.unspecified}) =>
      _toWire[object.name] ?? object.name;

  @override
  CompletenessField deserialize(Serializers serializers, Object serialized,
          {FullType specifiedType = FullType.unspecified}) =>
      CompletenessField.valueOf(
          _fromWire[serialized] ?? (serialized is String ? serialized : ''));
}

// ignore_for_file: deprecated_member_use_from_same_package,type=lint
