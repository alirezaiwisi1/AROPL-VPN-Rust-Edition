import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:arman_vpn/core/android_core.dart';
import 'package:arman_vpn/core/core_api.dart';

class _LoopbackHttpOverrides extends HttpOverrides {}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('app/android');
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;

  tearDown(() => messenger.setMockMethodCallHandler(channel, null));

  test(
    'connects to the native API address with this profile’s token',
    () async {
      final dir = await Directory.systemTemp.createTemp('android-core-test');
      addTearDown(() => dir.delete(recursive: true));
      final sep = Platform.pathSeparator;
      await File('${dir.path}$sep${CoreLocator.tokenFile}')
          .writeAsString('test-profile-token');
      await File('${dir.path}$sep${CoreLocator.configFile}')
          .writeAsString('{"dashboard":{"listen":"127.0.0.1:1"}}');
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));
      String? token;
      server.listen((request) async {
        token = request.headers.value('X-Local-Token');
        request.response
          ..headers.contentType = ContentType.json
          ..write('{"state":{"phase":"off"}}');
        await request.response.close();
      });
      messenger.setMockMethodCallHandler(channel, (call) async {
        return switch (call.method) {
          'isRunning' => true,
          'dashboardAddress' => '127.0.0.1:${server.port}',
          _ => fail('Unexpected platform call: ${call.method}'),
        };
      });
      final api = await HttpOverrides.runWithHttpOverrides(
        () => AndroidCore(dir.path).connect(),
        _LoopbackHttpOverrides(),
      );
      addTearDown(api.close);
      expect(token, 'test-profile-token');
    },
  );

  test('surfaces a native startup failure instead of waiting for the API', () {
    messenger.setMockMethodCallHandler(channel, (call) async {
      return switch (call.method) {
        'isRunning' => false,
        'startCore' => 'cannot write local API token',
        _ => fail('Unexpected platform call: ${call.method}'),
      };
    });
    return expectLater(
      AndroidCore('').connect(),
      throwsA(
        isA<CoreUnavailable>()
            .having((e) => e.problem, 'problem', CoreProblem.exited)
            .having((e) => e.detail, 'detail', 'cannot write local API token'),
      ),
    );
  });

  test('surfaces VPN service startup failures to the caller', () {
    messenger.setMockMethodCallHandler(channel, (call) async {
      if (call.method == 'setOn') {
        throw PlatformException(
          code: 'start_failed',
          message: 'native core initialization failed',
        );
      }
      return fail('Unexpected platform call: ${call.method}');
    });
    return expectLater(
      AndroidCore.setOn(true),
      throwsA(
        isA<CoreApiException>().having(
          (e) => e.message,
          'message',
          'native core initialization failed',
        ),
      ),
    );
  });

  test('waits for native VPN startup completion', () async {
    final nativeCompletion = Completer<void>();
    messenger.setMockMethodCallHandler(channel, (call) async {
      expect(call.method, 'setOn');
      await nativeCompletion.future;
      return null;
    });
    var completed = false;
    final request = AndroidCore.setOn(true).then((_) => completed = true);
    await Future<void>.delayed(Duration.zero);
    expect(completed, isFalse);
    nativeCompletion.complete();
    await request;
    expect(completed, isTrue);
  });

  test('the app start reads the app routing without rebuilding the VPN', () async {
    Object? args;
    messenger.setMockMethodCallHandler(channel, (call) async {
      switch (call.method) {
        case 'connectionMode':
          return 'vpn';
        case 'showSpeed':
        case 'isTv':
        case 'routingEnabled':
          return false;
        case 'appRouting':
          args = call.arguments;
          return <String, Object?>{'mode': 'exclude'};
      }
      fail('Unexpected platform call: ${call.method}');
    });
    await AndroidCore.loadMode();
    expect(args, {'suggest': false});
  });
}
