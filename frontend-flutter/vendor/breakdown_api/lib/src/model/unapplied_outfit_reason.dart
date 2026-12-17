// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:built_collection/built_collection.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'unapplied_outfit_reason.g.dart';

class UnappliedOutfitReason extends EnumClass {
  @BuiltValueEnumConst(wireName: r'character_not_planned')
  static const UnappliedOutfitReason characterNotPlanned =
      _$characterNotPlanned;
  @BuiltValueEnumConst(wireName: r'character_unavailable')
  static const UnappliedOutfitReason characterUnavailable =
      _$characterUnavailable;
  @BuiltValueEnumConst(wireName: r'piece_rejected')
  static const UnappliedOutfitReason pieceRejected = _$pieceRejected;
  @BuiltValueEnumConst(wireName: r'create_rejected')
  static const UnappliedOutfitReason createRejected = _$createRejected;
  @BuiltValueEnumConst(wireName: r'notes_rejected')
  static const UnappliedOutfitReason notesRejected = _$notesRejected;
  @BuiltValueEnumConst(wireName: r'binding_rejected')
  static const UnappliedOutfitReason bindingRejected = _$bindingRejected;
  @BuiltValueEnumConst(wireName: r'beat_rejected')
  static const UnappliedOutfitReason beatRejected = _$beatRejected;
  @BuiltValueEnumConst(wireName: r'continuity_unresolved')
  static const UnappliedOutfitReason continuityUnresolved =
      _$continuityUnresolved;

  static Serializer<UnappliedOutfitReason> get serializer =>
      _$unappliedOutfitReasonSerializer;

  const UnappliedOutfitReason._(String name) : super(name);

  static BuiltSet<UnappliedOutfitReason> get values => _$values;
  static UnappliedOutfitReason valueOf(String name) => _$valueOf(name);
}

/// Optionally, enum_class can generate a mixin to go with your enum for use
/// with Angular. It exposes your enum constants as getters. So, if you mix it
/// in to your Dart component class, the values become available to the
/// corresponding Angular template.
///
/// Trigger mixin generation by writing a line like this one next to your enum.
abstract class UnappliedOutfitReasonMixin = Object
    with _$UnappliedOutfitReasonMixin;
