import 'dart:async';
import 'dart:convert';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:arman_vpn/app_info.dart';
import 'package:arman_vpn/app_settings.dart';
import 'package:arman_vpn/core/core_api.dart';
import 'package:arman_vpn/core/core_controller.dart';
import 'package:arman_vpn/ui/overview_page.dart' show debugContourPaints;
import 'package:arman_vpn/core/models.dart';
import 'package:arman_vpn/core/relay_test.dart';
import 'package:arman_vpn/core/updates.dart';
import 'package:arman_vpn/core/announcements.dart';
import 'package:arman_vpn/core/android_core.dart';
import 'package:arman_vpn/l10n/app_localizations.dart';
import 'package:arman_vpn/ui/app.dart';
import 'package:arman_vpn/ui/format.dart' show ltr;
import 'package:arman_vpn/ui/settings_page.dart' show SettingsGroup;
import 'package:arman_vpn/ui/signin_dialog.dart';
import 'package:arman_vpn/ui/widgets.dart';

Map<String, Object?> _account(
  String id,
  String status, {
  bool active = false,
}) => {
  'id': id,
  'name': '$id@example.com',
  'email': '$id@example.com',
  'enabled': true,
  'active': active,
  'status': status,
  'usage': {'limit_bytes': 50 << 30, 'remaining_bytes': 30 << 30},
  'used_percent': 40,
};

/// An in-memory core; it never opens a socket.
class FakeApi implements CoreApi {
  String mode = 'set';

  /// False for a phone: no system proxy; the proxy is turned on or off.
  bool systemProxySupported = true;
  bool on = true;

  /// Mozilla's recommended location, as its server list names it.
  bool recommended = false;

  /// Whether connection tests pass (false: no internet).
  bool online = true;

  /// False: no account added yet.
  bool hasAccounts = true;

  /// The phone reported no network (no Wi-Fi, no mobile data).
  bool noNetwork = false;

  /// The failure code of a failed connection test.
  String testErrorCode = '';

  bool connectPending = false;

  /// Why the last connect was given up (`connect_failure`).
  String connectFailure = '';

  /// The status's `upstream_proxy`: its address while it is on.
  String upstreamProxy = '';

  /// The status's `exit_mismatch`, as the core would send it.
  Map<String, Object?>? exitMismatch;

  /// Another program's system proxy in place of the core's (`by`).
  String? systemProxyTakenBy;

  /// Times the app asked for set while set.
  int retakes = 0;

  /// The TUN mode is offered (Windows), and the status's `tun`.
  bool tunSupported = false;
  Map<String, Object?>? tun;

  Map<String, Object?> get _lastTest => {
    'at': DateTime.now().toUtc().toIso8601String(),
    'ok': online,
    if (!online && testErrorCode.isNotEmpty) 'error_code': testErrorCode,
    'http_status': online ? 204 : 0,
    'tunnel_ms': 120,
    'tls_ms': 90,
    'response_ms': 70,
    'total_ms': 280,
  };

  int tests = 0;

  @override
  Future<ConnectionTest> test() async {
    tests++;
    return ConnectionTest.fromJson(_lastTest);
  }

  bool portTaken = false;
  String location = '';
  Map<String, Object?> config = {
    'routing': {'enabled': false, 'region': ''},
  };
  final accountsJson = [
    _account('alice', 'ready', active: true),
    _account('bob', 'reauth_required'),
  ];

  @override
  CoreEndpoint get endpoint =>
      CoreEndpoint(Uri.parse('http://127.0.0.1:9'), 'test');

  @override
  void close() {}

  @override
  Future<CoreStatus> status() async => CoreStatus.fromJson({
    'state': portTaken
        ? {
            'phase': 'error',
            'message': 'listen tcp 127.0.0.1:10810: bind: address in use',
            'code': 'proxy_port_in_use',
            'address': '127.0.0.1:10810',
          }
        : on
        ? {'phase': 'running', 'message': ''}
        : {'phase': 'off', 'message': 'Proxy off'},
    'system_proxy': systemProxySupported || tunSupported ? mode : 'clear',
    'system_proxy_supported': systemProxySupported,
    'selection': location,
    if (connectPending) 'connect_pending': true,
    if (connectFailure.isNotEmpty) 'connect_failure': connectFailure,
    if (exitMismatch != null) 'exit_mismatch': exitMismatch,
    if (systemProxyTakenBy != null)
      'system_proxy_taken': {'by': systemProxyTakenBy},
    if (tunSupported) 'tun_supported': true,
    if (tunSupported && tun != null) 'tun': tun,
    if (noNetwork) 'no_network': true,
    if (upstreamProxy.isNotEmpty) 'upstream_proxy': upstreamProxy,
    'proxy': recommended
        ? {
            'listen': '127.0.0.1:10810',
            'country_code': 'REC',
            'country_name': 'Recomended Location',
            'city_name': 'Recomended Location',
            'selection_source': 'recommended_location',
          }
        : {
            'listen': '127.0.0.1:10810',
            'country_code': 'NL',
            'country_name': 'Netherlands',
            'city_name': 'Amsterdam',
            'transport': 'HTTP/3',
          },
    if (recommended)
      'exit': {'ipv4': '192.0.2.7', 'country_code': 'BE', 'city': 'Brussels'},
    'active_account': accountsJson.first,
    'last_test': _lastTest,
    // The core's rule (Daemon.Confirmed) for this fake's states.
    if (on &&
        !portTaken &&
        online &&
        !connectPending &&
        connectFailure.isEmpty &&
        !noNetwork)
      'confirmed': true,
    if (!systemProxySupported)
      'notices': [
        {
          'kind': 'port',
          'detail': '5228',
          'count': 2,
          'hosts': ['mtalk.test'],
        },
      ],
    'accounts': hasAccounts
        ? {'total': 2, 'ready': 1, 'reauth_required': 1}
        : {'total': 0},
    'switch_threshold_percent': 90,
    'version': '9.9',
  });

  @override
  Future<AccountList> accounts() async => AccountList.fromJson({
    'accounts': hasAccounts ? accountsJson : const [],
    'switch_threshold_percent': 90,
  });

  @override
  Future<void> setSystemProxy(String mode) async {
    if (mode == 'set' && this.mode == 'set') {
      retakes++;
      systemProxyTakenBy = null;
    }
    this.mode = mode;
  }

  @override
  Future<void> setPower(bool on) async => this.on = on;

  @override
  Future<RoutingInfo> routing() async => RoutingInfo.fromJson({
    'enabled':
        config['routing'] is Map &&
        (config['routing'] as Map)['enabled'] == true,
    'region_rules': ['geosite:ir', 'geoip:ir', 'geoip:private'],
  });

  @override
  Future<LocationList> locations() async => LocationList.fromJson({
    'locations': [
      {
        'code': 'NL',
        'name': 'Netherlands',
        'city': 'Amsterdam',
        'recommended': true,
        'ping_ms': 180,
      },
      {'code': 'DE', 'name': 'Germany', 'city': 'Frankfurt', 'ping_ms': 650},
      // Marked locked in Mozilla's list; listed like any other.
      {'code': 'JP', 'name': 'Japan', 'locked': true, 'ping_error': 'timeout'},
    ],
  });

  @override
  Future<void> setLocation(String country) async => location = country;

  /// The data usage was reset.
  bool usageReset = false;

  @override
  Future<DataUsage> resetUsage() async {
    usageReset = true;
    return usage();
  }

  @override
  Future<DataUsage> usage() async {
    if (usageReset) return DataUsage.fromJson({'days': []});
    String day(int ago) => DateTime.now()
        .subtract(Duration(days: ago))
        .toIso8601String()
        .substring(0, 10);
    return DataUsage.fromJson({
      'days': [
        {
          'date': day(0),
          'vpn': {'up': 2 * 1024 * 1024, 'down': 300 * 1024 * 1024},
          'direct': {'up': 1024, 'down': 5 * 1024 * 1024},
        },
        {
          'date': day(3),
          'vpn': {'up': 0, 'down': 1024 * 1024 * 1024},
          'direct': {'up': 0, 'down': 0},
        },
        // Twelve days in all: two pages.
        for (var ago = 4; ago < 14; ago++)
          {
            'date': day(ago),
            'vpn': {'up': 0, 'down': 7 * 1024},
            'direct': {'up': 0, 'down': 0},
          },
      ],
    });
  }

  /// Delay measurements asked for.
  int pings = 0;

  /// When set, a delay test sends what this sends, as it sends it.
  StreamController<PingEvent>? liveEvents;

  @override
  Stream<PingEvent> pingLocationsLive(
    List<String> codes, {
    bool fresh = false,
  }) async* {
    pings++;
    if (liveEvents case final live?) {
      yield* live.stream;
      return;
    }
    final list = await locations();
    yield PingEvent.fromJson({
      'type': 'start',
      'codes': [for (final l in list.locations) l.code],
    });
    for (final l in list.locations) {
      yield PingEvent.fromJson({
        'type': 'location',
        'location': {
          'code': l.code,
          'name': l.name,
          'ping_ms': l.pingMs,
          'error': l.pingError,
        },
      });
    }
    yield PingEvent.fromJson({
      'type': 'result',
      'result': {
        'locations': [
          for (final l in list.locations)
            {
              'code': l.code,
              'name': l.name,
              'city': l.city,
              'recommended': l.recommended,
              'ping_ms': l.pingMs,
              'error': l.pingError,
            },
        ],
        'pinged_at': '2026-11-25T12:00:00Z',
      },
    });
  }

  /// The proxy's connections, in the order they started; clearing keeps
  /// the open ones, as the core does.
  List<Map<String, Object?>> conns = [
    {
      'id': 1,
      'start': '2026-10-26T10:00:01Z',
      'end': '2026-10-26T10:00:01Z',
      'inbound': 'http',
      'target': 'mail.example.com:993',
      'network': 'tcp',
      'route': 'port',
    },
    {
      'id': 2,
      'start': '2026-10-26T10:00:03Z',
      'end': '2026-10-26T10:00:04Z',
      'inbound': 'socks5',
      'target': 'example.ir:443',
      'network': 'tcp',
      'route': 'direct',
    },
    {
      'id': 3,
      'start': '2026-10-26T10:00:05Z',
      'inbound': 'tun',
      'target': 'web.telegram.org:443',
      'network': 'tcp',
      'route': 'vpn',
      'transport': 'h2',
      'up': 2048,
      'down': 1048576,
    },
  ];

  @override
  Future<List<ProxyConnection>> connections() async => [
    for (final c in conns) ProxyConnection.fromJson(c),
  ];

  @override
  Future<List<ProxyConnection>> clearConnections() async {
    conns = [
      for (final c in conns)
        if (c['end'] == null) c,
    ];
    return connections();
  }

  int logReads = 0;

  @override
  Future<List<LogEntry>> logs(int after) async {
    logReads++;
    return after > 0
        ? const []
        : [
            LogEntry.fromJson({
              'id': 1,
              'level': 'INFO',
              'message': 'proxy started',
            }),
            LogEntry.fromJson({
              'id': 2,
              'level': 'WARN',
              'message': 'renewal slow',
            }),
          ];
  }

  @override
  Future<Map<String, Object?>> settings() async =>
      jsonDecode(jsonEncode(config)) as Map<String, Object?>;

  @override
  Future<void> saveSettings(Map<String, Object?> config) async =>
      this.config = config;

  String? relayTestAddress;
  Stream<RelayTestEvent> relayEvents = const Stream.empty();

  @override
  Stream<RelayTestEvent> testRelay(String url) {
    relayTestAddress = url;
    return relayEvents;
  }

  /// The programs running on the computer (GET /api/tun/programs).
  List<Map<String, Object?>> running = [];

  @override
  Future<List<RunningProgram>> runningPrograms() async => [
    for (final p in running) RunningProgram.fromJson(p),
  ];

  /// The email of the last sign-in started.
  String signInEmail = '';

  /// What a started sign-in answers; otherwise it is working, as the
  /// core's is, and the next read finds the password accepted and an email
  /// code asked for.
  Map<String, Object?>? signInOutcome;

  /// Overrides the usual email-code step when the sign-in is polled.
  Map<String, Object?>? signInProgress;

  @override
  Future<SignInState> startSignIn(String email, String password) async {
    signInEmail = email;
    return SignInState.fromJson({
      'id': 's1',
      'email': email,
      'step': SignInStep.working,
      ...?signInOutcome,
    });
  }

  @override
  Future<SignInState> signInState(String id) async => SignInState.fromJson({
    'id': id,
    'email': signInEmail,
    'step': SignInStep.needEmailCode,
    'password_accepted': true,
    ...?signInProgress,
  });

  @override
  Future<void> cancelSignIn(String id) async {}

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

/// No endless animations (the connected button breathes), as with
/// Windows' animation effects off.
void stillMotion(WidgetTester tester) {
  tester.platformDispatcher.accessibilityFeaturesTestValue =
      const FakeAccessibilityFeatures(disableAnimations: true);
  addTearDown(tester.platformDispatcher.clearAccessibilityFeaturesTestValue);
}

/// A button, of any kind, showing [text]; not the same words elsewhere.
Finder button(String text) => find.ancestor(
  of: find.text(text),
  matching: find.byWidgetPredicate((w) => w is ButtonStyleButton),
);

void main() {
  _connectingRingTests();
  testWidgets('shows the state, turns the VPN off, lists accounts', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    expect(find.text('Connected'), findsOneWidget);
    // Where the traffic goes: the country, under how it was chosen.
    expect(find.text('Netherlands'), findsOneWidget);
    expect(find.text('Recommended location'), findsOneWidget);
    expect(find.textContaining('Amsterdam'), findsNothing);
    // The data used rather than the email.
    expect(find.text('Data used'), findsOneWidget);
    expect(find.textContaining('@example.com'), findsNothing);
    // The two modes, picked by name; System proxy is on.
    expect(find.text('Proxy'), findsOneWidget);
    expect(find.text('System proxy'), findsOneWidget);
    expect(find.textContaining('Windows and most apps'), findsOneWidget);

    // Proxy mode: Windows is left alone, and nothing disconnects.
    await tester.tap(find.text('Proxy'));
    await tester.pumpAndSettle();
    expect(api.mode, 'clear');
    expect(find.text('Connected'), findsOneWidget);
    expect(find.text('Netherlands'), findsOneWidget);
    // The proxy's address shows when the mouse is over Proxy.
    expect(
      find.byTooltip('Proxy service active · 127.0.0.1:10810'),
      findsOneWidget,
    );
    expect(find.textContaining('Only apps set up'), findsOneWidget);

    await tester.tap(find.text('System proxy'));
    await tester.pumpAndSettle();
    expect(api.mode, 'set');
    expect(find.text('Connected'), findsOneWidget);

    // The button turns the proxy off, and on again.
    await tester.tap(find.byTooltip('Click to disconnect'));
    await tester.pumpAndSettle();
    expect(api.on, isFalse);
    expect(find.text('Disconnected'), findsOneWidget);
    await tester.tap(find.byTooltip('Click to connect'));
    await tester.pumpAndSettle();
    expect(api.on, isTrue);
    expect(find.text('Connected'), findsOneWidget);

    await tester.tap(find.text('Accounts').first);
    await tester.pumpAndSettle();
    expect(find.text('alice@example.com'), findsOneWidget);
    expect(find.text('Needs sign-in'), findsOneWidget);
    expect(find.text('Sign in again'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('explains a missing core', (tester) async {
    stillMotion(tester);
    final core = CoreController(
      () async => throw const CoreUnavailable(
        CoreProblem.noCore,
        'C:/x/arman-vpn-core.exe',
      ),
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    expect(find.text("Can't reach the core"), findsOneWidget);
    expect(
      find.text(
        'The core program was not found next to the app (C:/x/arman-vpn-core.exe).',
      ),
      findsOneWidget,
    );

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('speaks Persian right to left', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final core = CoreController(
      () async => FakeApi(),
      pollInterval: const Duration(hours: 1),
    );
    final settings = AppSettings()..language = 'fa';
    await tester.pumpWidget(VpnApp(core: core, settings: settings));
    core.start();
    await tester.pumpAndSettle();

    expect(find.text('متصل'), findsOneWidget);
    expect(
      Directionality.of(tester.element(find.text('متصل'))),
      TextDirection.rtl,
    );

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('a system language the app lacks gives English, not Arabic', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    tester.platformDispatcher.localesTestValue = const [
      Locale('de', 'DE'),
      Locale('it'),
    ];
    addTearDown(tester.platformDispatcher.clearLocalesTestValue);

    final core = CoreController(
      () async => FakeApi(),
      pollInterval: const Duration(hours: 1),
    );
    // No language chosen: first run, or "System default".
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    final context = tester.element(find.text('Connected'));
    expect(Localizations.localeOf(context), const Locale('en'));
    expect(Directionality.of(context), TextDirection.ltr);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('the sign-in form is one a password manager fills and saves', (
    tester,
  ) async {
    stillMotion(tester);
    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    core.start();
    await tester.pumpWidget(
      MaterialApp(
        localizationsDelegates: VpnApp.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => TextButton(
            onPressed: () => showSignInDialog(context, core),
            child: const Text('add'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final calls = <MethodCall>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.textInput,
      (call) async {
        calls.add(call);
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.textInput,
        null,
      ),
    );
    await tester.tap(find.text('add'));
    await tester.pumpAndSettle();

    final fields = tester
        .widgetList<TextField>(find.byType(TextField))
        .toList();
    expect(fields[0].autofillHints, contains(AutofillHints.email));
    expect(fields[1].autofillHints, [AutofillHints.password]);
    expect(find.byType(AutofillGroup), findsOneWidget);

    await tester.enterText(find.byType(TextField).at(0), 'me@example.com');
    await tester.enterText(find.byType(TextField).at(1), 'secret-pass');
    calls.clear();
    List<MethodCall> finish() => calls
        .where((c) => c.method == 'TextInput.finishAutofillContext')
        .toList();
    await tester.tap(find.widgetWithText(FilledButton, 'Sign in'));
    await tester.pump();
    await tester.pump();
    // Until Mozilla accepts the password, the form stays (the button busy)
    // and nothing is offered for saving.
    expect(api.signInEmail, 'me@example.com');
    expect(find.byType(AutofillGroup), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    expect(finish(), isEmpty);

    // The next read finds it accepted: the save is asked for, then the
    // form's cancel when it closes follows (the engine ignores it then: no
    // field is connected any more).
    await tester.pump(const Duration(seconds: 1));
    await tester.pump();
    await tester.pump();
    expect(finish(), isNotEmpty);
    expect(finish().first.arguments, true);

    // The code step's field is offered one-time codes.
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(find.byType(TextField)).autofillHints, [
      AutofillHints.oneTimeCode,
    ]);
    // The emailed code takes digits only, from the number keyboard; a
    // Persian keyboard's digits become 0-9.
    final code = tester.widget<TextField>(find.byType(TextField));
    expect(code.keyboardType, TextInputType.number);
    await tester.enterText(find.byType(TextField), '۱۲a3 4-۵٦');
    expect(code.controller!.text, '123456');

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('direct sign-in shows a 406 only after the final failure', (
    tester,
  ) async {
    stillMotion(tester);
    final api = FakeApi()
      ..signInOutcome = {
        'password_accepted': true,
        'error': 'Token request returned HTTP 406.',
        'error_code': SignInError.tokenBlocked,
      };
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    core.start();
    await tester.pumpWidget(
      MaterialApp(
        locale: const Locale('en'),
        localizationsDelegates: VpnApp.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => TextButton(
            onPressed: () => showSignInDialog(context, core),
            child: const Text('add'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('add'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).at(0), 'me@example.com');
    await tester.enterText(find.byType(TextField).at(1), 'pw');
    await tester.tap(find.widgetWithText(FilledButton, 'Sign in'));
    await tester.pump();
    await tester.pump();

    final l = lookupAppLocalizations(const Locale('en'));
    expect(find.text(l.signingIn), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    expect(find.textContaining('406'), findsNothing);

    api.signInProgress = {...api.signInOutcome!, 'step': SignInStep.failed};
    await tester.pump(const Duration(seconds: 1));
    await tester.pumpAndSettle();
    expect(find.text(l.browserSignInBlocked), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('a blocked browser sign-in retries in the browser', (
    tester,
  ) async {
    stillMotion(tester);
    final core = CoreController(() async => FakeApi());
    addTearDown(core.dispose);
    const rawError =
        "Mozilla's security check refused this sign-in from here. "
        'Sign in with the browser in the Arman VPN app instead.';
    final state = SignInState.fromJson({
      'email': 'me@example.com',
      'step': SignInStep.failed,
      'error': rawError,
      'error_code': 'blocked',
    });
    var retries = 0;
    await tester.pumpWidget(
      MaterialApp(
        locale: const Locale('en'),
        localizationsDelegates: VpnApp.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => TextButton(
            onPressed: () => showSignInDialog(
              context,
              core,
              started: state,
              onBrowserRetry: () => retries++,
            ),
            child: const Text('add'),
          ),
        ),
      ),
    );
    await tester.tap(find.text('add'));
    await tester.pumpAndSettle();

    expect(
      find.text(
        'Mozilla did not complete the final step of adding the account '
        '(HTTP 406).',
      ),
      findsOneWidget,
    );
    expect(find.text(rawError), findsNothing);
    expect(retries, 0);

    await tester.tap(find.widgetWithText(FilledButton, 'Try again'));
    await tester.pumpAndSettle();

    expect(retries, 1);
    expect(find.byType(AlertDialog), findsNothing);
    expect(find.byType(TextField), findsNothing);
  });

  testWidgets('an email without an account says so and how to make one', (
    tester,
  ) async {
    stillMotion(tester);
    final api = FakeApi()
      ..signInOutcome = {
        'step': SignInStep.failed,
        'message': 'The account was not added.',
        'error': 'No Firefox Account exists for this email.',
        'error_code': SignInError.noAccount,
      };
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    core.start();
    await tester.pumpWidget(
      MaterialApp(
        locale: const Locale('fa'),
        localizationsDelegates: VpnApp.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => TextButton(
            onPressed: () => showSignInDialog(context, core),
            child: const Text('add'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('add'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).at(0), 'nobody@example.com');
    await tester.enterText(find.byType(TextField).at(1), 'pw');
    await tester.tap(find.byType(FilledButton));
    await tester.pumpAndSettle();

    final l = lookupAppLocalizations(const Locale('fa'));
    // The form is back with the email as typed, to correct it.
    expect(find.text(l.signInFailed), findsNothing);
    expect(find.text('nobody@example.com'), findsOneWidget);
    expect(find.text(l.signInNoAccount), findsOneWidget);
    expect(find.text(l.signInNoAccountHint), findsOneWidget);
    expect(find.text(l.createAccountButton), findsOneWidget);
    expect(find.textContaining('No Firefox Account'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('an account without a password offers to set one', (
    tester,
  ) async {
    stillMotion(tester);
    final api = FakeApi()
      ..signInOutcome = {
        'step': SignInStep.failed,
        'message': 'The account was not added.',
        'error': 'This account has no password.',
        'error_code': SignInError.noPassword,
      };
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    core.start();
    await tester.pumpWidget(
      MaterialApp(
        locale: const Locale('fa'),
        localizationsDelegates: VpnApp.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => TextButton(
            onPressed: () => showSignInDialog(context, core),
            child: const Text('add'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('add'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).at(0), 'google@example.com');
    await tester.enterText(find.byType(TextField).at(1), 'pw');
    await tester.tap(find.byType(FilledButton));
    await tester.pumpAndSettle();

    final l = lookupAppLocalizations(const Locale('fa'));
    // Its own text, and the button to set a password instead of Try again.
    expect(find.text(l.signInNoPassword), findsOneWidget);
    expect(find.text(l.setPasswordButton), findsOneWidget);
    expect(find.text(l.tryAgain), findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('a wrong password keeps the form and what was typed', (
    tester,
  ) async {
    stillMotion(tester);
    final api = FakeApi()
      ..signInOutcome = {
        'step': SignInStep.failed,
        'error': 'Incorrect password.',
        'error_code': SignInError.wrongPassword,
      };
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    core.start();
    await tester.pumpWidget(
      MaterialApp(
        localizationsDelegates: VpnApp.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => TextButton(
            onPressed: () => showSignInDialog(context, core),
            child: const Text('add'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final calls = <MethodCall>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.textInput,
      (call) async {
        calls.add(call);
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.textInput,
        null,
      ),
    );
    bool saveAsked() => calls.any(
      (c) =>
          c.method == 'TextInput.finishAutofillContext' && c.arguments == true,
    );
    await tester.tap(find.text('add'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).at(0), 'me@example.com');
    await tester.enterText(find.byType(TextField).at(1), 'almost-righ');
    await tester.tap(find.widgetWithText(FilledButton, 'Sign in'));
    await tester.pumpAndSettle();

    final l = lookupAppLocalizations(const Locale('en'));
    expect(find.text(l.signInWrongPassword), findsOneWidget);
    // A refused password is not offered for saving.
    expect(saveAsked(), isFalse);
    final fields = tester
        .widgetList<TextField>(find.byType(TextField))
        .toList();
    expect(fields, hasLength(2));
    expect(fields[0].controller!.text, 'me@example.com');
    expect(fields[1].controller!.text, 'almost-righ');
    expect(fields[1].focusNode!.hasFocus, isTrue);
    expect(find.widgetWithText(FilledButton, 'Sign in'), findsOneWidget);

    // Sending the corrected password starts a new sign-in.
    api.signInOutcome = null;
    await tester.enterText(find.byType(TextField).at(1), 'almost-right');
    await tester.tap(find.widgetWithText(FilledButton, 'Sign in'));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    await tester.pump();
    await tester.pumpAndSettle();
    // Accepted: now it is offered.
    expect(saveAsked(), isTrue);
    expect(find.text(l.signInWrongPassword), findsNothing);
    expect(find.text(l.stepEmailCode('me@example.com')), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('the welcome page sets the language and the routing', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    final settings = AppSettings()
      ..firstRun = true
      ..language = 'en';
    await tester.pumpWidget(VpnApp(core: core, settings: settings));
    core.start();
    await tester.pumpAndSettle();
    expect(find.text('Welcome'), findsOneWidget);

    // Persian brings Iran's routing with it.
    await tester.tap(find.text('English'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('فارسی').last);
    await tester.pumpAndSettle();
    expect(find.text('خوش آمدید'), findsOneWidget);
    expect(find.text('ایران'), findsOneWidget);

    await tester.tap(find.text('شروع'));
    await tester.pumpAndSettle();
    expect(settings.firstRun, isFalse);
    expect(settings.language, 'fa');
    expect(api.config['routing'], {'enabled': true, 'region': 'ir'});
    expect(find.text('متصل'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets(
    'Android first-run routing saves the detected country and keeps English',
    (tester) async {
      stillMotion(tester);
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final api = FakeApi();
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      );
      final settings = AppSettings()
        ..firstRun = true
        ..language = 'en'
        ..firstRunRegion = 'ir';
      await tester.pumpWidget(VpnApp(core: core, settings: settings));
      core.start();
      await tester.pumpAndSettle();
      expect(find.text('Iran'), findsOneWidget);
      await tester.tap(find.text('Start'));
      await tester.pumpAndSettle();
      expect(settings.language, 'en');
      expect(settings.firstRun, isFalse);
      expect(api.config['routing'], {'enabled': true, 'region': 'ir'});
      await tester.pumpWidget(const SizedBox());
      core.dispose();
    },
  );

  testWidgets(
    'Android first-run country stays independent of language and permits a manual region',
    (tester) async {
      stillMotion(tester);
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final api = FakeApi();
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      );
      final settings = AppSettings()
        ..firstRun = true
        ..language = 'en'
        ..firstRunRegion = 'tr';
      await tester.pumpWidget(VpnApp(core: core, settings: settings));
      core.start();
      await tester.pumpAndSettle();
      expect(find.text('Turkey'), findsOneWidget);
      await tester.tap(find.text('English'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('فارسی').last);
      await tester.pumpAndSettle();
      expect(find.text('ترکیه'), findsOneWidget);
      expect(find.text('ایران'), findsNothing);
      await tester.tap(find.text('ترکیه'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('ایران').last);
      await tester.pumpAndSettle();
      await tester.tap(find.text('شروع'));
      await tester.pumpAndSettle();
      expect(settings.language, 'fa');
      expect(settings.firstRun, isFalse);
      expect(api.config['routing'], {'enabled': true, 'region': 'ir'});
      await tester.pumpWidget(const SizedBox());
      core.dispose();
    },
  );

  testWidgets('offers another port when the proxy port is taken', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()..portTaken = true;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    expect(
      find.text(
        'Port 10810 is used by another program, so the proxy cannot start.',
      ),
      findsOneWidget,
    );
    expect(find.text('Change port'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  for (final (language, connected) in [
    ('zh', '已连接'),
    ('ru', 'Подключено'),
    ('es', 'Conectado'),
    ('tr', 'Bağlı'),
    ('pt', 'Conectado'),
    ('zh_Hant', '已連線'),
    ('vi', 'Đã kết nối'),
    ('ar', 'متصل'),
    ('bn', 'সংযুক্ত'),
    ('fr', 'Connecté'),
    ('hu', 'Csatlakozva'),
    ('id', 'Terhubung'),
    ('az', 'Qoşulub'),
  ]) {
    testWidgets('speaks $language', (tester) async {
      stillMotion(tester);
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);

      final core = CoreController(
        () async => FakeApi(),
        pollInterval: const Duration(hours: 1),
      );
      await tester.pumpWidget(
        VpnApp(core: core, settings: AppSettings()..language = language),
      );
      core.start();
      await tester.pumpAndSettle();
      expect(find.text(connected), findsOneWidget);
      expect(
        Directionality.of(tester.element(find.text(connected))),
        AppSettings.rtlLanguages.contains(language)
            ? TextDirection.rtl
            : TextDirection.ltr,
      );

      await tester.pumpWidget(const SizedBox());
      core.dispose();
    });
  }

  testWidgets('shows the real delay, and the logs for everyone', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    final settings = AppSettings();
    await tester.pumpWidget(VpnApp(core: core, settings: settings));
    core.start();
    await tester.pumpAndSettle();

    // The response time, as v2ray clients show it; no test stages.
    expect(find.text('70 ms'), findsWidgets);
    expect(find.text('Total 280 ms'), findsNothing);
    expect(find.textContaining('Tunnel'), findsNothing);
    expect(find.text('HTTP 204'), findsNothing);
    // The logs are there for everyone.
    expect(find.text('Logs'), findsOneWidget);

    await tester.tap(find.text('Logs'));
    await tester.pumpAndSettle();
    expect(find.textContaining('proxy started'), findsOneWidget);
    expect(find.textContaining('renewal slow'), findsOneWidget);

    // The proxy's connections, in the second tab, in the order they started;
    // how each came and its traffic only when asked for.
    await tester.tap(find.text('Connections'));
    await tester.pump(const Duration(milliseconds: 100));
    await tester.pumpAndSettle();
    expect(find.text('1 open'), findsOneWidget);
    final readsOnConnections = api.logReads;
    await tester.pump(const Duration(seconds: 3));
    expect(api.logReads, readsOnConnections);
    expect(find.text('web.telegram.org:443'), findsOneWidget);
    expect(find.text('Proxy'), findsOneWidget);
    expect(find.text('Direct'), findsOneWidget);
    expect(find.text('Port refused'), findsOneWidget);
    expect(find.textContaining('1.0 MB'), findsNothing);
    expect(find.text('TUN'), findsNothing);
    expect(find.text('TCP'), findsNWidgets(3));
    // The destination gets the most room.
    expect(
      tester.getSize(find.text('web.telegram.org:443')).width,
      greaterThan(100),
    );
    expect(
      tester.getTopLeft(find.text('example.ir:443')).dy,
      lessThan(tester.getTopLeft(find.text('web.telegram.org:443')).dy),
    );
    // Columns are chosen, and the choice is kept.
    await tester.tap(find.byTooltip('Columns'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(CheckboxMenuButton, 'Traffic'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(CheckboxMenuButton, 'Inbound'));
    await tester.pumpAndSettle();
    await tester.tapAt(Offset.zero);
    await tester.pumpAndSettle();
    expect(find.text('TUN'), findsOneWidget);
    expect(find.textContaining('H2'), findsNothing);
    expect(find.textContaining('1.0 MB'), findsOneWidget);
    expect(settings.hiddenConnectionColumns, {'duration'});

    // Clear empties the list, the open ones too, also when the tab opens
    // again; later connections show.
    await tester.tap(find.byTooltip('Clear'));
    await tester.pumpAndSettle();
    expect(find.text('No connections yet.'), findsOneWidget);
    final readsBeforeLog = api.logReads;
    await tester.tap(find.text('Log'));
    await tester.pumpAndSettle();
    expect(api.logReads, greaterThan(readsBeforeLog));
    await tester.tap(find.text('Connections'));
    await tester.pump(const Duration(milliseconds: 100));
    await tester.pumpAndSettle();
    expect(find.text('web.telegram.org:443'), findsNothing);
    api.conns.add({
      'id': 4,
      'start': '2026-10-26T10:00:09Z',
      'target': 'new.example.com:443',
      'route': 'vpn',
    });
    await tester.pump(const Duration(seconds: 1));
    await tester.pumpAndSettle();
    expect(find.text('new.example.com:443'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('a delay test shows each result and slides its row there', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final live = StreamController<PingEvent>();
    final api = FakeApi()..liveEvents = live;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Servers'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
    await tester.pump(const Duration(milliseconds: 500)); // heights settle
    expect(api.pings, 1);

    // Rows move as a person sees them from here on.
    tester.platformDispatcher.clearAccessibilityFeaturesTestValue();
    live.add(
      PingEvent.fromJson({
        'type': 'start',
        'codes': ['NL', 'DE', 'JP'],
      }),
    );
    await tester.pump();
    expect(find.text('0 of 3 tested'), findsOneWidget);
    expect(find.text('Stop'), findsOneWidget);
    double top(String name) => tester.getTopLeft(find.text(name)).dy;
    final first = top('Netherlands'), second = top('Germany');
    expect(first, lessThan(second));

    // Germany answers faster than the Netherlands did: its row goes first,
    // sliding from where it was, not jumping.
    live.add(
      PingEvent.fromJson({
        'type': 'location',
        'location': {
          'code': 'DE',
          'name': 'Germany',
          'city': 'Frankfurt',
          'ping_ms': 40,
        },
      }),
    );
    await tester.pump();
    expect(find.text('40 ms'), findsOneWidget);
    expect(find.text('1 of 3 tested'), findsOneWidget);
    expect(top('Germany'), moreOrLessEquals(second, epsilon: 1));
    await tester.pump(); // the slide starts
    await tester.pump(const Duration(milliseconds: 275));
    expect(top('Germany'), lessThan(second - 1));
    expect(top('Germany'), greaterThan(first + 1));
    await tester.pump(const Duration(milliseconds: 1200));
    expect(top('Germany'), moreOrLessEquals(first, epsilon: 1));
    expect(top('Netherlands'), moreOrLessEquals(second, epsilon: 1));

    live.add(
      PingEvent.fromJson({
        'type': 'result',
        'result': {
          'locations': [
            {
              'code': 'DE',
              'name': 'Germany',
              'city': 'Frankfurt',
              'ping_ms': 40,
            },
            {
              'code': 'NL',
              'name': 'Netherlands',
              'city': 'Amsterdam',
              'recommended': true,
              'ping_ms': 180,
            },
            {'code': 'JP', 'name': 'Japan', 'error': 'timeout'},
          ],
        },
      }),
    );
    await live.close();
    await tester.pump();
    await tester.pumpAndSettle();
    expect(find.text('Stop'), findsNothing);
    expect(top('Germany'), lessThan(top('Netherlands')));

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('lists servers by delay and uses one', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    await tester.tap(find.text('Servers'));
    await tester.pumpAndSettle();
    // Never measured: the page measures the delays as it opens.
    expect(api.pings, 1);
    // The app's choices first, then the locations with their delay.
    expect(find.text('Recommended'), findsOneWidget);
    expect(find.text('Fastest'), findsOneWidget);
    expect(find.text('Netherlands'), findsOneWidget);
    expect(find.text('Germany'), findsOneWidget);
    expect(find.text('180 ms'), findsOneWidget);
    // Every location is in the one list, also one Mozilla marks locked
    // that did not answer; there is nothing to show or hide.
    expect(find.text('Japan'), findsOneWidget);
    expect(find.textContaining('locked'), findsNothing);
    expect(find.byIcon(Icons.lock_outline_rounded), findsNothing);
    // Some answered: the network lets the test through.
    expect(find.textContaining('The servers are blocked'), findsNothing);

    // A tap on a row chooses it.
    await tester.tap(find.text('Germany'));
    await tester.pumpAndSettle();
    expect(api.location, 'DE');
    await tester.tap(find.text('Recommended'));
    await tester.pumpAndSettle();
    expect(api.location, '');
    await tester.tap(find.text('Japan'));
    await tester.pumpAndSettle();
    expect(api.location, 'JP');

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('servers: no location answered, the network is named', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = _UnansweredApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Servers'));
    await tester.pumpAndSettle();
    expect(find.textContaining('The servers are blocked'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('the data used: total, table of days, pages, reset', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 2400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Data usage'));
    await tester.pumpAndSettle();

    // The total first, everything by default: download and upload in large
    // figures, the VPN and direct parts together. Total twice: the card's
    // title and the table's column.
    expect(find.text('Total'), findsNWidgets(2));
    expect(find.text(ltr('1.3 GB')), findsOneWidget);
    expect(find.text(ltr('2.0 MB')), findsNWidgets(2));
    expect(find.text('VPN traffic'), findsNothing);
    // Then the table of days under its column names, newest first: a
    // day's download, upload, and their total together. (Download and
    // Upload twice more: the side menu's speed and total.)
    expect(find.text('Download'), findsNWidgets(4));
    expect(find.text('Upload'), findsNWidgets(4));
    expect(find.text('Today'), findsOneWidget);
    expect(find.text(ltr('305 MB')), findsOneWidget);
    expect(find.text(ltr('307 MB')), findsOneWidget);
    expect(find.text(ltr('1.0 GB')), findsNWidgets(2));
    expect(find.text(ltr('7.0 KB')), findsNWidgets(16));
    expect(find.text('Yesterday'), findsNothing);

    // A tap on a day shows its VPN and direct parts.
    expect(find.text(ltr('300 MB')), findsNothing);
    await tester.tap(find.text('Today'));
    await tester.pumpAndSettle();
    expect(find.text('VPN traffic'), findsOneWidget);
    expect(find.text('Direct traffic'), findsOneWidget);
    expect(find.text(ltr('300 MB')), findsOneWidget);
    expect(find.text(ltr('302 MB')), findsOneWidget);
    expect(find.text(ltr('5.0 MB')), findsNWidgets(2));

    // The last week: the sum of its days.
    await tester.tap(find.text('Last 7 days'));
    await tester.pumpAndSettle();

    // Ten days to a page; the older ones on the next.
    expect(find.text('Page 1 of 2'), findsOneWidget);
    await tester.tap(find.byTooltip('Older days'));
    await tester.pumpAndSettle();
    expect(find.text('Page 2 of 2'), findsOneWidget);
    expect(find.text('Today'), findsNothing);
    expect(find.text(ltr('7.0 KB')), findsNWidgets(4));

    // A reset, once confirmed, starts from zero.
    await tester.tap(find.text('Reset data usage'));
    await tester.pumpAndSettle();
    expect(
      find.text(
        'All data usage history will be deleted. This cannot be undone.',
      ),
      findsOneWidget,
    );
    await tester.tap(find.widgetWithText(FilledButton, 'Reset'));
    await tester.pumpAndSettle();
    expect(api.usageReset, isTrue);
    expect(find.text('Nothing used yet.'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('the phone lists General first, then the groups', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(400, 1500);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()..systemProxySupported = false;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    final tops = [
      for (final name in [
        'General',
        'Servers',
        'Accounts',
        'Network',
        'Connection',
        'Routing',
        'DNS',
        'If Mozilla is blocked',
        'WARP',
        'Relay server',
        'TLS fragmentation',
        'Upstream proxy',
        'App',
        'Logs',
        'About',
      ])
        tester.getTopLeft(find.text(name).first).dy,
    ];
    expect(tops, [...tops]..sort());
    // The group's title and its first row.
    expect(find.text('General'), findsNWidgets(2));

    // The relay server has a row of its own, and is not under Connection too.
    await tester.tap(find.text('Relay server'));
    await tester.pumpAndSettle();
    final field = find.widgetWithText(TextField, 'Relay server');
    expect(field, findsOneWidget);
    await tester.pageBack();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Connection'));
    await tester.pumpAndSettle();
    expect(field, findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('the accounts page offers saving and taking in a backup', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 1400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final core = CoreController(
      () async => FakeApi(),
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Accounts').first);
    await tester.pumpAndSettle();

    // Beside Add account, in plain sight.
    final more = find.byIcon(Icons.more_vert_rounded);
    expect(more, findsOneWidget);
    await tester.tap(more);
    await tester.pumpAndSettle();
    expect(find.text('Save a backup'), findsOneWidget);
    expect(find.text('Import a backup'), findsOneWidget);
    expect(find.text('Backup'), findsNothing);
    await tester.tapAt(Offset.zero);
    await tester.pumpAndSettle();
    expect(find.text('Save a backup'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets(
    'the accounts page shows quota bars and switching for two accounts',
    (tester) async {
      stillMotion(tester);
      tester.view.physicalSize = const Size(1200, 1400);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);

      final api = FakeApi();
      api.accountsJson.last.remove('usage');
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      );
      await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
      core.start();
      await tester.pumpAndSettle();
      await tester.tap(find.text('Accounts').first);
      await tester.pumpAndSettle();

      expect(find.textContaining('0 MB'), findsOneWidget);
      expect(
        tester
            .widgetList<QuotaBar>(find.byType(QuotaBar))
            .map((bar) => bar.percent),
        [40.0, 0.0],
      );
      final row = find.text('Account switching');
      expect(row, findsOneWidget);
      expect(
        find.descendant(
          of: find.ancestor(of: row, matching: find.byType(ListTile)),
          matching: find.textContaining('90%'),
        ),
        findsOneWidget,
      );

      await tester.tap(row);
      await tester.pumpAndSettle();
      final field = find.descendant(
        of: find.byType(AlertDialog),
        matching: find.byType(TextField),
      );
      expect(tester.widget<TextField>(field).controller!.text, '90');
      await tester.enterText(field, '0');
      await tester.tap(find.text('Save'));
      await tester.pumpAndSettle();
      expect(find.textContaining('from 1 to 100'), findsOneWidget);
      expect(api.config['accounts'], isNull);
      await tester.enterText(field, '70');
      await tester.tap(find.text('Save'));
      await tester.pumpAndSettle();
      expect(find.byType(AlertDialog), findsNothing);
      final accounts = api.config['accounts'] as Map<String, Object?>;
      expect(accounts['switch_threshold_percent'], 70);

      // One account: nothing to switch to.
      api.accountsJson.removeLast();
      await core.refresh(accountsToo: true);
      await tester.pumpAndSettle();
      expect(row, findsNothing);

      await tester.pumpWidget(const SizedBox());
      core.dispose();
    },
  );

  testWidgets('a computer lists the settings in the same groups', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 1400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    final list = find.byType(SettingsGroup);
    expect(list, findsNWidgets(3));
    String texts(int i) => tester
        .widgetList<Text>(
          find.descendant(of: list.at(i), matching: find.byType(Text)),
        )
        .map((t) => t.data)
        .join(', ');
    expect(texts(0), 'General, General, Connection, Routing, DNS');
    expect(
      texts(1),
      'If Mozilla is blocked, WARP, Relay server, TLS fragmentation, '
      'Upstream proxy',
    );
    expect(texts(2), 'App, Data usage, Logs, Advanced, Reset settings');

    // Logs, in the side menu too, open that same page.
    await tester.tap(
      find.descendant(of: list.at(2), matching: find.text('Logs')),
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('proxy started'), findsOneWidget);
    expect(list, findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('the relay server is under If Mozilla is blocked', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 1400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Relay server'));
    await tester.pumpAndSettle();

    expect(find.text('Shared relay'), findsOneWidget);
    expect(find.text('Personal relay'), findsOneWidget);
    final field = find.widgetWithText(TextField, 'Relay server');
    // Save goes under the field on a computer too: long addresses need the width.
    final save = find.widgetWithText(FilledButton, 'Save');
    expect(tester.getRect(save).top, greaterThan(tester.getRect(field).bottom));
    expect(tester.getRect(field).width, greaterThan(600));
    await tester.enterText(field, 'http://relay.example');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(find.text('Must be an https:// address.'), findsOneWidget);
    await tester.enterText(field, 'https://relay.example/?secret=k');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    final network = api.config['network'] as Map<String, Object?>;
    expect(network['api_relay'], 'https://relay.example/?secret=k');

    // ECH works by itself: there is nothing to choose.
    expect(find.textContaining('ECH'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  for (final size in [const Size(430, 1000), const Size(1200, 1400)]) {
    testWidgets('shared and personal relay switches are independent at $size', (
      tester,
    ) async {
      stillMotion(tester);
      tester.view.physicalSize = size;
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final api = FakeApi();
      api.config['network'] = <String, Object?>{
        'api_relay_enabled': false,
        'shared_relay_enabled': true,
        'api_relay': '',
      };
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      );
      await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
      core.start();
      await tester.pumpAndSettle();
      await tester.tap(find.text('Settings'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Relay server'));
      await tester.pumpAndSettle();
      final shared = find.descendant(
        of: find.widgetWithText(Panel, 'Shared relay'),
        matching: find.byType(Switch),
      );
      final personal = find.descendant(
        of: find.widgetWithText(Panel, 'Personal relay'),
        matching: find.byType(Switch),
      );
      Map<String, Object?> network() =>
          api.config['network']! as Map<String, Object?>;
      expect(tester.widget<Switch>(shared).value, isTrue);
      expect(tester.widget<Switch>(shared).onChanged, isNotNull);
      expect(tester.widget<Switch>(personal).value, isFalse);
      expect(tester.widget<Switch>(personal).onChanged, isNull);
      await tester.tap(shared);
      await tester.pumpAndSettle();
      expect(network()['shared_relay_enabled'], isFalse);
      expect(network()['api_relay_enabled'], isFalse);
      await tester.tap(shared);
      await tester.pumpAndSettle();
      expect(network()['shared_relay_enabled'], isTrue);
      final field = find.widgetWithText(TextField, 'Relay server');
      await tester.ensureVisible(field);
      await tester.enterText(field, 'https://personal.example/');
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await tester.pumpAndSettle();
      await tester.ensureVisible(personal);
      await tester.tap(personal);
      await tester.pumpAndSettle();
      expect(network()['api_relay_enabled'], isTrue);
      expect(network()['shared_relay_enabled'], isTrue);
      await tester.ensureVisible(shared);
      await tester.tap(shared);
      await tester.pumpAndSettle();
      expect(network()['shared_relay_enabled'], isFalse);
      expect(network()['api_relay_enabled'], isTrue);
      await tester.ensureVisible(personal);
      await tester.tap(personal);
      await tester.pumpAndSettle();
      expect(network()['api_relay_enabled'], isFalse);
      expect(network()['shared_relay_enabled'], isFalse);
      expect(network()['api_relay'], 'https://personal.example/');
      expect(tester.takeException(), isNull);
      await tester.pumpWidget(const SizedBox());
      core.dispose();
    });
  }

  testWidgets('the IP version is Auto until another is chosen', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 1400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Connection').first);
    await tester.pumpAndSettle();

    final row = find.text('IP version');
    await tester.ensureVisible(row);
    await tester.pumpAndSettle();
    expect(find.text('Auto (IPv4, then IPv6)'), findsOneWidget);
    await tester.tap(row);
    await tester.pumpAndSettle();
    await tester.tap(find.text('IPv6 only'));
    await tester.pumpAndSettle();
    expect((api.config['proxy'] as Map<String, Object?>)['ip_version'], 'ipv6');

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  for (final size in [
    const Size(320, 568),
    const Size(430, 1000),
    const Size(1200, 1400),
  ]) {
    testWidgets(
      'relay diagnostics use the unsaved address and show live logs at $size',
      (tester) async {
        stillMotion(tester);
        tester.view.physicalSize = size;
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.reset);
        final language = size.width == 320 ? 'fa' : 'en';
        final l = lookupAppLocalizations(Locale(language));
        final events = StreamController<RelayTestEvent>();
        addTearDown(() => unawaited(events.close()));
        final api = FakeApi()..relayEvents = events.stream;
        api.config['network'] = {
          'api_relay': '',
          'api_relay_enabled': false,
          'shared_relay_enabled': true,
        };
        final before = jsonEncode(api.config);
        final core = CoreController(
          () async => api,
          pollInterval: const Duration(hours: 1),
        );
        await tester.pumpWidget(
          VpnApp(core: core, settings: AppSettings()..language = language),
        );
        core.start();
        await tester.pumpAndSettle();
        await tester.tap(find.text(l.navSettings));
        await tester.pumpAndSettle();
        final relayRow = find.text(l.apiRelay);
        await tester.scrollUntilVisible(
          relayRow,
          200,
          scrollable: find.byType(Scrollable).first,
        );
        await tester.pumpAndSettle();
        await tester.tap(relayRow);
        await tester.pumpAndSettle();
        final button = find.widgetWithText(OutlinedButton, l.testRelay);
        expect(tester.widget<OutlinedButton>(button).onPressed, isNull);
        await tester.enterText(
          find.widgetWithText(TextField, l.apiRelay),
          'https://relay.example/?secret=fixture-secret',
        );
        await tester.pump();
        await tester.ensureVisible(button);
        await tester.pumpAndSettle();
        await tester.tap(button);
        await tester.pump(const Duration(milliseconds: 300));
        final dialog = find.byType(AlertDialog);
        expect(
          find.descendant(of: dialog, matching: find.text(l.relayTestTitle)),
          findsOneWidget,
        );
        expect(
          api.relayTestAddress,
          'https://relay.example/?secret=fixture-secret',
        );
        final step = {
          'stage': 'tls_ech',
          'status': 'warning',
          'code': 'eof',
          'detail': 'TLS connection closed (EOF).',
          'elapsed_ms': 100,
        };
        events.add(RelayTestEvent.fromJson({'step': step}));
        await tester.pump();
        expect(
          find.textContaining('TLS connection closed (EOF).'),
          findsOneWidget,
        );
        final failure = {
          'stage': 'health',
          'status': 'error',
          'code': 'http_429',
          'detail': 'HTTP 429: the hosting service is rate limiting requests.',
          'elapsed_ms': 120,
        };
        events.add(
          RelayTestEvent.fromJson({
            'result': {
              'ok': false,
              'host': 'relay.example',
              'total_ms': 120,
              'steps': [step, failure],
            },
          }),
        );
        await tester.pumpAndSettle();
        expect(find.text(l.relayTestFailed), findsOneWidget);
        expect(find.textContaining('HTTP 429:'), findsOneWidget);
        final closeButton = find.widgetWithText(FilledButton, l.close);
        final copyLabel = tester.getRect(find.text(l.relayTestCopy));
        final retryLabel = tester.getRect(find.text(l.retry));
        final closeRect = tester.getRect(closeButton);
        if (size.width < 480) {
          expect(copyLabel.center.dy, closeTo(retryLabel.center.dy, 1));
          expect(closeRect.top, greaterThan(copyLabel.bottom));
          expect(closeRect.width, greaterThan(size.width * .75));
        } else {
          expect(closeRect.center.dy, closeTo(copyLabel.center.dy, 1));
        }
        expect(
          find.descendant(
            of: dialog,
            matching: find.textContaining('fixture-secret'),
          ),
          findsNothing,
        );
        String? copiedReport;
        tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          (call) async {
            if (call.method == 'Clipboard.setData') {
              copiedReport = (call.arguments as Map)['text'] as String;
            }
            return null;
          },
        );
        addTearDown(
          () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
            SystemChannels.platform,
            null,
          ),
        );
        await tester.tap(find.text(l.relayTestCopy));
        await tester.pump();
        expect(copiedReport, contains('HTTP 429:'));
        expect(copiedReport, isNot(contains('fixture-secret')));
        expect(jsonEncode(api.config), before);
        expect(tester.takeException(), isNull);
        await tester.tap(closeButton);
        await tester.pumpAndSettle();
        await tester.pumpWidget(const SizedBox());
        core.dispose();
      },
    );
  }

  testWidgets(
    'closing relay diagnostics cancels the test and keeps the core available',
    (tester) async {
      stillMotion(tester);
      var cancelled = false;
      final events = StreamController<RelayTestEvent>(
        onCancel: () => cancelled = true,
      );
      addTearDown(events.close);
      final api = FakeApi()..relayEvents = events.stream;
      api.config['network'] = {
        'api_relay': 'https://relay.example/',
        'api_relay_enabled': false,
        'shared_relay_enabled': true,
      };
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      );
      await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
      core.start();
      await tester.pumpAndSettle();
      await tester.tap(find.text('Settings'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Relay server'));
      await tester.pumpAndSettle();
      final button = find.text('Test relay health');
      await tester.ensureVisible(button);
      await tester.tap(button);
      await tester.pump(const Duration(milliseconds: 300));
      expect(find.text('Testing…'), findsOneWidget);
      await tester.pump();
      await tester.tap(find.widgetWithText(FilledButton, 'Close'));
      await tester.pumpAndSettle();
      expect(cancelled, isTrue);
      await core.refresh();
      expect(core.status, isNotNull);
      expect(api.on, isTrue);
      await tester.pumpWidget(const SizedBox());
      core.dispose();
    },
  );

  testWidgets('the MTU field shows the device default until one is set', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 1400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Connection').first);
    await tester.pumpAndSettle();

    final field = find.widgetWithText(TextField, 'MTU');
    await tester.ensureVisible(field);
    await tester.pumpAndSettle();
    // A computer's TUN: 9000 (the tests run on a desktop).
    String shown() => tester.widget<TextField>(field).controller!.text;
    expect(shown(), '9000');

    Future<void> save(String text) async {
      await tester.enterText(field, text);
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.ancestor(of: field, matching: find.byType(Column)).first,
          matching: find.widgetWithText(FilledButton, 'Save'),
        ),
      );
      await tester.pumpAndSettle();
    }

    await save('1400');
    expect((api.config['tun'] as Map<String, Object?>)['mtu'], 1400);
    await save('');
    expect((api.config['tun'] as Map<String, Object?>)['mtu'], 0);
    expect(shown(), '9000');

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('TLS fragmentation is in the list of settings', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 1400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('TLS fragmentation'));
    await tester.pumpAndSettle();

    // Automatic by default.
    bool selected(String label) =>
        tester
            .widget<RadioGroup<String>>(find.byType(RadioGroup<String>).last)
            .groupValue ==
        label;
    expect(selected('auto'), isTrue);
    expect(
      find.text('Tries other methods if the normal connection fails.'),
      findsOneWidget,
    );
    expect(find.text('Normal TLS connection'), findsOneWidget);
    expect(
      find.text('Splits the TLS header at the first byte (0x16)'),
      findsOneWidget,
    );
    expect(
      find.text('Splits the server name (SNI) across TCP packets'),
      findsOneWidget,
    );
    final sni = find.text('Server name (SNI)');
    await tester.ensureVisible(sni);
    await tester.pumpAndSettle();
    await tester.tap(sni);
    await tester.pumpAndSettle();
    expect(
      (api.config['network'] as Map<String, Object?>)['hello_split'],
      'sni',
    );
    expect(selected('sni'), isTrue);

    // Custom WARP SNI is its own option; its field shows only when picked.
    Map<String, Object?> network() =>
        api.config['network'] as Map<String, Object?>;
    final field = find.widgetWithText(TextField, 'Custom WARP SNI (MASQUE)');
    expect(field, findsNothing);
    final custom = find.text('Custom WARP SNI (MASQUE)');
    await tester.ensureVisible(custom);
    await tester.pumpAndSettle();
    await tester.tap(custom);
    await tester.pumpAndSettle();
    expect(selected('custom'), isTrue);
    expect(network()['hello_split'], 'sni');
    await tester.enterText(field, 'chatgpt.com');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(network()['warp_sni'], 'chatgpt.com');
    expect(selected('custom'), isTrue);

    // Saved empty, the custom SNI is gone: the list shows the mode in force.
    await tester.enterText(field, '');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(network()['warp_sni'], '');
    expect(selected('sni'), isTrue);
    expect(field, findsNothing);

    // Picked again for the next step.
    await tester.ensureVisible(custom);
    await tester.pumpAndSettle();
    await tester.tap(custom);
    await tester.pumpAndSettle();
    await tester.enterText(field, 'chatgpt.com');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(selected('custom'), isTrue);

    // Automatic again in one tap, and the custom SNI is dropped.
    final auto = find.text('Automatic');
    await tester.ensureVisible(auto);
    await tester.pumpAndSettle();
    await tester.tap(auto);
    await tester.pumpAndSettle();
    expect(network()['hello_split'], 'auto');
    expect(network()['warp_sni'], '');
    expect(selected('auto'), isTrue);
    expect(field, findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('the upstream proxy is in the list of settings', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 1400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()
      ..config = {
        'proxy': {'listen': '127.0.0.1:10810'},
      };
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Upstream proxy'));
    await tester.pumpAndSettle();

    final address = find.widgetWithText(TextField, 'Proxy address');
    final port = find.widgetWithText(TextField, 'Port');
    final username = find.widgetWithText(TextField, 'Proxy username');
    final password = find.widgetWithText(TextField, 'Proxy password');
    final save = find.widgetWithText(FilledButton, 'Save');
    Future<void> enter(Finder field, String text) async {
      await tester.enterText(field, text);
      await tester.pump();
    }

    Future<void> submit() async {
      await tester.ensureVisible(save);
      await tester.pumpAndSettle();
      await tester.tap(save);
      await tester.pumpAndSettle();
    }

    Map<String, Object?> network() =>
        api.config['network'] as Map<String, Object?>? ?? const {};
    String text(Finder field) =>
        tester.widget<TextField>(field).controller!.text;

    // What the core would refuse is said here.
    await enter(address, '127.0.0.1');
    await submit();
    expect(find.text('Enter a port from 1 to 65535.'), findsOneWidget);
    expect(network()['upstream_proxy'], isNull);
    await enter(address, '');
    await enter(port, '1080');
    await submit();
    expect(
      find.text("Enter the proxy's address, such as 127.0.0.1."),
      findsOneWidget,
    );
    await enter(address, '127.0.0.1');
    await enter(port, '10810');
    await submit();
    expect(
      find.text("That's this app's own proxy. Enter another one."),
      findsOneWidget,
    );
    expect(network()['upstream_proxy'], isNull);

    // A paste: spaces inside it and a port with the address go by themselves.
    await enter(address, ' 127. 0.0.1:10808 ');
    expect(text(address), '127.0.0.1:10808');
    await enter(port, '');
    await enter(username, ' u ');
    await submit();
    expect(text(port), '10808');
    expect(text(address), '127.0.0.1');
    expect(find.text('Fill in both, or leave both empty.'), findsOneWidget);
    expect(network()['upstream_proxy'], isNull);

    await enter(password, ' p ');
    await submit();
    expect(network()['upstream_proxy'], '127.0.0.1:10808');
    expect(network()['upstream_proxy_username'], 'u');
    expect(network()['upstream_proxy_password'], 'p');

    // A failed save leaves a field's caret where it was.
    final portField = tester.widget<TextField>(port).controller!;
    portField.selection = const TextSelection.collapsed(offset: 2);
    await enter(password, '');
    await submit();
    expect(find.text('Fill in both, or leave both empty.'), findsOneWidget);
    expect(portField.selection.baseOffset, 2);
    await enter(password, 'p');

    // An address of IPv6, and a scheme.
    await enter(address, 'socks5://[2001:db8::1]:1080/');
    await submit();
    expect(network()['upstream_proxy'], '[2001:db8::1]:1080');
    expect(text(address), '2001:db8::1');
    expect(text(port), '1080');

    // The kind is found out by the core: none is named.
    expect(network()['upstream_proxy_type'], '');

    // Empty again: directly.
    await enter(address, '');
    await enter(port, '');
    await enter(username, '');
    await enter(password, '');
    await submit();
    expect(network()['upstream_proxy'], '');

    // Turning it on needs an address; the switch stays off without one.
    final toggle = find.byType(Switch);
    Future<void> flip() async {
      await tester.ensureVisible(toggle);
      await tester.pumpAndSettle();
      await tester.tap(toggle);
      await tester.pumpAndSettle();
    }

    await flip();
    expect(
      find.text("Enter the proxy's address, such as 127.0.0.1."),
      findsOneWidget,
    );
    expect(find.text('Enter a port from 1 to 65535.'), findsOneWidget);
    expect(network()['upstream_proxy_enabled'], isNot(true));
    expect(tester.widget<Switch>(toggle).value, isFalse);

    // On with what is filled in.
    await enter(address, '127.0.0.1');
    await enter(port, '1080');
    await flip();
    expect(network()['upstream_proxy_enabled'], isTrue);
    expect(network()['upstream_proxy'], '127.0.0.1:1080');
    expect(tester.widget<Switch>(toggle).value, isTrue);

    // Off keeps everything, on screen and in the settings.
    await flip();
    expect(network()['upstream_proxy_enabled'], isFalse);
    expect(network()['upstream_proxy'], '127.0.0.1:1080');
    expect(text(address), '127.0.0.1');
    expect(text(port), '1080');
    expect(tester.widget<Switch>(toggle).value, isFalse);

    // Saved while off, it stays off; on again needs no typing.
    await enter(port, '1081');
    await submit();
    expect(network()['upstream_proxy_enabled'], isFalse);
    expect(network()['upstream_proxy'], '127.0.0.1:1081');
    await flip();
    expect(network()['upstream_proxy_enabled'], isTrue);
    expect(network()['upstream_proxy'], '127.0.0.1:1081');

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets(
    'in Persian the upstream proxy still reads as an address, then a port',
    (tester) async {
      stillMotion(tester);
      tester.view.physicalSize = const Size(1200, 1400);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);

      final api = FakeApi();
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      );
      final settings = AppSettings()..language = 'fa';
      await tester.pumpWidget(VpnApp(core: core, settings: settings));
      core.start();
      await tester.pumpAndSettle();
      await tester.tap(find.text('تنظیمات').first);
      await tester.pumpAndSettle();
      await tester.tap(find.text('پروکسی بالادستی'));
      await tester.pumpAndSettle();
      final address = find.widgetWithText(TextField, 'آدرس پروکسی');
      final port = find.widgetWithText(TextField, 'پورت');
      expect(tester.getCenter(address).dx, lessThan(tester.getCenter(port).dx));
      for (final field in [address, port]) {
        final widget = tester.widget<TextField>(field);
        expect(widget.textAlign, TextAlign.left);
        expect(widget.textDirection, TextDirection.ltr);
      }

      // Tab goes from the address to the port, not back over the page's order.
      bool focused(Finder field) => tester
          .widget<EditableText>(
            find.descendant(of: field, matching: find.byType(EditableText)),
          )
          .focusNode
          .hasFocus;
      await tester.tap(address);
      await tester.pump();
      expect(focused(address), isTrue);
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      expect(focused(port), isTrue);

      await tester.pumpWidget(const SizedBox());
      core.dispose();
    },
  );

  testWidgets('the home page says while the upstream proxy is on', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 1400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    final mark = find.text('Upstream proxy is on');
    expect(mark, findsNothing);

    api.upstreamProxy = '127.0.0.1:1080';
    await core.refresh();
    await tester.pumpAndSettle();
    expect(mark, findsOneWidget);

    // Disconnected too.
    api.on = false;
    await core.refresh();
    await tester.pumpAndSettle();
    expect(mark, findsOneWidget);

    // The failure's own button says it then.
    api
      ..on = true
      ..online = false
      ..testErrorCode = 'upstream_proxy';
    await core.refresh();
    await core.runTest();
    await tester.pumpAndSettle();
    expect(find.widgetWithText(TextButton, 'Upstream proxy'), findsOneWidget);
    expect(mark, findsNothing);

    // It opens the setting.
    api
      ..online = true
      ..testErrorCode = '';
    await core.runTest();
    await tester.pumpAndSettle();
    await tester.tap(mark);
    await tester.pumpAndSettle();
    expect(find.widgetWithText(TextField, 'Proxy address'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('a failure through the upstream proxy names it', (tester) async {
    final l = await AppLocalizations.delegate.load(const Locale('en'));
    expect(failureCodeText(l, Failure.upstreamProxy), l.failUpstreamProxy);
    expect(l.failUpstreamProxy, contains('upstream proxy'));
  });

  testWidgets('without an account the servers page says to add one', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()..hasAccounts = false;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    await tester.tap(find.text('Servers'));
    await tester.pumpAndSettle();
    // No delay test, which would fail without an account; the notice
    // with its button instead, and the locations still to choose from.
    expect(api.pings, 0);
    expect(find.text('No accounts yet'), findsOneWidget);
    expect(find.widgetWithText(FilledButton, 'Add account'), findsOneWidget);
    expect(find.text('Netherlands'), findsOneWidget);
    final test = tester.widget<TextButton>(
      find.widgetWithText(TextButton, 'Test real delay'),
    );
    expect(test.onPressed, isNull);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('a refused location offers the recommended one', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    // The chosen location's server refuses the account: the test fails.
    final api = FakeApi()
      ..location = 'JP'
      ..online = false
      ..testErrorCode = Failure.locationRefused;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    expect(
      find.text(
        "This country isn't open to your account. Choose another country.",
      ),
      findsOneWidget,
    );
    await tester.tap(find.text('Use the recommended location'));
    await tester.pumpAndSettle();
    expect(api.location, '');

    // A connect given up for the same reason offers it too.
    api
      ..on = false
      ..online = true
      ..location = 'JP'
      ..connectFailure = Failure.locationRefused;
    await core.refresh();
    await tester.pumpAndSettle();
    expect(
      find.text(
        "This country isn't open to your account. Choose another country.",
      ),
      findsOneWidget,
    );
    expect(find.text('Use the recommended location'), findsOneWidget);

    // Other failures do not.
    api.connectFailure = Failure.unreachable;
    await core.refresh();
    await tester.pumpAndSettle();
    expect(find.text('Use the recommended location'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('warns when the public IP is in another country', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()
      ..location = 'GB'
      ..exitMismatch = {
        'chosen_country_code': 'GB',
        'chosen_country_name': 'United Kingdom',
        'exit_country_code': 'DE',
      };
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    // A soft warning: still connected.
    expect(find.text('Connected'), findsOneWidget);
    expect(
      find.text('You chose United Kingdom, but your IP is in Germany.'),
      findsOneWidget,
    );

    // Never for the recommended location or the fastest one.
    for (final selection in ['', 'fastest']) {
      api.location = selection;
      await core.refresh();
      await tester.pumpAndSettle();
      expect(find.textContaining('but your IP is in'), findsNothing);
    }

    // Nor without a mismatch.
    api
      ..location = 'GB'
      ..exitMismatch = null;
    await core.refresh();
    await tester.pumpAndSettle();
    expect(find.textContaining('but your IP is in'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('opens settings sections and the About tab', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()
      ..config = {
        'proxy': {'listen': '127.0.0.1:10810'},
        'routing': {
          'enabled': true,
          'region': 'ir',
          'direct': ['geoip:ir', 'domain:my.example'],
        },
      };
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Routing'));
    await tester.pumpAndSettle();
    expect(find.text('Direct connection for local sites'), findsOneWidget);
    // The country's rules are in the editable Direct list.
    final direct = find.widgetWithText(TextField, 'Direct');
    expect(
      tester.widget<TextField>(direct).controller!.text,
      'geoip:ir\ndomain:my.example',
    );
    // Restoring puts the region's rules back first, keeping the user's.
    await tester.tap(find.text("Restore the region's rules"));
    await tester.pumpAndSettle();
    final routing = api.config['routing'] as Map<String, Object?>;
    expect(routing['direct'], [
      'geosite:ir',
      'geoip:ir',
      'geoip:private',
      'domain:my.example',
    ]);
    await tester.tap(find.byTooltip('Back'));
    await tester.pumpAndSettle();
    expect(find.text('DNS'), findsOneWidget);

    // Choices open in a dialog in the middle of the window.
    await tester.tap(find.text('General').last);
    await tester.pumpAndSettle();
    await tester.tap(find.text('System default'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    await tester.tap(find.byTooltip('Back'));
    await tester.pumpAndSettle();

    // Esc goes back one level too.
    await tester.tap(find.text('Connection'));
    await tester.pumpAndSettle();
    expect(find.text('Listen on'), findsOneWidget);
    expect(find.text('127.0.0.1 · this device only'), findsOneWidget);
    // The app's port is under Advanced, not here; sleep is a connection
    // setting. Every location is usable: no switch for locked ones.
    expect(find.text('App port'), findsNothing);
    expect(find.text('Allow locked locations'), findsNothing);
    expect(find.text('Sleep when idle after'), findsOneWidget);

    // Changing the proxy port starts from the current one, not from "taken".
    await tester.tap(find.text('Proxy port'));
    await tester.pumpAndSettle();
    expect(find.textContaining('is taken'), findsNothing);
    expect(
      tester.widget<TextField>(find.byType(TextField).last).controller!.text,
      '10810',
    );
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();

    // The proxy login: one form, both fields saved together.
    await tester.tap(find.text('Proxy login'));
    await tester.pumpAndSettle();
    // Its form's Save: after the MTU's in the connection section, before
    // the Worker's at the end of the page.
    final save = find.widgetWithText(FilledButton, 'Save').at(1);
    await tester.enterText(
      find.widgetWithText(TextField, 'Proxy username'),
      'user',
    );
    await tester.ensureVisible(save);
    await tester.pumpAndSettle();
    await tester.tap(save);
    await tester.pumpAndSettle();
    expect(find.text('Fill in both, or leave both empty.'), findsOneWidget);
    await tester.enterText(
      find.widgetWithText(TextField, 'Proxy password'),
      'secret',
    );
    await tester.ensureVisible(save);
    await tester.pumpAndSettle();
    await tester.tap(save);
    await tester.pumpAndSettle();
    final proxy = api.config['proxy'] as Map<String, Object?>;
    expect((proxy['username'], proxy['password']), ('user', 'secret'));

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.text('Listen on'), findsNothing);
    // The saved notice at the bottom goes first: Advanced, the list's last
    // row, sits under it.
    await tester.pump(const Duration(seconds: 5));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Advanced'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Advanced'));
    await tester.pumpAndSettle();
    // Only the computer's app port and web dashboard.
    expect(find.text('App port'), findsOneWidget);
    expect(find.text('Web dashboard'), findsOneWidget);
    expect(find.byType(Switch), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.text('DNS'), findsOneWidget);

    // The accounts page says where to make an account.
    await tester.tap(
      find.descendant(
        of: find.byType(NavigationRail),
        matching: find.text('Accounts'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text("Don't have a Firefox Account?"), findsOneWidget);
    expect(find.text('accounts.firefox.com'), findsOneWidget);

    await tester.tap(find.text('About'));
    await tester.pumpAndSettle();
    expect(find.text('9.9'), findsOneWidget);
    expect(find.text('Check for updates'), findsWidgets);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets(
    'a tile home request leaves nested pages and selects Home without changing VPN power',
    (tester) async {
      stillMotion(tester);
      tester.view.physicalSize = const Size(400, 860);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final api = FakeApi();
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      );
      await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
      core.start();
      await tester.pumpAndSettle();
      await tester.tap(find.text('Settings'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Accounts'));
      await tester.pumpAndSettle();
      expect(find.byType(AppBar), findsOneWidget);
      final wasOn = api.on;
      AndroidCore.homeRequests.value++;
      await tester.pumpAndSettle();
      expect(find.byType(AppBar), findsNothing);
      expect(
        tester.widget<NavigationBar>(find.byType(NavigationBar)).selectedIndex,
        0,
      );
      expect(find.text('Data used'), findsOneWidget);
      expect(api.on, wasOn);
      await tester.pumpWidget(const SizedBox());
      core.dispose();
    },
  );

  testWidgets(
    'Windows sidebar labels retain the resolved app font in both themes',
    (tester) async {
      stillMotion(tester);
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final settings = AppSettings();
      final core = CoreController(
        () async => FakeApi(),
        pollInterval: const Duration(hours: 1),
      );
      await tester.pumpWidget(VpnApp(core: core, settings: settings));
      core.start();
      await tester.pumpAndSettle();
      for (final language in ['en', 'fa']) {
        for (final mode in [ThemeMode.light, ThemeMode.dark]) {
          settings.update(language: language, themeMode: mode);
          await tester.pumpAndSettle();
          final rail = find.byType(NavigationRail);
          final theme = Theme.of(tester.element(rail));
          final expected = language == 'en' ? 'Inter' : 'Vazirmatn';
          expect(theme.textTheme.labelLarge!.fontFamily, expected);
          for (final label
              in language == 'en'
                  ? ['Overview', 'Accounts']
                  : ['نمای کلی', 'حساب‌ها']) {
            final text = find.descendant(of: rail, matching: find.text(label));
            expect(
              DefaultTextStyle.of(tester.element(text)).style.fontFamily,
              expected,
            );
          }
          expect(tester.takeException(), isNull);
        }
      }
      await tester.pumpWidget(const SizedBox());
      core.dispose();
    },
    variant: TargetPlatformVariant.only(TargetPlatform.windows),
  );

  testWidgets('a phone gets Home and Settings, and pages with a back bar', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(400, 860);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final core = CoreController(
      () async => FakeApi(),
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    expect(find.text('Home'), findsOneWidget);
    expect(find.text('Settings'), findsOneWidget);
    expect(find.text('Logs'), findsNothing);

    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Accounts'));
    await tester.pumpAndSettle();
    // The accounts page under its own top bar, with a back button.
    expect(find.byType(AppBar), findsOneWidget);
    expect(find.text('alice@example.com'), findsOneWidget);
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(find.text('Network'), findsOneWidget);

    // Back on the Settings tab goes Home rather than out of the app.
    final popped = await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(popped, isTrue);
    expect(find.text('Network'), findsNothing);
    expect(find.text('Data used'), findsOneWidget);

    // Logs cleared stay cleared when the page opens again.
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.scrollUntilVisible(
      find.text('Logs'),
      300,
      scrollable: find
          .ancestor(of: find.text('Network'), matching: find.byType(Scrollable))
          .first,
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Logs'));
    await tester.pumpAndSettle();
    expect(find.textContaining('proxy started'), findsOneWidget);
    await tester.tap(find.byTooltip('Clear'));
    await tester.pumpAndSettle();
    expect(find.textContaining('proxy started'), findsNothing);
    await tester.pageBack();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Logs'));
    await tester.pumpAndSettle();
    expect(find.textContaining('proxy started'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('a phone in Persian lays the settings out right to left', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(400, 860);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final core = CoreController(
      () async => FakeApi(),
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(
      VpnApp(core: core, settings: AppSettings()..language = 'fa'),
    );
    core.start();
    await tester.pumpAndSettle();

    await tester.tap(find.text('تنظیمات').last);
    await tester.pumpAndSettle();
    await tester.tap(find.text('عمومی').last);
    await tester.pumpAndSettle();
    // One row per setting: the name on the right (the start), the switch
    // at the end, on the left.
    final label = tester.getRect(find.text('نمایش IP عمومی'));
    final control = tester.getRect(find.byType(Switch).first);
    expect(label.right, greaterThan(300));
    expect(control.right, lessThan(label.left));
    expect((control.center.dy - label.center.dy).abs(), lessThan(24));
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    await tester.scrollUntilVisible(
      find.text('سرور رله'),
      200,
      scrollable: find.byType(Scrollable).first,
    );
    await tester.tap(find.text('سرور رله'));
    await tester.pumpAndSettle();
    // A text setting's Save goes under its field, which keeps the width.
    final field = tester.getRect(find.byType(TextField).first);
    final save = tester.getRect(find.byType(FilledButton).first);
    expect(save.top, greaterThan(field.bottom));
    expect(field.width, greaterThan(300));

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  testWidgets('a phone turns the whole proxy on and off', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(400, 860);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()
      ..systemProxySupported = false
      ..recommended = true;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
      turnOn: (on) async => api.on = on,
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    // On, with no system proxy: connected, not "proxy only".
    expect(find.text('Connected'), findsOneWidget);
    // Connected through the recommended location: the exit's country,
    // without the city, under "Recommended location".
    expect(find.text('Recommended location'), findsOneWidget);
    expect(find.text('Belgium'), findsOneWidget);
    expect(find.textContaining('Brussels'), findsNothing);
    // No public IP on the phone's home.
    expect(find.textContaining('192.0.2.7'), findsNothing);
    // The data used, in the ring and in large type; the email is not on
    // the phone's home.
    expect(find.textContaining('40%'), findsOneWidget);
    expect(find.text('Data used'), findsOneWidget);
    expect(find.textContaining('20.0 GB'), findsOneWidget);
    expect(find.textContaining('@example.com'), findsNothing);
    // Apps in the VPN trying refused ports are no news on the phone.
    expect(find.textContaining('5228'), findsNothing);
    // The local address is not shown unless shared with the LAN.
    expect(find.textContaining('10810'), findsNothing);

    await tester.tap(find.byTooltip('Tap to disconnect'));
    await tester.pumpAndSettle();
    expect(api.on, isFalse);
    expect(find.text('Disconnected'), findsOneWidget);
    // Off: the chosen location, the recommended one by default.
    expect(find.text('Location'), findsOneWidget);
    expect(find.text('Recommended location'), findsOneWidget);

    await tester.tap(find.byTooltip('Tap to connect'));
    await tester.pumpAndSettle();
    expect(api.on, isTrue);
    expect(find.text('Connected'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  test('the quota turns amber 10 points before the switch and red at it', () {
    expect(quotaColor(50, 95), StatusColors.good);
    expect(quotaColor(84.9, 95), StatusColors.good);
    expect(quotaColor(85, 95), StatusColors.busy);
    expect(quotaColor(95, 95), StatusColors.bad);
    expect(quotaColor(100, 95), StatusColors.bad);
    // The user's own threshold moves both.
    expect(quotaColor(72, 80), StatusColors.busy);
    expect(quotaColor(80, 80), StatusColors.bad);
    // Unknown threshold: the core's default, 95%.
    expect(quotaColor(90, 0), StatusColors.busy);
  });

  testWidgets('a phone says connecting until a test passes', (tester) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(400, 860);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()
      ..systemProxySupported = false
      ..online = false;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
      turnOn: (on) async => api.on = on,
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    // No internet: the proxy runs, but the VPN does not claim to work.
    expect(find.text('Connecting…'), findsOneWidget);
    expect(find.textContaining("Couldn't connect"), findsOneWidget);
    expect(find.text('Connected'), findsNothing);

    // The internet is back: the next test confirms it.
    api.online = true;
    await core.runTest();
    await tester.pumpAndSettle();
    expect(find.text('Connected'), findsOneWidget);

    // Wi-Fi and mobile data off: Android says so, and the app at once,
    // without a test.
    api.noNetwork = true;
    await core.refresh();
    await tester.pumpAndSettle();
    expect(find.textContaining('No internet connection'), findsOneWidget);
    expect(find.text('Connected'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  for (final desktop in [false, true]) {
    final layout = desktop ? 'desktop' : 'phone';
    testWidgets('the $layout home waits for the final connect result', (
      tester,
    ) async {
      stillMotion(tester);
      tester.view.physicalSize = desktop
          ? const Size(1200, 900)
          : const Size(400, 860);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);

      final l = await AppLocalizations.delegate.load(const Locale('en'));
      final api = FakeApi()
        ..systemProxySupported = desktop
        ..on = false
        ..online = false
        ..testErrorCode = Failure.unreachable;
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
        turnOn: (on) async => api.connectPending = on,
      );
      await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
      core.start();
      await tester.pumpAndSettle();

      await tester.tap(
        find.byTooltip(desktop ? l.tapToConnect : l.tapToConnectPhone),
      );
      await tester.pumpAndSettle();
      expect(find.text(l.stateConnecting), findsOneWidget);
      expect(api.on, isFalse, reason: 'the engine has not started yet');

      api.on = true;
      await core.refresh();
      await tester.pumpAndSettle();
      expect(find.text(l.stateConnecting), findsOneWidget);
      expect(find.text(l.failUnreachable), findsNothing);
      expect(api.tests, 0, reason: 'the core owns the pending attempt');

      // No network is said at once, also while the connect is pending:
      // it is not a wait the user can sit out.
      api.noNetwork = true;
      await core.refresh();
      await tester.pumpAndSettle();
      expect(find.text(l.noNetwork), findsOneWidget);

      // A different final reason wins even before the engine stops.
      api
        ..connectPending = false
        ..connectFailure = Failure.noNetwork;
      await core.refresh();
      await tester.pumpAndSettle();
      expect(find.text(l.stateOff), findsOneWidget);
      expect(find.text(l.failNoInternet), findsOneWidget);
      expect(find.text(l.failUnreachable), findsNothing);
      expect(api.tests, 0);

      await tester.pumpWidget(const SizedBox());
      core.dispose();
    }, variant: TargetPlatformVariant.only(TargetPlatform.windows));
  }

  testWidgets('a nearly used account suggests another one, for a minute', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    // 3 GB left, and the other account needs signing in: nobody takes over.
    final api = FakeApi();
    api.accountsJson.first['usage'] = {
      'limit_bytes': 50 << 30,
      'remaining_bytes': 3 << 30,
    };
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    final settings = AppSettings();
    await tester.pumpWidget(VpnApp(core: core, settings: settings));
    core.start();
    await tester.pumpAndSettle();
    await core.runTest();
    await tester.pumpAndSettle();

    final notice = find.textContaining('running out of data');
    expect(notice, findsOneWidget);
    expect(find.textContaining('3 GB'), findsNothing);
    expect(find.textContaining('50 GB'), findsOneWidget);

    // Gone after a minute.
    await tester.pump(const Duration(seconds: 61));
    await tester.pumpAndSettle();
    expect(notice, findsNothing);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('connecting without an account opens the accounts page', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()..hasAccounts = false;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    // Waiting for an account counts as on: the button would disconnect.
    await tester.tap(find.byTooltip('Click to disconnect'));
    await tester.pumpAndSettle();
    // The page that explains accounts, not the sign-in form.
    expect(find.byType(Dialog), findsNothing);
    expect(find.text('No accounts yet'), findsOneWidget);
    expect(find.text('Add account'), findsWidgets);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('the computer says connecting until a test passes', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(1200, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()
      ..online = false
      ..recommended = true;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    final settings = AppSettings();
    await tester.pumpWidget(VpnApp(core: core, settings: settings));
    core.start();
    await tester.pumpAndSettle();

    // The system proxy is set, but no test has passed.
    expect(find.text('Connecting…'), findsOneWidget);
    expect(find.textContaining("Couldn't connect"), findsOneWidget);
    // The proxy service still runs for apps set up by hand.
    // The proxy's address shows when the mouse is over Proxy.
    expect(
      find.byTooltip('Proxy service active · 127.0.0.1:10810'),
      findsOneWidget,
    );

    api.online = true;
    await core.runTest();
    await tester.pumpAndSettle();
    expect(find.text('Connected'), findsOneWidget);

    // The public IP shows only when asked for (Settings, Advanced); the
    // exit's country shows either way.
    expect(find.text('Belgium'), findsWidgets);
    expect(find.textContaining('192.0.2.7'), findsNothing);
    settings.update(showPublicIp: true);
    await tester.pumpAndSettle();
    expect(find.textContaining('192.0.2.7'), findsOneWidget);

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets(
    'another program taking the system proxy is shown, and taken back',
    (tester) async {
      stillMotion(tester);
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);

      final api = FakeApi()..systemProxyTakenBy = '127.0.0.1:7890';
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      );
      await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
      core.start();
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Another program set the system proxy to'),
        findsOneWidget,
      );
      await tester.tap(find.text('Set it again'));
      await tester.pumpAndSettle();
      expect(api.retakes, 1);
      expect(find.text('Set it again'), findsNothing);

      // Turned off by the other program; not shown in Proxy mode.
      api.systemProxyTakenBy = '';
      await core.refresh();
      await tester.pumpAndSettle();
      expect(
        find.text(
          "Another program turned the system proxy off, so traffic doesn't go through the VPN.",
        ),
        findsOneWidget,
      );
      api.mode = 'clear';
      await core.refresh();
      await tester.pumpAndSettle();
      expect(find.text('Set it again'), findsNothing);

      await tester.pumpWidget(const SizedBox());
      core.dispose();
    },
    variant: TargetPlatformVariant.only(TargetPlatform.windows),
  );

  testWidgets('the smallest windows keep everything inside', (tester) async {
    stillMotion(tester);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    // The computer layout at the window's smallest inside: the side menu's
    // traffic stays in view, and its pages scroll above it.
    tester.view.physicalSize = const Size(800, 441);
    final api = FakeApi();
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();
    expect(find.byType(NavigationRail), findsOneWidget);
    expect(
      tester.getBottomLeft(find.text('Total traffic')).dy,
      lessThanOrEqualTo(441),
    );

    // Just under the computer layout's width, the phone's, with a problem
    // box and a notice: nothing runs past the bottom.
    api
      ..systemProxySupported = false
      ..online = false
      ..location = 'JP'
      ..testErrorCode = Failure.locationRefused;
    tester.view.physicalSize = const Size(624, 441);
    await core.refresh();
    await tester.pumpAndSettle();
    expect(find.byType(NavigationRail), findsNothing);
    expect(
      find.text(
        "This country isn't open to your account. Choose another country.",
      ),
      findsOneWidget,
    );

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  group('updates', () {
    const page = 'https://github.com/o/r/releases/tag/v9.9.9';

    Future<(FakeApi, CoreController, AppSettings)> pumpUpdates(
      WidgetTester tester, {
      Release? found,
      String known = '',
    }) async {
      stillMotion(tester);
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final api = FakeApi();
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
      );
      final settings = AppSettings()..updateVersion = known;
      Updates.start(core, settings);
      Updates.available.value = found;
      await tester.pumpWidget(VpnApp(core: core, settings: settings));
      core.start();
      await tester.pump();
      await tester.pump();
      return (api, core, settings);
    }

    Future<void> done(WidgetTester tester, CoreController core) async {
      Updates.reset();
      await tester.pumpWidget(const SizedBox());
      core.dispose();
    }

    testWidgets(
      'an announcement opens the in-app update section and acknowledges its action',
      (tester) async {
        final (_, core, _) = await pumpUpdates(
          tester,
          found: const Release('9.9.9', page),
        );
        Updates.receiveAnnouncements(
          parseAnnouncements([
            {
              'id': 'update-action',
              'enabled': true,
              'priority': 100,
              'dismissible': false,
              'title': {'en': 'Important service notice'},
              'message': {'en': 'Please check the available update.'},
              'display': {'mode': 'until_acknowledged'},
              'action': {
                'type': 'navigate',
                'target': 'updates',
                'label': {'en': 'Go to updates'},
              },
            },
          ]),
        );
        await tester.pumpAndSettle();
        expect(find.text('Important service notice'), findsOneWidget);
        await tester.tap(find.text('Go to updates'));
        await tester.pumpAndSettle();
        expect(find.text('Important service notice'), findsNothing);
        expect(
          find.widgetWithText(OutlinedButton, 'Check for updates'),
          findsOneWidget,
        );
        expect(button('Download'), findsOneWidget);
        expect(
          Updates
              .announcements
              .value!
              .settings
              .announcementAcknowledged['update-action'],
          1,
        );
        await done(tester, core);
      },
    );

    testWidgets(
      'Android manual checks do not postpone daily checks or lose newer offers',
      (tester) async {
        final (_, core, settings) = await pumpUpdates(tester);
        final lastDailyCheck = DateTime(2026, 11, 8);
        settings.update(updateCheckedAt: lastDailyCheck);
        Updates.found(
          const Release('9.9.9', page),
          check: UpdateCheck.manual,
          os: 'android',
        );
        expect(settings.updateCheckedAt, lastDailyCheck);
        expect(settings.updateVersion, '9.9.9');

        Updates.found(
          const Release(
            '9.9.8',
            'https://example.invalid/9.9.8',
            mandatory: true,
          ),
          os: 'android',
        );
        expect(Updates.available.value?.version, '9.9.9');
        expect(Updates.available.value?.mandatory, isTrue);
        expect(settings.updateCheckedAt!.isAfter(lastDailyCheck), isTrue);
        expect(settings.updateVersion, '9.9.9');
        expect(releaseFromJson(settings.updateDetails)?.version, '9.9.9');

        Updates.found(null, os: 'android');
        expect(Updates.available.value?.version, '9.9.9');
        Updates.found(null, check: UpdateCheck.manual, os: 'android');
        expect(Updates.available.value, isNull);
        expect(settings.updateVersion, isEmpty);
        await done(tester, core);
      },
    );

    testWidgets(
      'a long Persian announcement fits a narrow phone and can be closed',
      (tester) async {
        final (_, core, settings) = await pumpUpdates(tester);
        tester.view.physicalSize = const Size(390, 700);
        settings.update(language: 'fa');
        Updates.receiveAnnouncements(
          parseAnnouncements([
            {
              'id': 'persian',
              'enabled': true,
              'title': {'fa': 'اطلاعیه سرویس'},
              'message': {
                'fa': List.filled(
                  12,
                  'این یک پیام نمونه برای بررسی نمایش اطلاعیه در برنامه است.',
                ).join(' '),
              },
            },
          ]),
        );
        await tester.pumpAndSettle();
        expect(find.text('اطلاعیه سرویس'), findsOneWidget);
        expect(tester.takeException(), isNull);
        await tester.tap(find.byTooltip('بستن'));
        await tester.pumpAndSettle();
        expect(find.text('اطلاعیه سرویس'), findsNothing);
        await done(tester, core);
      },
    );

    testWidgets('a copy that does not update itself offers the download', (
      tester,
    ) async {
      final (_, core, _) = await pumpUpdates(
        tester,
        found: const Release('9.9.9', page),
      );
      expect(find.text('Version 9.9.9 is available.'), findsOneWidget);
      expect(button('Download'), findsOneWidget);
      expect(find.text('Update'), findsNothing);
      await done(tester, core);
    });

    testWidgets('a closed update notice comes back after three days', (
      tester,
    ) async {
      final (_, core, settings) = await pumpUpdates(
        tester,
        found: const Release('9.9.9', page),
      );
      expect(find.text('Version 9.9.9 is available.'), findsOneWidget);
      await tester.tap(find.byTooltip('Dismiss'));
      await tester.pump();
      expect(find.text('Version 9.9.9 is available.'), findsNothing);
      expect(settings.dismissedUpdate, '9.9.9');
      expect(settings.dismissedUpdateAt, isNotNull);

      // Three days later the same version reminds again.
      settings.update(
        dismissedUpdateAt: DateTime.now().subtract(
          AppSettings.updateNoticeSnooze + const Duration(minutes: 1),
        ),
      );
      await tester.pump();
      expect(find.text('Version 9.9.9 is available.'), findsOneWidget);

      // Closed again; a newer version shows at once.
      await tester.tap(find.byTooltip('Dismiss'));
      await tester.pump();
      expect(find.text('Version 9.9.9 is available.'), findsNothing);
      Updates.available.value = const Release('9.9.10', page);
      await tester.pump();
      expect(find.text('Version 9.9.10 is available.'), findsOneWidget);
      await done(tester, core);
    });

    test('a notice closed before this version kept no time and shows', () {
      final s = AppSettings()..dismissedUpdate = '9.9.9';
      expect(s.updateNoticeHidden('9.9.9', false), isFalse);
      s.dismissedUpdateAt = DateTime.now();
      expect(s.updateNoticeHidden('9.9.9', false), isTrue);
      expect(s.updateNoticeHidden('9.9.9', true), isFalse);
      expect(s.updateNoticeHidden('9.9.10', false), isFalse);
    });

    testWidgets(
      'mandatory updates cannot be dismissed and do not block connections',
      (tester) async {
        final (api, core, settings) = await pumpUpdates(
          tester,
          found: const Release('9.9.9', page, mandatory: true),
        );
        settings.update(dismissedUpdate: '9.9.9');
        await tester.pump();
        expect(
          find.text('Please update to version 9.9.9. This update is required.'),
          findsOneWidget,
        );
        expect(find.byTooltip('Dismiss'), findsNothing);
        expect(api.on, isTrue);
        await core.setOn(false);
        await core.setOn(true);
        expect(api.on, isTrue);
        await done(tester, core);
      },
    );
  });

  test('the computer uses the VPN with the system proxy or a running TUN', () {
    CoreStatus status(String mode, [String tun = 'off']) =>
        CoreStatus.fromJson({
          'state': {'phase': 'running'},
          'system_proxy': mode,
          'tun_supported': true,
          'tun': {'state': tun, 'installed': true, 'service_version': '1.2.3'},
        });
    expect(status('set').computerUsesVpn, isTrue);
    expect(status('clear').computerUsesVpn, isFalse);
    expect(status('tun').computerUsesVpn, isFalse);
    expect(status('tun', 'on').computerUsesVpn, isTrue);
    final tun = status('tun', 'on').tun!;
    expect(tun.installed, isTrue);
    expect(tun.serviceVersion, '1.2.3');
    expect(CoreStatus.fromJson({}).tun, isNull);
  });
}

/// The TUN service's program, without the system's: an install that works
/// makes the core report it installed. It notes the reason it was given for
/// macOS' prompt.
// Connecting can take half a minute when Mozilla is slow, and the button
// used to sit still through it, which reads as a tap that did nothing. A
// ring moves while it waits. It must exist only while connecting, so a
// connected or idle app animates nothing, and it must respect the system's
// "reduce motion" setting.
void _connectingRingTests() {
  Finder ring() => find.byWidgetPredicate(
    (w) => w.runtimeType.toString() == '_ConnectingRing',
  );

  for (final desktop in [false, true]) {
    final layout = desktop ? 'desktop' : 'phone';
    testWidgets('the $layout home moves a ring only while connecting', (
      tester,
    ) async {
      stillMotion(tester);
      tester.view.physicalSize = desktop
          ? const Size(1200, 900)
          : const Size(400, 860);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);

      final l = await AppLocalizations.delegate.load(const Locale('en'));
      final api = FakeApi()
        ..systemProxySupported = desktop
        ..on = false;
      final core = CoreController(
        () async => api,
        pollInterval: const Duration(hours: 1),
        turnOn: (on) async => api.connectPending = on,
      );
      await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
      core.start();
      await tester.pumpAndSettle();

      // Off: nothing animates.
      expect(ring(), findsNothing);

      await tester.tap(
        find.byTooltip(desktop ? l.tapToConnect : l.tapToConnectPhone),
      );
      await tester.pumpAndSettle();
      expect(find.text(l.stateConnecting), findsOneWidget);
      expect(ring(), findsOneWidget, reason: 'the wait must show progress');

      // Connected and confirmed: the ring goes away again.
      api
        ..on = true
        ..connectPending = false;
      await core.refresh();
      await core.runTest();
      await tester.pumpAndSettle();
      expect(find.text(l.stateConnected), findsOneWidget);
      expect(
        ring(),
        findsNothing,
        reason: 'a connected app must animate nothing',
      );

      await tester.pumpWidget(const SizedBox());
      core.dispose();
    });
  }

  // Painting the contour lines costs some 3,400 trigonometric calls, so the
  // drift must never repaint them: they rasterize once and the rotation
  // transforms that finished layer. A RepaintBoundary on the wrong side of
  // the rotation would look identical and quietly cost that per frame.
  testWidgets('the drifting background is transformed, never repainted', (
    tester,
  ) async {
    // Motion stays on: this test is about what the frames cost.
    tester.view.physicalSize = const Size(400, 860);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()..on = false;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
      turnOn: (on) async => api.connectPending = on,
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pump(const Duration(milliseconds: 100));
    api.connectPending = true;
    await core.refresh();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 16));

    expect(ring(), findsOneWidget, reason: 'the connecting state must be on');
    final painted = debugContourPaints;

    // A second of frames, which the arc animates through.
    for (var frame = 0; frame < 60; frame++) {
      await tester.pump(const Duration(milliseconds: 16));
    }
    expect(
      tester.binding.hasScheduledFrame,
      isTrue,
      reason: 'the frames must really be running, or this proves nothing',
    );
    expect(
      debugContourPaints,
      painted,
      reason: 'the contour lines were repainted while drifting',
    );

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });

  // A repeating animation would hang pumpAndSettle, and a user who turned
  // motion off should not have a ring spinning on their screen either.
  testWidgets('the connecting ring stands still when motion is off', (
    tester,
  ) async {
    stillMotion(tester);
    tester.view.physicalSize = const Size(400, 860);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    final api = FakeApi()..on = false;
    final core = CoreController(
      () async => api,
      pollInterval: const Duration(hours: 1),
      turnOn: (on) async => api.connectPending = on,
    );
    await tester.pumpWidget(VpnApp(core: core, settings: AppSettings()));
    core.start();
    await tester.pumpAndSettle();

    api.connectPending = true;
    await core.refresh();
    // It settles: with motion off the ring schedules no further frames.
    await tester.pumpAndSettle();
    expect(ring(), findsOneWidget);
    expect(
      tester.binding.hasScheduledFrame,
      isFalse,
      reason: 'motion off must leave no animation running',
    );

    await tester.pumpWidget(const SizedBox());
    core.dispose();
  });
}

/// A filtered network: no location answers the delay test.
class _UnansweredApi extends FakeApi {
  @override
  Future<LocationList> locations() async => LocationList.fromJson({
    'locations': [
      {'code': 'NL', 'name': 'Netherlands', 'ping_error': 'timeout'},
      {'code': 'DE', 'name': 'Germany', 'ping_error': 'timeout'},
    ],
  });
}
