import 'dart:async';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:arman_vpn/app_info.dart';
import 'package:arman_vpn/app_settings.dart';
import 'package:arman_vpn/core/core_controller.dart';
import 'package:arman_vpn/core/updates.dart';

// The scheduled update check, on fake timers. Apart from updates_test.dart:
// testWidgets installs the test binding, which answers every real HTTP
// request there with 400.
void main() {
  testWidgets(
    'starts after a minute, retries hourly after failure, and caches success',
    (tester) async {
      var calls = 0;
      Updates.checkForUpdateForTesting = () async {
        calls++;
        if (calls == 1) throw const SocketException('offline');
        return null;
      };
      final core = CoreController(
        () async => throw StateError('not used by this test'),
      );
      final settings = AppSettings();
      Updates.start(core, settings);
      addTearDown(() {
        Updates.reset();
        core.dispose();
      });

      await tester.pump(const Duration(minutes: 1));
      expect(calls, 1);
      await tester.pump(const Duration(minutes: 59));
      expect(calls, 2);
      // The success is kept: the hourly checks wait a day of the clock
      // (DateTime.now, which the fake timers do not move).
      for (var hour = 0; hour < 23; hour++) {
        await tester.pump(const Duration(hours: 1));
      }
      expect(calls, 2);
      settings.updateCheckedAt = DateTime.now().subtract(Updates.every);
      await tester.pump(const Duration(hours: 1));
      expect(calls, 3);
      expect(Updates.every, const Duration(days: 1));
    },
  );

  testWidgets('does not overlap a scheduled check that is still pending', (
    tester,
  ) async {
    final pending = Completer<Release?>();
    var calls = 0;
    Updates.checkForUpdateForTesting = () {
      calls++;
      return pending.future;
    };
    final core = CoreController(
      () async => throw StateError('not used by this test'),
    );
    final settings = AppSettings();
    Updates.start(core, settings);
    addTearDown(() {
      if (!pending.isCompleted) pending.complete(null);
      Updates.reset();
      core.dispose();
    });

    await tester.pump(const Duration(minutes: 1));
    expect(calls, 1);
    await tester.pump(const Duration(minutes: 59));
    expect(calls, 1);
    pending.complete(null);
    await tester.pump();
    expect(settings.updateCheckedAt, isNotNull);
  });

  testWidgets('reset ignores the result of a pending scheduled check', (
    tester,
  ) async {
    final pending = Completer<Release?>();
    Updates.checkForUpdateForTesting = () => pending.future;
    final core = CoreController(
      () async => throw StateError('not used by this test'),
    );
    final settings = AppSettings();
    Updates.start(core, settings);
    addTearDown(() {
      Updates.reset();
      core.dispose();
    });

    await tester.pump(const Duration(minutes: 1));
    Updates.reset();
    pending.complete(
      const Release('1.0.5', 'https://example.invalid/releases/tag/v1.0.5'),
    );
    await tester.pump();
    expect(settings.updateCheckedAt, isNull);
    expect(Updates.available.value, isNull);
  });

  testWidgets('looks at once after the app was updated', (tester) async {
    var calls = 0;
    Updates.checkForUpdateForTesting = () async {
      calls++;
      return null;
    };
    final core = CoreController(
      () async => throw StateError('not used by this test'),
    );
    // Looked a moment ago, but from an older version of the app.
    final settings = AppSettings()
      ..updateCheckedAt = DateTime.now()
      ..updateCheckedVersion = '0.0.1';
    Updates.start(core, settings);
    addTearDown(() {
      Updates.reset();
      core.dispose();
    });

    await tester.pump(const Duration(minutes: 1));
    expect(calls, 1);
    expect(settings.updateCheckedVersion, appVersion);
    // The same version waits the day again.
    await tester.pump(const Duration(hours: 1));
    expect(calls, 1);
  });
}
