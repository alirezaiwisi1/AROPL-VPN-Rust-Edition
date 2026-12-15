# Feature matrix

Every user-visible feature of the original Android app, where it lives in the
Rust edition, and how far it has been verified. Three states only:

- **Ported** — the logic exists in `aropl-core` and a test covers it.
- **Written** — the code exists but has never run (no device, no SDK here).
- **Missing** — not implemented yet. This is the honest list.

## Settings and data

| Feature | Where | State |
| --- | --- | --- |
| `config.json` read/write, unknown fields rejected, 0600 | `config.rs` | Ported (7 tests) |
| Go duration strings (`15m0s`, `240h0m0s`) round-tripped | `duration.rs` | Ported (3 tests) |
| Defaults for every setting; corrupt file kept as `.corrupt` | `config.rs` | Ported |
| Validation of every field, with the Go edition's messages | `config.rs` | Ported |
| `Reset connection settings` (keeps the user's own choices) | `config.rs` | Ported |
| Multi-account order and switch threshold | `config.rs` | Model only — no account store yet |
| Dashboard settings (web panel) | `config.rs` | Model only |

## Routing and split tunneling

| Feature | Where | State |
| --- | --- | --- |
| `geosite.dat` / `geoip.dat` (v2ray protobuf) without a library | `routing/geodat.rs` | Ported (4 tests) |
| Rule kinds: `geosite:`, `geoip:`, `ext:FILE:TAG`, `domain:`, `full:`, `keyword:`, `regexp:`, IP, CIDR | `routing/router.rs` | Ported (2 tests) |
| Block beats Direct beats WARP, first match wins | `routing/router.rs` | Ported (1 test) |
| Merged-range IP sets, binary search | `routing/matcher.rs` | Ported (4 tests) |
| Resolve a name to apply IP rules (`resolve_domains`) | `routing/router.rs` | Ported (1 test) |
| Region presets (ir, cn, ru, af, tr, id, br) and swapping | `routing/region.rs` | Ported (5 tests) |
| Default WARP rules for Telegram, Meta, WhatsApp, YouTube | `config.rs` | Ported |
| Geo-list download and refresh | — | **Missing** |
| Enforcing the decision per packet / per app | — | **Missing** (the plan exists, `tun.rs`) |

## DNS

| Feature | Where | State |
| --- | --- | --- |
| Server forms: `https://`, `tls://`, `udp://`, `tcp://`, bare IP | `resolver.rs` | Ported (1 test) |
| DNS message encode/decode with compression pointers | `resolver.rs` | Ported (5 tests) |
| Race every server, first answer wins, system fallback | `resolver.rs` | Ported (1 test, loopback UDP) |
| DoH (RFC 8484 POST) and DoT | `resolver.rs` via `TlsTransport` | **Missing**: needs a TLS stack (see below) |
| ECH (Encrypted Client Hello) for the relay | `config.rs` (`parse_ech_source`) | Settings validated; the handshake is **missing** |
| Filter-address detection (Iran's blocking DNS answers) | `tun.rs` | Ported (1 test) |

## Interface and platform

| Feature | Where | State |
| --- | --- | --- |
| `VpnService` interface build from the core's JSON plan | `android/.../AroplVpnService.kt` | Written |
| VPN permission flow, minimal Kotlin | `android/.../MainActivity.kt` | Written |
| JNI bridge (init, start, stop, state, MTU, per-app list) | `crates/aropl-android` | Written |
| Slint UI: home (state, server, speed), servers (list, ping), settings (every switch) | `crates/aropl-ui` | Written, type-checked |
| Android TV / remote control focus | `app.slint` | Written (Leanback launcher only; focus order unverified) |
| 15 languages | — | **Missing** (English strings only) |
| Light/dark theme | `theme.slint` | Dark values; no system switch yet |
| IPv4/IPv6/dual/ipv6-first modes | `tun.rs`, `IpMode` | Ported (1 test); enforcement missing |
| Custom MTU (1280–9000) with per-platform default | `tun.rs` | Ported (2 tests) |
| Per-app routing (excluded packages) | `tun.rs`, Kotlin service | Plan + `addDisallowedApplication` written |
| Auto-update | — | **Missing** |
| ABIs | `android/app/build.gradle.kts` | arm64-v8a and x86_64; **armeabi-v7a is blocked** by a Skia/API-26 conflict in its build (see below) |
| Backup / import of accounts and settings | — | **Missing** |
| Speed display | `aropl-ui` | Placeholder ("—"); no byte counters yet |

## Networking (the gap)

| Feature | State |
| --- | --- |
| Firefox Account sign-in (OAuth, `fxa`) | Written (`transport::fxa`), 9 tests; **not wired to the UI**, and Fastly's HTTP 406 challenge is refused rather than solved |
| Guardian device registration, proxy pass, quota | Written (`transport::guardian`), 7 tests; **not called live** (no account on this machine) |
| uTLS Firefox ClientHello fingerprint | **Missing** — `shaped-rustls` is vendored-ready, no profile written |
| HTTP/2 tunnel (CONNECT over TLS) | Written (`transport::h2tunnel`), 5 tests against a local h2 proxy; **never run against Mozilla's proxy** |
| HTTP/3 / QUIC tunnel | **Missing** |
| HTTP/1.1 tunnel | **Missing** (`http.rs` is the control plane only) |
| WARP (MASQUE) engine and its registration | **Missing** |
| Upstream SOCKS5/HTTP proxy | **Missing** (settings + validation ported) |
| API relay and shared relay pool | **Missing** (settings + validation ported) |
| TLS fragmentation / ClientHello split | Split points ported (`hellosplit.rs`); sending is **missing** |
| Network recovery | State machine ported (`state.rs`); no sockets to recover |
| Sleep after idle (`idle_sleep`) | Scheduler **missing** |

## Two build-level notes

**armeabi-v7a.** Slint's Android backend links Skia, and `skia-bindings`
compiles the 32-bit ARM toolchain at API 21 while the NDK marks `strtod_l`
unavailable below API 26, so the v7a build fails inside Skia, not in this
code. The APK covers arm64-v8a and x86_64 until that is resolved; the
original's v7a users are the ones who would notice.

**Skia is the interface's cost.** The Android backend of Slint pulls a full
Skia build, which is neither small nor quick to compile — it contradicts part
of the size argument in the README. A software-rendered Android backend would
fix both; until Slint offers one, the APK carries Skia.

## What the transport crate does and does not do yet

`crates/aropl-transport` now holds the control plane: TLS over `rustls` +
`ring` + `webpki-roots`, a hand-written HTTP/1.1 client, HAWK, FxA sign-in
and refresh, Guardian's pass and quota, and an HTTP/2 CONNECT tunnel on
`h2` with PING keepalive. Its tests use a local proxy; nothing here has
signed in to a real account, so every claim about Mozilla's servers is
still a claim about Mozilla's documented protocol, not an observed one.

The parts that remain are the ones the original spends its hardest code on:
the Firefox ClientHello profile, the HTTP/1.1 and HTTP/3 tunnels, and WARP.
The traits they plug into — `resolver::TlsTransport` and `aropl_ui::Tunnel`
— are already there, so each is a module rather than a redesign.
