import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../app_info.dart';
import '../app_settings.dart';
import 'android_core.dart';
import 'announcements.dart';
import 'core_api.dart';
import 'core_controller.dart';
import 'models.dart';

/// The release's APKs, one per processor type (scripts/build-android.ps1,
/// .github/workflows/build.yml); others get the universal one.
const _apkAbis = {'arm64-v8a', 'armeabi-v7a', 'x86_64'};

/// Where the Download button goes: the release's APK for the phone's
/// processor, which the browser downloads at once (no page to choose from),
/// even when the universal APK is installed; the universal one only when the
/// processor is unknown or the release has no APK for it. Every APK's
/// versionCode is 100000 + the build number × 10 + its ABI's digit, 0 for
/// the universal one (app/android/app/build.gradle.kts), so the phone's own
/// APK installs over the same or an older version of either kind.
Future<String> downloadUrl(Release release, {String? abi}) async {
  final cpu = abi ?? await AndroidCore.abi().catchError((Object _) => '');
  if (release.downloads.isNotEmpty) {
    final key = release.downloads.containsKey(cpu) ? cpu : 'universal';
    final asset = release.downloads[key];
    if (asset == null) {
      throw const FormatException('No download for this system');
    }
    return asset.url;
  }
  if (!release.url.contains('/releases/tag/')) return release.url;
  return apkUrl(release.url, cpu);
}

/// The APK's name part for processor [abi].
String apkName(String abi) =>
    'Android-${_apkAbis.contains(abi) ? abi : 'universal'}.apk';

/// The file `AROPL-VPN-<version>-[name]` in the release whose page is
/// [releaseUrl] (".../releases/tag/v1.2.3"): its versioned name, so the
/// downloaded file says which version it is.
String releaseFileUrl(String releaseUrl, String name) {
  final tag = releaseUrl.substring(releaseUrl.lastIndexOf('/') + 1);
  final version = tag.replaceFirst(RegExp('^[vV]'), '');
  return '${releaseUrl.replaceFirst('/releases/tag/', '/releases/download/')}'
      '/AROPL-VPN-$version-$name';
}

/// The APK for processor [abi] in the release whose page is [releaseUrl].
String apkUrl(String releaseUrl, String abi) =>
    releaseFileUrl(releaseUrl, apkName(abi));

/// The local proxy for GitHub requests, on networks that block GitHub: the
/// VPN's own while it runs without a proxy login; null otherwise.
String? updateProxy(CoreStatus? status) {
  final proxy = status?.proxy;
  if (status?.state.phase != Phase.running || proxy == null) return null;
  // In VPN mode the core opens no proxy for other apps (empty listen),
  // unless the user shares it with other devices.
  if (proxy.loginRequired || proxy.listen.isEmpty) return null;
  return CoreLocator.listenUri(proxy.listen).authority;
}

/// Looks for a newer release on GitHub daily: the app looks a minute
/// after it starts, and then every hour, whether a day has passed since
/// the last look that worked. What it finds is kept in the settings, so the
/// home page shows it after a restart too. The About page looks at once,
/// whenever asked. Android's daily check uses stable, while
/// About asks for latest without delaying its next daily check. The notice
/// opens the download ([openDownload]): the phone's core does not update.
abstract final class Updates {
  /// How long a successful look holds.
  static const every = Duration(days: 1);

  /// The newer release, once one was found.
  static final available = ValueNotifier<Release?>(null);
  static final announcements = ValueNotifier<AnnouncementStore?>(null);

  static Timer? _first;
  static Timer? _timer;
  static CoreController? _core;
  static AppSettings? _settings;
  static bool _checking = false;
  static int _generation = 0;

  /// Replaces the scheduled network request in deterministic tests.
  @visibleForTesting
  static Future<Release?> Function()? checkForUpdateForTesting;

  /// Starts looking.
  static void start(CoreController core, AppSettings settings) {
    if (githubRepo.isEmpty || _timer != null) return;
    _core = core;
    _settings = settings;
    announcements.value = AnnouncementStore(settings, version: appVersion);
    // A version found earlier, unless this app is already that one.
    if (newerVersion(settings.updateVersion, appVersion)) {
      available.value = settings.updateDetails.isEmpty
          ? Release(settings.updateVersion, settings.updateUrl)
          : releaseFromJson(settings.updateDetails);
    }
    _first = Timer(const Duration(minutes: 1), _due);
    _timer = Timer.periodic(const Duration(hours: 1), (_) => _due());
  }

  /// Forgets everything, for the next test.
  @visibleForTesting
  static void reset() {
    _generation++;
    _checking = false;
    _first?.cancel();
    _timer?.cancel();
    _first = _timer = _core = _settings = null;
    available.value = null;
    announcements.value?.dispose();
    announcements.value = null;
    checkForUpdateForTesting = null;
  }

  static Future<void> _due() async {
    if (_checking) return;
    final last = _settings?.updateCheckedAt;
    if (last != null &&
        _settings?.updateCheckedVersion == appVersion &&
        DateTime.now().difference(last) < every) {
      return;
    }
    _checking = true;
    final generation = _generation;
    try {
      final check = checkForUpdateForTesting;
      final request = check == null
          ? checkForUpdate(
              proxy: updateProxy(_core?.status),
              onAnnouncements: receiveAnnouncements,
            )
          : check();
      final release = await request;
      if (generation == _generation) found(release);
    } on Exception {
      // No network, or GitHub not reachable: the next hour tries again.
    } finally {
      if (generation == _generation) _checking = false;
    }
  }

  /// The result of a look that worked, here or on the About page: a newer
  /// [release], or null when this version is the newest.
  static void found(
    Release? release, {
    UpdateCheck check = UpdateCheck.automatic,
    String? os,
  }) {
    final android = (os ?? Platform.operatingSystem) == 'android';
    final previous = available.value;
    // The next scheduled check can recommend an older release than one
    // already found manually. Keep the newer download across restarts.
    if (android &&
        check == UpdateCheck.automatic &&
        previous != null &&
        newerVersion(previous.version, appVersion) &&
        (release == null || newerVersion(previous.version, release.version))) {
      release = release?.mandatory == true && !previous.mandatory
          ? releaseFromJson({...previous.toJson(), 'mandatory': true})
          : previous;
    }
    available.value = release;
    _settings?.update(
      updateCheckedAt: android && check == UpdateCheck.manual
          ? null
          : DateTime.now(),
      updateCheckedVersion: appVersion,
      updateVersion: release?.version ?? '',
      updateUrl: release?.url ?? '',
      updateDetails: release?.toJson() ?? const {},
    );
  }

  static void receiveAnnouncements(List<Announcement> items) =>
      announcements.value?.receive(items);
}
