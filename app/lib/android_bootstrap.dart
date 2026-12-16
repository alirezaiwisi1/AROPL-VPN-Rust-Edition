import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'app_settings.dart';
import 'core/android_core.dart';
import 'core/core_controller.dart';
import 'core/updates.dart';
import 'ui/app.dart';

/// Renders a Flutter frame before any Android channel or disk initialization.
/// A failed platform call therefore produces a retryable screen, not a
/// permanently black Android launch window.
class AndroidBootstrap extends StatefulWidget {
  const AndroidBootstrap({super.key});

  @override
  State<AndroidBootstrap> createState() => _AndroidBootstrapState();
}

class _AndroidBootstrapState extends State<AndroidBootstrap> {
  AppSettings? _settings;
  CoreController? _core;
  AppLifecycleListener? _lifecycle;
  Object? _startupError;
  bool _starting = false;

  @override
  void initState() {
    super.initState();
    AndroidCore.listenForHomeRequests();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      unawaited(_initialize());
    });
  }

  Future<void> _initialize() async {
    if (!mounted || _starting) return;
    setState(() {
      _starting = true;
      _startupError = null;
    });

    AppSettings? newSettings;
    CoreController? newCore;
    AppLifecycleListener? newLifecycle;
    try {
      // These calls are deliberately not awaited before the first Flutter
      // frame. Failure to change system bars must not prevent the UI opening.
      unawaited(
        SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge)
            .catchError((Object error) {
              debugPrint('AROPL_STARTUP: system UI mode failed: $error');
            }),
      );
      SystemChrome.setSystemUIOverlayStyle(
        const SystemUiOverlayStyle(
          statusBarColor: Colors.transparent,
          systemNavigationBarColor: Colors.transparent,
        ),
      );

      final dataDir = await AndroidCore.dataDir().timeout(
        const Duration(seconds: 8),
      );
      if (dataDir.trim().isEmpty) {
        throw StateError('Android returned an empty application data folder.');
      }
      newSettings = await AppSettings.load(dataDir).timeout(
        const Duration(seconds: 8),
      );

      // Optional preferences must not hold the home screen hostage. Keep the
      // defaults if one of these platform methods is unavailable.
      try {
        await AndroidCore.loadMode().timeout(const Duration(seconds: 5));
      } catch (error, stack) {
        debugPrint('AROPL_STARTUP: connection preferences skipped: $error\n$stack');
      }
      try {
        await AndroidCore.prepareFirstRunRouting(
          newSettings,
          systemCountry:
              WidgetsBinding.instance.platformDispatcher.locale.countryCode,
        ).timeout(const Duration(seconds: 3));
      } catch (error, stack) {
        debugPrint('AROPL_STARTUP: first-run routing skipped: $error\n$stack');
      }

      newCore = CoreController(
        AndroidCore(dataDir).connect,
        turnOn: AndroidCore.setOn,
      )..start();
      newLifecycle = AppLifecycleListener(
        onResume: newCore.retryNow,
        // Hidden, nobody sees the status: no poll every 2s for hours.
        onShow: () => newCore!
          ..onScreen = true
          ..start(),
        onHide: () => newCore!
          ..onScreen = false
          ..stopPolling(),
      );
      Updates.start(newCore, newSettings);

      if (!mounted) {
        newLifecycle.dispose();
        newCore.dispose();
        newSettings.dispose();
        return;
      }
      setState(() {
        _settings = newSettings;
        _core = newCore;
        _lifecycle = newLifecycle;
        _starting = false;
      });
    } catch (error, stack) {
      newLifecycle?.dispose();
      newCore?.dispose();
      newSettings?.dispose();
      debugPrint('AROPL_STARTUP: Android initialization failed: $error\n$stack');
      if (!mounted) return;
      setState(() {
        _startupError = error;
        _starting = false;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final settings = _settings;
    final core = _core;
    if (settings != null && core != null) {
      return VpnApp(core: core, settings: settings);
    }

    final isPersian =
        WidgetsBinding.instance.platformDispatcher.locale.languageCode == 'fa';
    final error = _startupError != null;
    final colors = ColorScheme.fromSeed(
      seedColor: const Color(0xFF5B5BD6),
      brightness: Brightness.dark,
    );
    return MaterialApp(
      title: 'AROPL VPN',
      debugShowCheckedModeBanner: false,
      theme: ThemeData(
        useMaterial3: true,
        colorScheme: colors,
        scaffoldBackgroundColor: const Color(0xFF111218),
      ),
      home: Scaffold(
        body: SafeArea(
          child: Center(
            child: Padding(
              padding: const EdgeInsets.all(28),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(
                    Icons.shield_moon_rounded,
                    size: 64,
                    color: colors.primary,
                  ),
                  const SizedBox(height: 16),
                  Text(
                    'AROPL VPN',
                    style: Theme.of(context).textTheme.headlineSmall?.copyWith(
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 24),
                  if (!error)
                    const CircularProgressIndicator()
                  else
                    Icon(
                      Icons.error_outline_rounded,
                      size: 36,
                      color: colors.error,
                    ),
                  const SizedBox(height: 16),
                  Text(
                    error
                        ? (isPersian
                              ? 'راه‌اندازی کامل نشد'
                              : 'App initialization failed')
                        : (isPersian
                              ? 'در حال آماده‌سازی برنامه…'
                              : 'Preparing app…'),
                    textAlign: TextAlign.center,
                    style: Theme.of(context).textTheme.bodyLarge,
                  ),
                  if (error) ...[
                    const SizedBox(height: 20),
                    FilledButton.icon(
                      onPressed: _starting ? null : _initialize,
                      icon: const Icon(Icons.refresh_rounded),
                      label: Text(isPersian ? 'تلاش دوباره' : 'Retry'),
                    ),
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  @override
  void dispose() {
    _lifecycle?.dispose();
    _core?.dispose();
    _settings?.dispose();
    super.dispose();
  }
}
