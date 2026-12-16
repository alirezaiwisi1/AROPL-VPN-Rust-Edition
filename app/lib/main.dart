import 'package:material_ui/material_ui.dart';

import 'android_bootstrap.dart';

/// The Android app; the desktop apps are in alirezaiwisi1/AROPL-VPN-Desktop.
void main() {
  WidgetsFlutterBinding.ensureInitialized();
  // Paint the first Flutter frame before awaiting any platform channel or
  // disk access; AndroidBootstrap continues setup after that frame.
  runApp(const AndroidBootstrap());
}
