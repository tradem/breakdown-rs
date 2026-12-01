// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: muse-spark-1.3-contributor (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

import 'package:dio/dio.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fpdart/fpdart.dart';

import 'package:frontend_flutter/auth/token_store.dart';
import 'package:frontend_flutter/core/problem_error.dart';
import 'package:frontend_flutter/core/result.dart';
import 'package:frontend_flutter/src/network/api_client.dart';
import 'package:frontend_flutter/src/network/auth_token_interceptor.dart';

import '../../features/seasons/seasons_test_fakes.dart';
import '../../auth/oidc_test_fakes.dart';

class _FailingTokenStore extends FakeTokenStore {
  _FailingTokenStore() : super(null);

  @override
  Future<Result<AuthTokens?>> read() async =>
      const Left(ProblemError(code: 'auth.token_store_read_failed'));
}

/// Issues one GET through [interceptor] and captures the outgoing headers.
Future<Map<String, dynamic>> headersThrough(
  Interceptor interceptor,
  String url,
) async {
  Map<String, dynamic>? captured;
  final dio = Dio()
    ..interceptors.addAll([
      interceptor,
      InterceptorsWrapper(
        onRequest: (options, handler) {
          captured = Map.of(options.headers);
          handler.resolve(Response(requestOptions: options, statusCode: 200));
        },
      ),
    ]);
  await dio.get(url);
  return captured!;
}

void main() {
  group('AuthTokenInterceptor', () {
    test('attaches the bearer token over https', () async {
      final store = FakeTokenStore(
        AuthTokens(
          accessToken: 'at-1',
          refreshToken: 'rt-1',
          idToken: testIdToken('user-1'),
        ),
      );
      final headers = await headersThrough(
        AuthTokenInterceptor(store),
        'https://api.example.com/v1/seasons',
      );
      expect(headers['Authorization'], 'Bearer at-1');
    });

    test('withholds the credential on cleartext http (CWE-319)', () async {
      final store = FakeTokenStore(
        AuthTokens(
          accessToken: 'at-1',
          refreshToken: 'rt-1',
          idToken: testIdToken('user-1'),
        ),
      );
      final headers = await headersThrough(
        AuthTokenInterceptor(store),
        'http://10.0.2.2:3000/v1/seasons',
      );
      expect(headers.containsKey('Authorization'), isFalse);
    });

    test('no session: no header, no throw', () async {
      final headers = await headersThrough(
        AuthTokenInterceptor(FakeTokenStore(null)),
        'https://api.example.com/v1/seasons',
      );
      expect(headers.containsKey('Authorization'), isFalse);
    });

    test('store failure proceeds without token, never throws', () async {
      final headers = await headersThrough(
        AuthTokenInterceptor(_FailingTokenStore()),
        'https://api.example.com/v1/seasons',
      );
      expect(headers.containsKey('Authorization'), isFalse);
    });
  });

  // The account pin of ONE dispatch (issue #1014 review, finding 10.2). The
  // store-backed interceptor resolves the bearer token per REQUEST, so a save
  // that captured its transport still speaks for whoever holds the store when
  // each request happens to run — the cross-account leak these rows close.
  group('AuthTokenInterceptor.pinned', () {
    test(
      'sends the CAPTURED token, even after the store holds another one',
      () async {
        final headers = await headersThrough(
          const AuthTokenInterceptor.pinned('at-account-a'),
          'https://api.example.com/v1/seasons',
        );
        expect(headers['Authorization'], 'Bearer at-account-a');
      },
    );

    test('a pinned NULL token attaches nothing — it never falls back to the '
        'store', () async {
      // The dev-auth dispatch holds no token. Falling back would send the token
      // of the account that signed in while the save was in flight.
      final store = FakeTokenStore(
        AuthTokens(
          accessToken: 'at-somebody-else',
          refreshToken: 'rt-1',
          idToken: testIdToken('user-2'),
        ),
      );
      final interceptor = const AuthTokenInterceptor.pinned(null);
      final pinnedHeaders = await headersThrough(
        interceptor,
        'https://api.example.com/v1/seasons',
      );
      expect(pinnedHeaders.containsKey('Authorization'), isFalse);

      // … and the store-backed interceptor on the SAME store does send it, so
      // the assertion above is not vacuous.
      final storeHeaders = await headersThrough(
        AuthTokenInterceptor(store),
        'https://api.example.com/v1/seasons',
      );
      expect(storeHeaders['Authorization'], 'Bearer at-somebody-else');
    });

    test(
      'withholds the pinned credential on cleartext http (CWE-319)',
      () async {
        final headers = await headersThrough(
          const AuthTokenInterceptor.pinned('at-account-a'),
          'http://10.0.2.2:3000/v1/seasons',
        );
        expect(headers.containsKey('Authorization'), isFalse);
      },
    );
  });

  group('pinnedBearerDio', () {
    test('keeps the base adapter and routing options', () {
      final base = Dio(
        BaseOptions(
          baseUrl: 'https://api.example.com',
          connectTimeout: const Duration(seconds: 7),
        ),
      )..interceptors.add(const AuthTokenInterceptor.pinned(null));
      final pinned = pinnedBearerDio(base, 'at-account-a');
      expect(pinned.options.baseUrl, 'https://api.example.com');
      expect(pinned.options.connectTimeout, const Duration(seconds: 7));
      expect(pinned.httpClientAdapter, same(base.httpClientAdapter));
      // Exactly ONE credential interceptor: the pinned one. A leftover
      // store-backed interceptor would attach the live account after it.
      expect(
        pinned.interceptors.whereType<AuthTokenInterceptor>(),
        hasLength(1),
      );
    });

    test('the pinned transport ignores a later sign-in; the unpinned one '
        'follows it', () async {
      final store = FakeTokenStore(
        AuthTokens(
          accessToken: 'at-account-a',
          refreshToken: 'rt-a',
          idToken: testIdToken('user-a'),
        ),
      );
      final base = Dio(BaseOptions(baseUrl: 'https://api.example.com'))
        ..interceptors.add(AuthTokenInterceptor(store));
      final pinned = pinnedBearerDio(base, 'at-account-a');

      // The operator signs out and back in as somebody else while the save runs.
      await store.save(
        AuthTokens(
          accessToken: 'at-account-b',
          refreshToken: 'rt-b',
          idToken: testIdToken('user-b'),
        ),
      );

      expect(
        await _bearerThrough(pinned),
        'Bearer at-account-a',
        reason: 'the save keeps the account it was STARTED for',
      );
      expect(
        await _bearerThrough(base),
        'Bearer at-account-b',
        reason:
            'the app-wide transport follows the store — the bug the pin '
            'closes, asserted so the row cannot pass vacuously',
      );
    });
  });
}

/// Issues one GET through [dio] and returns the bearer header it carried.
Future<String?> _bearerThrough(Dio dio) async {
  Map<String, dynamic>? captured;
  dio.interceptors.add(
    InterceptorsWrapper(
      onRequest: (options, handler) {
        captured = Map.of(options.headers);
        handler.resolve(Response(requestOptions: options, statusCode: 200));
      },
    ),
  );
  await dio.get('/v1/ai-import/config');
  return captured?['Authorization'] as String?;
}
