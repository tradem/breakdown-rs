// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'completeness_gap.dart';

// **************************************************************************
// BuiltValueGenerator
// **************************************************************************

class _$CompletenessGap extends CompletenessGap {
  @override
  final CompletenessCharacter? character;
  @override
  final String draftRef;
  @override
  final CompletenessField field;
  @override
  final BuiltList<OutfitContinuityCandidate>? offeredCandidates;
  @override
  final bool? offeredForReview;
  @override
  final int? sceneNumber;

  factory _$CompletenessGap([void Function(CompletenessGapBuilder)? updates]) =>
      (CompletenessGapBuilder()..update(updates))._build();

  _$CompletenessGap._(
      {this.character,
      required this.draftRef,
      required this.field,
      this.offeredCandidates,
      this.offeredForReview,
      this.sceneNumber})
      : super._();
  @override
  CompletenessGap rebuild(void Function(CompletenessGapBuilder) updates) =>
      (toBuilder()..update(updates)).build();

  @override
  CompletenessGapBuilder toBuilder() => CompletenessGapBuilder()..replace(this);

  @override
  bool operator ==(Object other) {
    if (identical(other, this)) return true;
    return other is CompletenessGap &&
        character == other.character &&
        draftRef == other.draftRef &&
        field == other.field &&
        offeredCandidates == other.offeredCandidates &&
        offeredForReview == other.offeredForReview &&
        sceneNumber == other.sceneNumber;
  }

  @override
  int get hashCode {
    var _$hash = 0;
    _$hash = $jc(_$hash, character.hashCode);
    _$hash = $jc(_$hash, draftRef.hashCode);
    _$hash = $jc(_$hash, field.hashCode);
    _$hash = $jc(_$hash, offeredCandidates.hashCode);
    _$hash = $jc(_$hash, offeredForReview.hashCode);
    _$hash = $jc(_$hash, sceneNumber.hashCode);
    _$hash = $jf(_$hash);
    return _$hash;
  }

  @override
  String toString() {
    return (newBuiltValueToStringHelper(r'CompletenessGap')
          ..add('character', character)
          ..add('draftRef', draftRef)
          ..add('field', field)
          ..add('offeredCandidates', offeredCandidates)
          ..add('offeredForReview', offeredForReview)
          ..add('sceneNumber', sceneNumber))
        .toString();
  }
}

class CompletenessGapBuilder
    implements Builder<CompletenessGap, CompletenessGapBuilder> {
  _$CompletenessGap? _$v;

  CompletenessCharacterBuilder? _character;
  CompletenessCharacterBuilder get character =>
      _$this._character ??= CompletenessCharacterBuilder();
  set character(CompletenessCharacterBuilder? character) =>
      _$this._character = character;

  String? _draftRef;
  String? get draftRef => _$this._draftRef;
  set draftRef(String? draftRef) => _$this._draftRef = draftRef;

  CompletenessField? _field;
  CompletenessField? get field => _$this._field;
  set field(CompletenessField? field) => _$this._field = field;

  ListBuilder<OutfitContinuityCandidate>? _offeredCandidates;
  ListBuilder<OutfitContinuityCandidate> get offeredCandidates =>
      _$this._offeredCandidates ??= ListBuilder<OutfitContinuityCandidate>();
  set offeredCandidates(
          ListBuilder<OutfitContinuityCandidate>? offeredCandidates) =>
      _$this._offeredCandidates = offeredCandidates;

  bool? _offeredForReview;
  bool? get offeredForReview => _$this._offeredForReview;
  set offeredForReview(bool? offeredForReview) =>
      _$this._offeredForReview = offeredForReview;

  int? _sceneNumber;
  int? get sceneNumber => _$this._sceneNumber;
  set sceneNumber(int? sceneNumber) => _$this._sceneNumber = sceneNumber;

  CompletenessGapBuilder() {
    CompletenessGap._defaults(this);
  }

  CompletenessGapBuilder get _$this {
    final $v = _$v;
    if ($v != null) {
      _character = $v.character?.toBuilder();
      _draftRef = $v.draftRef;
      _field = $v.field;
      _offeredCandidates = $v.offeredCandidates?.toBuilder();
      _offeredForReview = $v.offeredForReview;
      _sceneNumber = $v.sceneNumber;
      _$v = null;
    }
    return this;
  }

  @override
  void replace(CompletenessGap other) {
    _$v = other as _$CompletenessGap;
  }

  @override
  void update(void Function(CompletenessGapBuilder)? updates) {
    if (updates != null) updates(this);
  }

  @override
  CompletenessGap build() => _build();

  _$CompletenessGap _build() {
    _$CompletenessGap _$result;
    try {
      _$result = _$v ??
          _$CompletenessGap._(
            character: _character?.build(),
            draftRef: BuiltValueNullFieldError.checkNotNull(
                draftRef, r'CompletenessGap', 'draftRef'),
            field: BuiltValueNullFieldError.checkNotNull(
                field, r'CompletenessGap', 'field'),
            offeredCandidates: _offeredCandidates?.build(),
            offeredForReview: offeredForReview,
            sceneNumber: sceneNumber,
          );
    } catch (_) {
      late String _$failedField;
      try {
        _$failedField = 'character';
        _character?.build();

        _$failedField = 'offeredCandidates';
        _offeredCandidates?.build();
      } catch (e) {
        throw BuiltValueNestedFieldError(
            r'CompletenessGap', _$failedField, e.toString());
      }
      rethrow;
    }
    replace(_$result);
    return _$result;
  }
}

// ignore_for_file: deprecated_member_use_from_same_package,type=lint
