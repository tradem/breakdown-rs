// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:built_collection/built_collection.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'completeness_field.g.dart';

/// Which part of the completeness contract one gap violates.  Ordered by how a reviewer reads a scene: its synopsis, its cast, the looks of that cast, then its schedule slot. The report emits the fields in that order per scene, so a diff between two runs stays stable.
class CompletenessField extends EnumClass {
  @BuiltValueEnumConst(wireName: r'synopsis')
  static const CompletenessField synopsis = _$synopsis;
  @BuiltValueEnumConst(wireName: r'cast')
  static const CompletenessField cast = _$cast;
  @BuiltValueEnumConst(wireName: r'cast_look')
  static const CompletenessField castLook = _$castLook;
  @BuiltValueEnumConst(wireName: r'shooting_day')
  static const CompletenessField shootingDay = _$shootingDay;

  static Serializer<CompletenessField> get serializer =>
      _$completenessFieldSerializer;

  const CompletenessField._(String name) : super(name);

  static BuiltSet<CompletenessField> get values => _$values;
  static CompletenessField valueOf(String name) => _$valueOf(name);
}

/// Optionally, enum_class can generate a mixin to go with your enum for use
/// with Angular. It exposes your enum constants as getters. So, if you mix it
/// in to your Dart component class, the values become available to the
/// corresponding Angular template.
///
/// Trigger mixin generation by writing a line like this one next to your enum.
abstract class CompletenessFieldMixin = Object with _$CompletenessFieldMixin;
