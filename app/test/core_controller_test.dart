import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:arman_vpn/core/core_api.dart';
import 'package:arman_vpn/core/core_controller.dart';
import 'package:arman_vpn/core/models.dart';

/// A core whose next [failNext] reads fail as if the connection dropped.
class _FlakyApi implements CoreApi {
  int failNext = 0;

  @override
  Future<CoreStatus> status() async {
    if (failNext > 0) {
      failNext--;
      throw const CoreUnavailable(CoreProblem.notAnswering, 'connection reset');
    }
    return CoreStatus.fromJson({
      'state': {'phase': 'off', 'message': 'Proxy off'},
    });
  }

  @override
  Future<AccountList> accounts() async => AccountList.fromJson({});

  @override
  void close() {}

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

/// A running core whose auto-connect tests the connection; it counts the
/// app's own tests.
class _AutoConnectingApi implements CoreApi {
  int tests = 0;
  bool autoConnecting = true;

  @override
  Future<CoreStatus> status() async => CoreStatus.fromJson({
    'state': {'phase': 'running', 'message': 'Proxy running'},
    'system_proxy': 'set',
    'system_proxy_supported': true,
    'auto_connecting': autoConnecting,
  });

  @override
  Future<ConnectionTest> test() async {
    tests++;
    return ConnectionTest.fromJson({'ok': false});
  }

  @override
  Future<AccountList> accounts() async => AccountList.fromJson({});

  @override
  void close() {}

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

/// A running core whose last test passed [age] ago; it counts the measurements
/// of the delay.
class _DelayApi implements CoreApi {
  _DelayApi(this.responseMs, this.age);

  final int responseMs;
  final Duration age;
  bool passed = true;
  int delays = 0;

  @override
  Future<CoreStatus> status() async => CoreStatus.fromJson({
    'state': {'phase': 'running', 'message': 'Proxy running'},
    'proxy': <String, Object?>{},
    'confirmed': passed,
    'last_test': {
      'ok': passed,
      'at': DateTime.now().subtract(age).toUtc().toIso8601String(),
      'response_ms': responseMs,
    },
  });

  @override
  Future<void> delay() async => delays++;

  @override
  Future<void> retry() async {}

  @override
  Future<AccountList> accounts() async => AccountList.fromJson({});

  @override
  void close() {}

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

/// A running core whose traffic and pass clock move on every read, as a
/// connected one's do; [message] is what the views show.
class _TickingApi implements CoreApi {
  int reads = 0;
  String message = 'Proxy running';

  @override
  Future<CoreStatus> status() async {
    reads++;
    return CoreStatus.fromJson({
      'state': {'phase': 'running', 'message': message},
      'traffic': {'up': reads, 'down': reads * 10},
      'pass': {'updated_at': '$reads', 'seconds_until_expiry': 1000 - reads},
    });
  }

  @override
  Future<AccountList> accounts() async => AccountList.fromJson({});

  @override
  void close() {}

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  test('a poll that changes only the traffic redraws only the traffic', () async {
    final api = _TickingApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    var redraws = 0;
    core.addListener(() => redraws++);
    await core.refresh();
    expect(redraws, 1);
    await core.refresh();
    await core.refresh();
    expect(redraws, 1);
    expect(core.traffic.value?.up, 3);
    api.message = 'Proxy restarting';
    await core.refresh();
    expect(redraws, 2);
    core.dispose();
  });

  group('the delay is measured again', () {
    Future<int> measured(
      _DelayApi api, {
      bool onScreen = true,
      bool cameToFront = false,
    }) async {
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      )..onScreen = onScreen;
      await core.refresh();
      if (cameToFront) {
        await core.retryNow();
        await core.refresh();
      }
      await Future<void>.delayed(const Duration(milliseconds: 10));
      core.dispose();
      return api.delays;
    }

    const old = Duration(minutes: 2);

    test('while a high one is on the screen', () async {
      expect(await measured(_DelayApi(1500, const Duration(seconds: 15))), 1);
    });

    test('not at once', () async {
      expect(await measured(_DelayApi(1500, const Duration(seconds: 1))), 0);
    });

    test('not while the app is off the screen', () async {
      final api = _DelayApi(1500, old);
      expect(await measured(api, onScreen: false), 0);
    });

    test('a good one only when the app comes back to the front', () async {
      expect(await measured(_DelayApi(150, old)), 0);
      expect(await measured(_DelayApi(150, old), cameToFront: true), 1);
      final fresh = _DelayApi(150, const Duration(seconds: 15));
      expect(await measured(fresh, cameToFront: true), 0);
    });

    test('not after a failed test', () async {
      final api = _DelayApi(1500, old)..passed = false;
      expect(await measured(api), 0);
    });
  });

  // The core's auto-connect tests by itself; the app adds none meanwhile.
  test('no tests of its own while the core auto-connects', () async {
    final api = _AutoConnectingApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await core.refresh();
    await Future<void>.delayed(const Duration(milliseconds: 50));
    expect(core.status?.autoConnecting, isTrue);
    expect(api.tests, 0);

    api.autoConnecting = false;
    await core.refresh();
    await Future<void>.delayed(const Duration(milliseconds: 50));
    expect(api.tests, 1, reason: 'unconfirmed once auto-connect is over');
    core.dispose();
  });

  // Android closes the app's connections when the phone's network goes
  // away; one failed read must not show the core as lost.
  test('one failed read is retried before the core counts as lost', () async {
    final api = _FlakyApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await core.refresh();
    expect(core.unavailable, isNull);

    api.failNext = 1;
    await core.refresh();
    expect(core.unavailable, isNull, reason: 'a single failure is retried');
    await core.refresh();
    expect(core.unavailable, isNull);

    api.failNext = 2;
    await core.refresh();
    await core.refresh();
    expect(core.unavailable?.problem, CoreProblem.notAnswering);
    await core.refresh();
    expect(core.unavailable, isNull, reason: 'it answers again');
    core.dispose();
  });

  test('a connect that hangs times out and frees the poll', () async {
    final hung = Completer<CoreApi>();
    var calls = 0;
    final core = CoreController(
      () {
        calls++;
        return calls == 1 ? hung.future : Future<CoreApi>.value(_FlakyApi());
      },
      pollInterval: const Duration(hours: 1),
      connectTimeout: const Duration(milliseconds: 50),
    );
    await core.refresh();
    expect(core.unavailable?.problem, CoreProblem.starting);
    await core.refresh();
    expect(core.unavailable, isNull, reason: 'the next poll connects again');
    core.dispose();
  });

  testWidgets('stopping polling cancels a pending quick retry', (tester) async {
    var connects = 0;
    var notifications = 0;
    final core = CoreController(
      () async {
        connects++;
        throw const CoreUnavailable(CoreProblem.starting, 'core starting');
      },
      pollInterval: const Duration(hours: 1),
    );
    core.addListener(() => notifications++);

    core.start();
    await tester.pump();
    expect(connects, 1);
    expect(notifications, 1);

    core.stopPolling();
    await tester.pump(const Duration(milliseconds: 251));
    expect(connects, 1);
    expect(notifications, 1);
    core.dispose();
  });

  test('the same problem on every poll redraws once', () async {
    var notifications = 0;
    final core = CoreController(
      () async => throw CoreUnavailable(CoreProblem.exited, 'core exited'),
      pollInterval: const Duration(hours: 1),
    );
    core.addListener(() => notifications++);

    await core.refresh();
    await core.refresh();
    await core.refresh();
    expect(core.unavailable?.problem, CoreProblem.exited);
    expect(notifications, 1);
    core.dispose();
  });
}
