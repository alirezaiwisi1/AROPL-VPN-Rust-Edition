import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'Android OS backups exclude credentials, WARP keys and settings',
    () async {
      const rules = [
        '<exclude domain="file" path="core/accounts/" />',
        '<exclude domain="file" path="core/warp/" />',
        '<exclude domain="file" path="core/config.json" />',
      ];
      const xmlDir = 'android/app/src/main/res/xml';
      final legacy = await File('$xmlDir/backup_rules.xml').readAsString();
      final modern = await File('$xmlDir/data_extraction_rules.xml')
          .readAsString();

      final cloudBackup = modern
          .split('<cloud-backup>')
          .last
          .split('</cloud-backup>')
          .first;
      final deviceTransfer = modern
          .split('<device-transfer>')
          .last
          .split('</device-transfer>')
          .first;
      for (final rule in rules) {
        expect(legacy, contains(rule));
        expect(cloudBackup, contains(rule));
        expect(deviceTransfer, contains(rule));
      }
    },
  );
}
