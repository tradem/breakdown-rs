// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'model_info.dart';

// **************************************************************************
// BuiltValueGenerator
// **************************************************************************

class _$ModelInfo extends ModelInfo {
  @override
  final String? displayName;
  @override
  final String id;
  @override
  final ModelPricing? pricing;
  @override
  final LlmProvider provider;
  @override
  final bool? recommended;
  @override
  final BuiltList<ReasoningEffort>? supportedReasoningEfforts;
  @override
  final bool? supportsScriptExtraction;
  @override
  final bool? supportsVision;

  factory _$ModelInfo([void Function(ModelInfoBuilder)? updates]) =>
      (ModelInfoBuilder()..update(updates))._build();

  _$ModelInfo._(
      {this.displayName,
      required this.id,
      this.pricing,
      required this.provider,
      this.recommended,
      this.supportedReasoningEfforts,
      this.supportsScriptExtraction,
      this.supportsVision})
      : super._();
  @override
  ModelInfo rebuild(void Function(ModelInfoBuilder) updates) =>
      (toBuilder()..update(updates)).build();

  @override
  ModelInfoBuilder toBuilder() => ModelInfoBuilder()..replace(this);

  @override
  bool operator ==(Object other) {
    if (identical(other, this)) return true;
    return other is ModelInfo &&
        displayName == other.displayName &&
        id == other.id &&
        pricing == other.pricing &&
        provider == other.provider &&
        recommended == other.recommended &&
        supportedReasoningEfforts == other.supportedReasoningEfforts &&
        supportsScriptExtraction == other.supportsScriptExtraction &&
        supportsVision == other.supportsVision;
  }

  @override
  int get hashCode {
    var _$hash = 0;
    _$hash = $jc(_$hash, displayName.hashCode);
    _$hash = $jc(_$hash, id.hashCode);
    _$hash = $jc(_$hash, pricing.hashCode);
    _$hash = $jc(_$hash, provider.hashCode);
    _$hash = $jc(_$hash, recommended.hashCode);
    _$hash = $jc(_$hash, supportedReasoningEfforts.hashCode);
    _$hash = $jc(_$hash, supportsScriptExtraction.hashCode);
    _$hash = $jc(_$hash, supportsVision.hashCode);
    _$hash = $jf(_$hash);
    return _$hash;
  }

  @override
  String toString() {
    return (newBuiltValueToStringHelper(r'ModelInfo')
          ..add('displayName', displayName)
          ..add('id', id)
          ..add('pricing', pricing)
          ..add('provider', provider)
          ..add('recommended', recommended)
          ..add('supportedReasoningEfforts', supportedReasoningEfforts)
          ..add('supportsScriptExtraction', supportsScriptExtraction)
          ..add('supportsVision', supportsVision))
        .toString();
  }
}

class ModelInfoBuilder implements Builder<ModelInfo, ModelInfoBuilder> {
  _$ModelInfo? _$v;

  String? _displayName;
  String? get displayName => _$this._displayName;
  set displayName(String? displayName) => _$this._displayName = displayName;

  String? _id;
  String? get id => _$this._id;
  set id(String? id) => _$this._id = id;

  ModelPricingBuilder? _pricing;
  ModelPricingBuilder get pricing => _$this._pricing ??= ModelPricingBuilder();
  set pricing(ModelPricingBuilder? pricing) => _$this._pricing = pricing;

  LlmProvider? _provider;
  LlmProvider? get provider => _$this._provider;
  set provider(LlmProvider? provider) => _$this._provider = provider;

  bool? _recommended;
  bool? get recommended => _$this._recommended;
  set recommended(bool? recommended) => _$this._recommended = recommended;

  ListBuilder<ReasoningEffort>? _supportedReasoningEfforts;
  ListBuilder<ReasoningEffort> get supportedReasoningEfforts =>
      _$this._supportedReasoningEfforts ??= ListBuilder<ReasoningEffort>();
  set supportedReasoningEfforts(
          ListBuilder<ReasoningEffort>? supportedReasoningEfforts) =>
      _$this._supportedReasoningEfforts = supportedReasoningEfforts;

  bool? _supportsScriptExtraction;
  bool? get supportsScriptExtraction => _$this._supportsScriptExtraction;
  set supportsScriptExtraction(bool? supportsScriptExtraction) =>
      _$this._supportsScriptExtraction = supportsScriptExtraction;

  bool? _supportsVision;
  bool? get supportsVision => _$this._supportsVision;
  set supportsVision(bool? supportsVision) =>
      _$this._supportsVision = supportsVision;

  ModelInfoBuilder() {
    ModelInfo._defaults(this);
  }

  ModelInfoBuilder get _$this {
    final $v = _$v;
    if ($v != null) {
      _displayName = $v.displayName;
      _id = $v.id;
      _pricing = $v.pricing?.toBuilder();
      _provider = $v.provider;
      _recommended = $v.recommended;
      _supportedReasoningEfforts = $v.supportedReasoningEfforts?.toBuilder();
      _supportsScriptExtraction = $v.supportsScriptExtraction;
      _supportsVision = $v.supportsVision;
      _$v = null;
    }
    return this;
  }

  @override
  void replace(ModelInfo other) {
    _$v = other as _$ModelInfo;
  }

  @override
  void update(void Function(ModelInfoBuilder)? updates) {
    if (updates != null) updates(this);
  }

  @override
  ModelInfo build() => _build();

  _$ModelInfo _build() {
    _$ModelInfo _$result;
    try {
      _$result = _$v ??
          _$ModelInfo._(
            displayName: displayName,
            id: BuiltValueNullFieldError.checkNotNull(id, r'ModelInfo', 'id'),
            pricing: _pricing?.build(),
            provider: BuiltValueNullFieldError.checkNotNull(
                provider, r'ModelInfo', 'provider'),
            recommended: recommended,
            supportedReasoningEfforts: _supportedReasoningEfforts?.build(),
            supportsScriptExtraction: supportsScriptExtraction,
            supportsVision: supportsVision,
          );
    } catch (_) {
      late String _$failedField;
      try {
        _$failedField = 'pricing';
        _pricing?.build();

        _$failedField = 'supportedReasoningEfforts';
        _supportedReasoningEfforts?.build();
      } catch (e) {
        throw BuiltValueNestedFieldError(
            r'ModelInfo', _$failedField, e.toString());
      }
      rethrow;
    }
    replace(_$result);
    return _$result;
  }
}

// ignore_for_file: deprecated_member_use_from_same_package,type=lint
