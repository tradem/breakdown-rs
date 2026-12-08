// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'completeness_character.dart';

// **************************************************************************
// BuiltValueGenerator
// **************************************************************************

class _$CompletenessCharacter extends CompletenessCharacter {
  @override
  final String identity;
  @override
  final String name;

  factory _$CompletenessCharacter(
          [void Function(CompletenessCharacterBuilder)? updates]) =>
      (CompletenessCharacterBuilder()..update(updates))._build();

  _$CompletenessCharacter._({required this.identity, required this.name})
      : super._();
  @override
  CompletenessCharacter rebuild(
          void Function(CompletenessCharacterBuilder) updates) =>
      (toBuilder()..update(updates)).build();

  @override
  CompletenessCharacterBuilder toBuilder() =>
      CompletenessCharacterBuilder()..replace(this);

  @override
  bool operator ==(Object other) {
    if (identical(other, this)) return true;
    return other is CompletenessCharacter &&
        identity == other.identity &&
        name == other.name;
  }

  @override
  int get hashCode {
    var _$hash = 0;
    _$hash = $jc(_$hash, identity.hashCode);
    _$hash = $jc(_$hash, name.hashCode);
    _$hash = $jf(_$hash);
    return _$hash;
  }

  @override
  String toString() {
    return (newBuiltValueToStringHelper(r'CompletenessCharacter')
          ..add('identity', identity)
          ..add('name', name))
        .toString();
  }
}

class CompletenessCharacterBuilder
    implements Builder<CompletenessCharacter, CompletenessCharacterBuilder> {
  _$CompletenessCharacter? _$v;

  String? _identity;
  String? get identity => _$this._identity;
  set identity(String? identity) => _$this._identity = identity;

  String? _name;
  String? get name => _$this._name;
  set name(String? name) => _$this._name = name;

  CompletenessCharacterBuilder() {
    CompletenessCharacter._defaults(this);
  }

  CompletenessCharacterBuilder get _$this {
    final $v = _$v;
    if ($v != null) {
      _identity = $v.identity;
      _name = $v.name;
      _$v = null;
    }
    return this;
  }

  @override
  void replace(CompletenessCharacter other) {
    _$v = other as _$CompletenessCharacter;
  }

  @override
  void update(void Function(CompletenessCharacterBuilder)? updates) {
    if (updates != null) updates(this);
  }

  @override
  CompletenessCharacter build() => _build();

  _$CompletenessCharacter _build() {
    final _$result = _$v ??
        _$CompletenessCharacter._(
          identity: BuiltValueNullFieldError.checkNotNull(
              identity, r'CompletenessCharacter', 'identity'),
          name: BuiltValueNullFieldError.checkNotNull(
              name, r'CompletenessCharacter', 'name'),
        );
    replace(_$result);
    return _$result;
  }
}

// ignore_for_file: deprecated_member_use_from_same_package,type=lint
