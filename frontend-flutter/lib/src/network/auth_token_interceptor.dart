// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: muse-spark-1.3-contributor (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'package:dio/dio.dart';

import '../../auth/token_store.dart';

/// Attaches the session bearer token to API traffic (spec
/// `flutter-app-dialogs`, task 6.x cleartext rule).
///
/// Attach-only (no refresh logic — token lifecycle is a documented gap,
/// design.md §7.2; a 401 surfaces through the standard keyed-on-`code`
/// error path):
/// - the `Authorization: Bearer` header is attached ONLY when the request
///   URI uses `https` (the pinned-CA transport);
/// - on cleartext `http` (dev emulator/loopback overrides only — validation
///   rejects anything else) the credential is ALWAYS withheld (CWE-319: no
///   session credential is ever transmitted in the clear to an arbitrary
///   host);
/// - a token-store read failure proceeds WITHOUT a token (session restore
///   would already have failed before any authenticated screen exists).
///   Never throws.
class AuthTokenInterceptor extends Interceptor {
  const AuthTokenInterceptor(TokenStore tokenStore)
    : _tokenStore = tokenStore,
      _pinnedToken = null;

  /// An interceptor whose bearer token is FIXED instead of read from the store
  /// on every request — the account pin of ONE dispatch (issue #1014 review,
  /// finding 10.2).
  ///
  /// A `null` [token] attaches NOTHING; it never falls back to the store. A
  /// dispatch captured without a token (dev-auth mode) must not send the token
  /// of an account that signed in while it was in flight — that fallback is
  /// exactly the cross-account leak the pin exists to close.
  const AuthTokenInterceptor.pinned(String? token)
    : _tokenStore = null,
      _pinnedToken = token;

  /// `null` = pinned: the token was captured at dispatch and never re-read.
  final TokenStore? _tokenStore;
  final String? _pinnedToken;

  @override
  Future<void> onRequest(
    RequestOptions options,
    RequestInterceptorHandler handler,
  ) async {
    if (options.uri.scheme == 'https') {
      final store = _tokenStore;
      final accessToken = store == null
          ? _pinnedToken
          : await _readStoreToken(store);
      if (accessToken != null && accessToken.isNotEmpty) {
        options.headers['Authorization'] = 'Bearer $accessToken';
      }
    }
    handler.next(options);
  }

  /// A token-store read failure proceeds WITHOUT a token (session restore would
  /// already have failed before any authenticated screen exists). Never throws.
  static Future<String?> _readStoreToken(TokenStore store) async {
    try {
      return (await store.read()).getRight().toNullable()?.accessToken;
    } catch (_) {
      return null;
    }
  }
}
