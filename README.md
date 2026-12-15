# AROPL VPN — Rust Edition

A from-scratch Rust rebuild of [AROPL VPN](https://github.com/alirezaiwisi1/AROPL-VPN)
(the Flutter + Go Android client): a Rust core, a [Slint](https://slint.dev)
interface, and the smallest Kotlin bridge Android's own APIs force on us.

The original repository is untouched; this one is the new home of the Rust
work. Nothing here is a fork of its code — it is a port, file by file, into
`crates/aropl-core`.

## Status — read this before anything else

This edition is **not a working VPN yet.** What is done is done and tested;
what is not done is listed here and in [docs/FEATURE-MATRIX.md](docs/FEATURE-MATRIX.md),
and no test result below is a claim about a feature that does not exist.

| Area | State |
| --- | --- |
| Settings model, `config.json` compatibility with the Go edition | **Done, 20 tests** |
| Routing rules (`geosite:`/`geoip:`/`domain:`/`ip:`), geo.dat parsing, region presets | **Done, 20 tests** |
| DNS: server forms (DoH/DoT/UDP/TCP), query and answer codec, racing resolvers, system fallback | **Done, 10 tests**; DoH and DoT need a TLS transport (see below) |
| TUN plan: fake-IP range, interface addresses, per-app list, MTU bounds, IP-version modes | **Done, 6 tests** |
| Connectivity check (Google/Microsoft/Apple/Baidu) | **Done, 2 tests** |
| Server list: Remote Settings parsing, JEXL filter subset, Mozilla version comparator, selection | **Done, 8 tests** |
| Connection state machine (retry, network change, idle sleep) | **Done, 5 tests** |
| Slint interface: home, servers, settings, all bound to the settings file | **Written, type-checked for Android**; not yet run on a device |
| Kotlin bridge: `VpnService`, permission flow, JNI | **Written**; compiles only in CI, never run on a device |
| **Tunnel transport**: FxA sign-in, Guardian, uTLS Firefox fingerprint, HTTP/2 + HTTP/3 tunnels, WARP | **Not implemented** — this is the gap |
| Split tunneling enforcement, relay, upstream proxy | **Not implemented** (rule engine and settings exist) |

`cargo test -p aropl-core` runs 66 tests today, all passing, on the machine
this was written on. The interface and the JNI bridge are checked with
`cargo check`; the APK path is only exercised by CI.

## Why Rust, and what it is meant to buy

- **One language from the settings file to the packet loop.** The original
  split its logic across Go (66k lines) and Dart (65k lines) with a `gobind`
  boundary; every state lived on both sides of it.
- **No Dart VM, no Go runtime, no `hev-socks5-tunnel` helper process.** The
  VPN process is one statically linked binary: less RAM at rest, one thread
  pool instead of three runtimes, and no second process to be killed and
  restarted by the system.
- **A UI that is drawn, not interpreted**: Slint compiles to Rust with the
  software renderer, so the interface costs no GPU wake-ups (the biggest
  battery item in a VPN app that mostly sits idle) and no CJK-sized font
  fallback machinery.
- **APK size**: no Flutter engine (~8 MB per ABI) and no Go runtime
  (~6 MB). The build strips and LTOs the Rust side; the Kotlin side is three
  files.

## Layout

```
crates/aropl-core      the decision logic: settings, routing, DNS, TUN plan,
                       server list, connectivity check, state machine
crates/aropl-ui        the Slint interface and the controller that binds it
crates/aropl-android   the JNI bridge (cdylib) the Kotlin layer calls
android/               the Gradle project: NativeActivity + VpnService
docs/                  architecture, feature matrix, build notes
```

## Build

```bash
cargo test -p aropl-core          # the logic, anywhere
cargo check -p aropl-ui           # the interface
```

The Android build (NDK + Gradle) is described in [docs/BUILD.md](docs/BUILD.md).

## License

GPL-3.0-or-later, the same as the original: this is a derivative work of it.
The AROPL VPN name and its disclaimer from the original repository apply.
