import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:arman_vpn/android_bootstrap.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('app/android');
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;

  tearDown(() => messenger.setMockMethodCallHandler(channel, null));

  testWidgets(
    'renders Flutter immediately and offers retry if Android startup stalls',
    (tester) async {
      final pendingDataDir = Completer<String>();
      messenger.setMockMethodCallHandler(channel, (call) async {
        if (call.method == 'dataDir') return pendingDataDir.future;
        throw MissingPluginException('Unexpected Android method ${call.method}');
      });

      await tester.pumpWidget(const AndroidBootstrap());

      // This is the frame that must replace Android's native launch screen.
      expect(find.text('AROPL VPN'), findsOneWidget);
      expect(find.text('Preparing app…'), findsOneWidget);

      // A stalled platform channel is bounded; the Flutter UI becomes retryable.
      await tester.pump(const Duration(seconds: 8));
      await tester.pump();
      expect(find.text('App initialization failed'), findsOneWidget);
      expect(find.text('Retry'), findsOneWidget);

      pendingDataDir.complete('/tmp/unused-test-dir');
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );
}
