import 'package:flutter_test/flutter_test.dart';
import 'package:arman_vpn/core/models.dart';

void main() {
  CoreStatus status({
    Map<String, Object?> warp = const {},
    bool on = true,
    String upstream = '',
  }) => CoreStatus.fromJson({
    'state': {'phase': on ? 'running' : 'off'},
    'upstream_proxy': upstream,
    'warp': {'available': true, 'on': true, ...warp},
  });

  test('the Telegram calls switch follows "always" and WARP carrying', () {
    // "Always through WARP", any path, also before a connect.
    expect(status(warp: {'always': true}, on: false).telegramCallsOn(), isTrue);
    // Automatic: on only while WARP carries the connections, until the user
    // turns it off.
    expect(status(warp: {'active': true}).telegramCallsOn(), isTrue);
    expect(
      status(warp: {'active': true}).telegramCallsOn(manualOff: true),
      isFalse,
    );
    expect(status().telegramCallsOn(), isFalse);
    expect(
      status(warp: {'active': true}, on: false).telegramCallsOn(),
      isFalse,
    );
    // WARP alone is not this switch's; the upstream proxy takes WARP's place.
    expect(
      status(warp: {'active': true, 'only': true}).telegramCallsOn(),
      isFalse,
    );
    expect(
      status(
        warp: {'always': true, 'active': true},
        upstream: '127.0.0.1:1080',
      ).telegramCallsOn(),
      isFalse,
    );
  });
}
