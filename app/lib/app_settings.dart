import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';

/// What the window's close button does.
enum CloseAction { ask, tray, quit }

/// How a new account signs in: with the email and password form or through
/// the in-app browser on supported platforms.
enum SignInMethod { api, browser }

/// The app's own preferences (language, theme, close button), kept in
/// `app-settings.json` in the data folder beside the core's files. The VPN
/// settings belong to the core.
class AppSettings extends ChangeNotifier {
  AppSettings({this.file});

  final File? file;

  /// A language code (`en`, `fa`, `zh`, `ru`), or empty for the system
  /// language.
  String language = '';
  ThemeMode themeMode = ThemeMode.system;
  CloseAction closeAction = CloseAction.ask;

  /// True until the user finished the welcome page.
  bool firstRun = false;

  /// Android's first-run routing suggestion, prepared before the welcome
  /// page opens. Empty means no region; null keeps desktop suggestions.
  /// This is derived locally for this run and is not saved as a preference.
  String? firstRunRegion;

  /// Shows the public IP (the address websites see). Off by default: the
  /// location is shown by its country either way.
  bool showPublicIp = false;

  /// Android: the per-app mode switch on the home screen (all apps,
  /// selected apps, proxy). Off by default: most people never change it,
  /// and it takes the room the location and quota cards want.
  bool showAppModeSwitch = false;

  /// How a new account signs in (the accounts page's row).
  SignInMethod signInMethod = SignInMethod.api;

  /// When the user closed the "account running out" notice; it stays away
  /// for a day after.
  DateTime? lowQuotaDismissedAt;

  /// The newer version whose notice the user closed, and when: it stays
  /// away for [updateNoticeSnooze], a later version shows at once
  /// (updateNoticeHidden).
  String dismissedUpdate = '';
  DateTime? dismissedUpdateAt;

  /// How long a closed update notice stays away before it reminds again.
  static const updateNoticeSnooze = Duration(days: 3);

  /// Whether the notice of [version] stays away now: the user closed it
  /// less than [updateNoticeSnooze] ago. A required update always shows,
  /// and so does a version newer than the one closed.
  bool updateNoticeHidden(String version, bool mandatory, {DateTime? now}) {
    final at = dismissedUpdateAt;
    return !mandatory &&
        version == dismissedUpdate &&
        at != null &&
        (now ?? DateTime.now()).difference(at) < updateNoticeSnooze;
  }

  /// The last successful look for a newer version, and the newer version it
  /// found ("" for none) with its page, so the notice outlasts a restart.
  DateTime? updateCheckedAt;

  /// The app version that made that look: a new version looks at once.
  String updateCheckedVersion = '';
  String updateVersion = '';
  String updateUrl = '';
  Map<String, Object?> updateDetails = const {};
  List<Map<String, Object?>> announcementCache = const [];
  Map<String, int> announcementSeen = const {};
  Map<String, int> announcementAcknowledged = const {};
  Future<void> _saveTail = Future.value();

  /// Starts the app in the tray when the user signs in to Windows; on
  /// unless the user turned it off.
  bool autostart = true;

  /// Whether a start with the computer ([autostart]) opens the window, or
  /// waits in the tray as it always has.
  bool autostartShowsWindow = false;

  /// Connects by itself when started with the computer ([autostart]); off
  /// until the user turns it on. The core decides how (Daemon.AutoConnect).
  bool autoConnect = false;

  /// The home page's card when TUN mode refused a program's call or game
  /// (UDP); on unless the user turned it off.
  bool udpNotice = true;

  /// Android: the home page's battery card was answered or closed; it never
  /// shows again.
  bool batteryPromptDone = false;

  /// The columns the Logs page's Connections tab hides (ConnectionsView):
  /// at first all but the time, the destination, the rule, and the
  /// protocol. Kept in this file.
  Set<String> hiddenConnectionColumns = {'inbound', 'traffic', 'duration'};

  /// The app's languages, in the order the language menus list them.
  /// 'zh' is Simplified and 'zh_Hant' Traditional Chinese.
  static const supportedLanguages = [
    'en',
    'fa',
    'zh',
    'zh_Hant',
    'ru',
    'tr',
    'ar',
    // The rest by their own names.
    'az',
    'id',
    'es',
    'fr',
    'hu',
    'pt',
    'vi',
    'bn',
  ];

  /// Languages written right to left.
  static const rtlLanguages = {'fa', 'ar'};

  /// The locale of a language code such as 'fa' or 'zh_Hant'.
  static Locale localeOf(String language) {
    final parts = language.split('_');
    return parts.length == 2
        ? Locale.fromSubtags(languageCode: parts[0], scriptCode: parts[1])
        : Locale(language);
  }

  /// The app language for the system's [locale]: Traditional Chinese for
  /// the Hant script or Taiwan, Hong Kong, and Macau; else the language
  /// when the app has it; else English.
  static String languageFor(Locale locale) {
    if (locale.languageCode == 'zh') {
      final traditional =
          locale.scriptCode == 'Hant' ||
          const {'TW', 'HK', 'MO'}.contains(locale.countryCode);
      return traditional ? 'zh_Hant' : 'zh';
    }
    return supportedLanguages.contains(locale.languageCode)
        ? locale.languageCode
        : 'en';
  }

  /// The app language for the system's preferred [locales], in order: the
  /// first one the app has; else English (not Flutter's default, the first
  /// language it was built with).
  static String languageForList(List<Locale>? locales) {
    for (final locale in locales ?? const <Locale>[]) {
      if (locale.languageCode == 'zh' ||
          supportedLanguages.contains(locale.languageCode)) {
        return languageFor(locale);
      }
    }
    return 'en';
  }

  /// The core's routing regions (`routing.region`); empty is none.
  static const regions = ['ir', 'cn', 'ru', 'af', 'tr', 'id', 'br', ''];

  /// Prefer the current network country, then the SIM's country, then the
  /// system country. A known unsupported country means no regional bypass:
  /// an Iranian SIM roaming in another country must not imply Iran.
  static String regionForCountries(Iterable<String?> countries) {
    for (final value in countries) {
      final country = (value ?? '').trim().toLowerCase();
      if (!RegExp(r'^[a-z]{2}$').hasMatch(country)) continue;
      return regions.contains(country) ? country : '';
    }
    return '';
  }

  Locale? get locale => language.isEmpty ? null : localeOf(language);

  /// The routing region most users of [language] want: Persian is Iran,
  /// Chinese China, Russian Russia; null when a language says nothing.
  static String? regionForLanguage(String language) => switch (language) {
    'fa' => 'ir',
    'zh' => 'cn',
    'ru' => 'ru',
    'id' => 'id',
    'tr' => 'tr',
    'pt' => 'br',
    _ => null,
  };

  /// The region to offer first: from [language], else from the system's
  /// country ([countryCode], such as IR), else none.
  static String suggestedRegion(String language, String? countryCode) {
    final byLanguage = regionForLanguage(language);
    if (byLanguage != null) return byLanguage;
    final country = (countryCode ?? '').toLowerCase();
    return regions.contains(country) ? country : '';
  }

  static Future<AppSettings> load(String dataDir) async {
    final s = AppSettings(
      file: File('$dataDir${Platform.pathSeparator}app-settings.json'),
    );
    try {
      final j = jsonDecode(await s.file!.readAsString());
      if (j is Map<String, Object?>) {
        if (j['language'] case final String l
            when supportedLanguages.contains(l)) {
          s.language = l;
        }
        s.themeMode =
            ThemeMode.values.asNameMap()[j['theme']] ?? ThemeMode.system;
        s.closeAction =
            CloseAction.values.asNameMap()[j['close']] ?? CloseAction.ask;
        s.firstRun = j['welcome_done'] != true;
        s.showPublicIp = j['show_public_ip'] == true;
        s.showAppModeSwitch = j['show_app_mode_switch'] == true;
        s.signInMethod =
            SignInMethod.values.asNameMap()[j['signin_method']] ??
            s.signInMethod;
        if (j['dismissed_update'] case final String v) s.dismissedUpdate = v;
        if (j['dismissed_update_at'] case final String v) {
          s.dismissedUpdateAt = DateTime.tryParse(v);
        }
        if (j['update_version'] case final String v) s.updateVersion = v;
        if (j['update_checked_version'] case final String v) {
          s.updateCheckedVersion = v;
        }
        if (j['update_url'] case final String v) s.updateUrl = v;
        if (j['update_details'] case final Map<String, Object?> v) {
          s.updateDetails = v;
        }
        if (j['announcement_cache'] case final List<Object?> v) {
          s.announcementCache = v.whereType<Map<String, Object?>>().toList();
        }
        Map<String, int> history(Object? v) => v is Map<String, Object?>
            ? {
                for (final e in v.entries)
                  if (e.value is int) e.key: e.value! as int,
              }
            : {};
        s.announcementSeen = history(j['announcement_seen']);
        s.announcementAcknowledged = history(j['announcement_acknowledged']);
        s.updateCheckedAt = switch (j['update_checked_at']) {
          final String t => DateTime.tryParse(t),
          _ => null,
        };
        s.lowQuotaDismissedAt = switch (j['low_quota_dismissed_at']) {
          final String t => DateTime.tryParse(t),
          _ => null,
        };
        s.autostart = j['autostart'] != false;
        s.autostartShowsWindow = j['autostart_shows_window'] == true;
        s.autoConnect = j['auto_connect'] == true;
        s.udpNotice = j['udp_notice'] != false;
        s.batteryPromptDone = j['battery_prompt_done'] == true;
        if (j['hidden_connection_columns'] case final List<Object?> v) {
          s.hiddenConnectionColumns = {...v.whereType<String>()};
        }
      }
    } on FileSystemException {
      // First run: defaults, and the welcome page.
      s.firstRun = true;
    } on FormatException {
      // A broken file: defaults, rewritten on the next change.
    }
    return s;
  }

  void update({
    String? language,
    ThemeMode? themeMode,
    CloseAction? closeAction,
    SignInMethod? signInMethod,
    bool? firstRun,
    bool? showPublicIp,
    bool? showAppModeSwitch,
    DateTime? lowQuotaDismissedAt,
    String? dismissedUpdate,
    DateTime? dismissedUpdateAt,
    DateTime? updateCheckedAt,
    String? updateCheckedVersion,
    String? updateVersion,
    String? updateUrl,
    Map<String, Object?>? updateDetails,
    List<Map<String, Object?>>? announcementCache,
    Map<String, int>? announcementSeen,
    Map<String, int>? announcementAcknowledged,
    bool? autostart,
    bool? autostartShowsWindow,
    bool? autoConnect,
    bool? udpNotice,
    bool? batteryPromptDone,
    Set<String>? hiddenConnectionColumns,
  }) {
    this.hiddenConnectionColumns =
        hiddenConnectionColumns ?? this.hiddenConnectionColumns;
    this.udpNotice = udpNotice ?? this.udpNotice;
    this.batteryPromptDone = batteryPromptDone ?? this.batteryPromptDone;
    this.autostart = autostart ?? this.autostart;
    this.autostartShowsWindow =
        autostartShowsWindow ?? this.autostartShowsWindow;
    this.autoConnect = autoConnect ?? this.autoConnect;
    this.showPublicIp = showPublicIp ?? this.showPublicIp;
    this.showAppModeSwitch = showAppModeSwitch ?? this.showAppModeSwitch;
    this.lowQuotaDismissedAt = lowQuotaDismissedAt ?? this.lowQuotaDismissedAt;
    this.dismissedUpdate = dismissedUpdate ?? this.dismissedUpdate;
    this.dismissedUpdateAt = dismissedUpdateAt ?? this.dismissedUpdateAt;
    this.updateCheckedAt = updateCheckedAt ?? this.updateCheckedAt;
    this.updateCheckedVersion =
        updateCheckedVersion ?? this.updateCheckedVersion;
    this.updateVersion = updateVersion ?? this.updateVersion;
    this.updateUrl = updateUrl ?? this.updateUrl;
    this.updateDetails = updateDetails ?? this.updateDetails;
    this.announcementCache = announcementCache ?? this.announcementCache;
    this.announcementSeen = announcementSeen ?? this.announcementSeen;
    this.announcementAcknowledged =
        announcementAcknowledged ?? this.announcementAcknowledged;
    this.firstRun = firstRun ?? this.firstRun;
    this.language = language ?? this.language;
    this.themeMode = themeMode ?? this.themeMode;
    this.closeAction = closeAction ?? this.closeAction;
    this.signInMethod = signInMethod ?? this.signInMethod;
    notifyListeners();
    _saveTail = _saveTail.then((_) => _save());
  }

  Future<void> _save() async {
    final f = file;
    if (f == null) return;
    try {
      await f.parent.create(recursive: true);
      // Written beside it, then renamed over it: a crash mid-write leaves
      // the old settings, never half a file.
      final tmp = File('${f.path}.tmp');
      await tmp.writeAsString(
        flush: true,
        const JsonEncoder.withIndent('  ').convert({
          'language': language,
          'theme': themeMode.name,
          'close': closeAction.name,
          'signin_method': signInMethod.name,
          'welcome_done': !firstRun,
          'show_public_ip': showPublicIp,
          'show_app_mode_switch': showAppModeSwitch,
          'low_quota_dismissed_at': lowQuotaDismissedAt?.toIso8601String(),
          'dismissed_update': dismissedUpdate,
          'dismissed_update_at': dismissedUpdateAt?.toIso8601String(),
          'update_checked_at': updateCheckedAt?.toIso8601String(),
          'update_checked_version': updateCheckedVersion,
          'update_version': updateVersion,
          'update_url': updateUrl,
          'update_details': updateDetails,
          'announcement_cache': announcementCache,
          'announcement_seen': announcementSeen,
          'announcement_acknowledged': announcementAcknowledged,
          'autostart': autostart,
          'autostart_shows_window': autostartShowsWindow,
          'auto_connect': autoConnect,
          'udp_notice': udpNotice,
          'battery_prompt_done': batteryPromptDone,
          'hidden_connection_columns': hiddenConnectionColumns.toList(),
        }),
      );
      await tmp.rename(f.path);
    } on FileSystemException {
      // Not fatal: the choice holds until the app quits.
    }
  }
}
