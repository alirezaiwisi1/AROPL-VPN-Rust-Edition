# AROPL VPN — Rust Edition

The original [AROPL VPN](https://github.com/alirezaiwisi1/AROPL-VPN) Android
app — its Flutter UI from v1.0.38, unchanged — with the Go core underneath
replaced by Rust, piece by piece. The app installs as `com.aropl.vpn`
("AROPL VPN Rust"), beside the original.

**Status: Phase 1.** Ported to Rust: Firefox Account sign-in (including
Fastly's challenge, unblock/email/authenticator codes), backup import, the
Guardian proxy pass, Mozilla's server list, and the HTTP/2 tunnel the VPN
carries traffic through. Not ported yet — and the app says "not ported yet"
rather than pretending: WARP, HTTP/3, routing, the delay test, proxy mode,
data usage. "Connected" only shows after a real request has gone through
Mozilla. The full map, the phases and the known gaps are in
[docs/PORTING.md](docs/PORTING.md).

## Layout

```text
app/                    The original Flutter app (UI, Kotlin VpnService, hev-socks5-tunnel)
app/android/app/src/main/java/mobile/Mobile.java
                        The core's gomobile-shaped interface, now native (Rust)
crates/aropl-mobile/    The engine behind it: mobile.Mobile over JNI, the local HTTP API,
                        sign-in flows, backup import, connect logic, the VPN's SOCKS5
crates/aropl-transport/ TLS, FxA, Fastly challenge, Guardian, HTTP/2 and HTTP/1.1 tunnels
crates/aropl-core/      Settings, accounts, server list, routing, DNS, TUN plan
```

## Builds

Every push to `main` builds and publishes a release `apk-<sha>` with
`arm64-v8a`, `armeabi-v7a`, `x86_64` and `universal` APKs, signed with the
project's shared test key (`app/android/keystore`, public on purpose; replace
it for any store listing).

Locally: `cargo test`, then
`cargo ndk -t arm64-v8a --platform 24 -o app/android/app/src/main/jniLibs build --release -p aropl-mobile`
and `flutter build apk` in `app/`.

GPL-3.0-or-later.
