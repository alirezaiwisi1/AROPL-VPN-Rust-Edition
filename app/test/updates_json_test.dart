import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:arman_vpn/app_info.dart';

/// Every installed app reads .github/updates.json from main as soon as it is
/// pushed: each system's record must be one the app's own parser takes.
void main() {
  test('.github/updates.json is valid for every system it names', () {
    final json = jsonDecode(
      File('../.github/updates.json').readAsStringSync(),
    ) as Map<String, Object?>;
    const systems = {'android', 'linux', 'macos', 'windows'};
    for (final entry in json.entries) {
      if (systems.contains(entry.key)) {
        // The version-only form, for apps older than the platforms form.
        expect(versionFor(json, entry.key), isNotNull, reason: entry.key);
      } else {
        expect({'platforms', 'releases', 'announcements'}, contains(entry.key));
      }
    }
    final platforms = json['platforms'];
    if (platforms == null) return;
    expect(platforms, isA<Map<String, Object?>>());
    for (final os in (platforms as Map<String, Object?>).keys) {
      expect(systems, contains(os));
      for (final check in UpdateCheck.values) {
        final release = releaseForCheck(
          platforms[os],
          os: os,
          current: '0.0.0',
          check: check,
          releases: json['releases'] as Map<String, Object?>?,
        );
        expect(release, isNotNull, reason: '$os $check');
        expect(release!.downloads, isNotEmpty, reason: os);
        expect(
          release.downloads,
          contains(archiveKey(os, 'linux_x64')),
          reason: os,
        );
      }
    }
  });
}
