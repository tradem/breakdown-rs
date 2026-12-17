// GENERATED — do not edit. Regenerate with `task flutter:regen-client`.

//
// AUTO-GENERATED FILE, DO NOT MODIFY!
//

// ignore_for_file: unused_element
import 'package:breakdown_api/src/model/photo_variant_view.dart';
import 'package:built_collection/built_collection.dart';
import 'package:built_value/built_value.dart';
import 'package:built_value/serializer.dart';

part 'piece_photo_view.g.dart';

/// Linked photo reference for a piece, enriched with variant metadata.
///
/// Properties:
/// * [contentType] - MIME type of the uploaded original (e.g. `image/jpeg`).
/// * [id]
/// * [sizeBytes] - Size of the re-encoded original in bytes.
/// * [variants] - Generation status and size of each variant.
@BuiltValue()
abstract class PiecePhotoView
    implements Built<PiecePhotoView, PiecePhotoViewBuilder> {
  /// MIME type of the uploaded original (e.g. `image/jpeg`).
  @BuiltValueField(wireName: r'content_type')
  String get contentType;

  @BuiltValueField(wireName: r'id')
  String get id;

  /// Size of the re-encoded original in bytes.
  @BuiltValueField(wireName: r'size_bytes')
  int get sizeBytes;

  /// Generation status and size of each variant.
  @BuiltValueField(wireName: r'variants')
  BuiltList<PhotoVariantView> get variants;

  PiecePhotoView._();

  factory PiecePhotoView([void updates(PiecePhotoViewBuilder b)]) =
      _$PiecePhotoView;

  @BuiltValueHook(initializeBuilder: true)
  static void _defaults(PiecePhotoViewBuilder b) => b;

  @BuiltValueSerializer(custom: true)
  static Serializer<PiecePhotoView> get serializer =>
      _$PiecePhotoViewSerializer();
}

class _$PiecePhotoViewSerializer
    implements PrimitiveSerializer<PiecePhotoView> {
  @override
  final Iterable<Type> types = const [PiecePhotoView, _$PiecePhotoView];

  @override
  final String wireName = r'PiecePhotoView';

  Iterable<Object?> _serializeProperties(
    Serializers serializers,
    PiecePhotoView object, {
    FullType specifiedType = FullType.unspecified,
  }) sync* {
    yield r'content_type';
    yield serializers.serialize(
      object.contentType,
      specifiedType: const FullType(String),
    );
    yield r'id';
    yield serializers.serialize(
      object.id,
      specifiedType: const FullType(String),
    );
    yield r'size_bytes';
    yield serializers.serialize(
      object.sizeBytes,
      specifiedType: const FullType(int),
    );
    yield r'variants';
    yield serializers.serialize(
      object.variants,
      specifiedType: const FullType(BuiltList, [FullType(PhotoVariantView)]),
    );
  }

  @override
  Object serialize(
    Serializers serializers,
    PiecePhotoView object, {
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
    required PiecePhotoViewBuilder result,
    required List<Object?> unhandled,
  }) {
    for (var i = 0; i < serializedList.length; i += 2) {
      final key = serializedList[i] as String;
      final value = serializedList[i + 1];
      switch (key) {
        case r'content_type':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.contentType = valueDes;
          break;
        case r'id':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(String),
          ) as String;
          result.id = valueDes;
          break;
        case r'size_bytes':
          final valueDes = serializers.deserialize(
            value,
            specifiedType: const FullType(int),
          ) as int;
          result.sizeBytes = valueDes;
          break;
        case r'variants':
          final valueDes = serializers.deserialize(
            value,
            specifiedType:
                const FullType(BuiltList, [FullType(PhotoVariantView)]),
          ) as BuiltList<PhotoVariantView>;
          result.variants.replace(valueDes);
          break;
        default:
          unhandled.add(key);
          unhandled.add(value);
          break;
      }
    }
  }

  @override
  PiecePhotoView deserialize(
    Serializers serializers,
    Object serialized, {
    FullType specifiedType = FullType.unspecified,
  }) {
    final result = PiecePhotoViewBuilder();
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
