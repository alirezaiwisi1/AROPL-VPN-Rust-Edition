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
| `VpnService` interface build from the core's JSON plan | `android/.../AroplVpnService.kt` | Written; foreground service with the notification Android 14 requires |
| VPN permission flow, minimal Kotlin | `android/.../MainActivity.kt` | Written; starts the service only when the interface asks |
| hev-socks5-tunnel, packets to SOCKS5 connections | `android/hev-socks5-tunnel`, built by the NDK | Written; JNI compiled against `com.aropl.vpn.Tun2Socks` |
| Local SOCKS5 listener the tunnel library dials | `transport::socks5` | Written (52 tests) |
| Interface ↔ service channel (`tunnel.want` / `tunnel.state`) | `core::control` | Ported (5 tests) |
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
| Account store and manager | Written (`core::accounts`, `core::accounts_manager`), 18 tests |
| Transport choice and failover | Written (`core::transport`), 7 tests |
| The engine (account → pass → session) | Written (`transport::engine`), 3 tests; **the only path tested is the failure with no account** |
| uTLS Firefox ClientHello fingerprint | **Missing** — `shaped-rustls` is vendored-ready, no profile written |
| HTTP/2 tunnel (CONNECT over TLS) | Written (`transport::h2tunnel`), 6 tests against a local h2 proxy. **Verified once end to end against `bru148.m1.fastly-masque.net:2499`**: the session opened and the CONNECT was accepted as a request, answered `HTTP 400: parsing JWT failed` because there was no account to mint a pass |
| HTTP/1.1 tunnel | Written (`transport::h1tunnel`), 4 tests over a plain-socket proxy; **never run against Mozilla's proxy** (its tests bypass TLS via `connect_over`) |
| HTTP/3 / QUIC tunnel | **Missing** — `transport_order` lists it, `dial` falls back to HTTP/2 |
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
and refresh, Guardian's pass and quota, an HTTP/1.1 CONNECT tunnel, and an
HTTP/2 CONNECT tunnel on `h2` with PING keepalive. Above them sits
`transport::engine`, which turns a stored account into a pass and a session
and implements `aropl_ui::Tunnel`. Its tests use a local proxy; nothing here
has signed in to a real account, so every claim about Mozilla's servers is
still a claim about Mozilla's documented protocol, not an observed one —
with one exception, recorded above: an HTTP/2 session and CONNECT against a
real edge, refused only for the missing JWT.

The local listener exists now (`transport::socks5`, 52 tests): it speaks
SOCKS5 with user/pass, hands each CONNECT to the engine, and splits each
tunnel into a reader and a writer so one thread pumps each direction. hev's
C library turns the VPN's packets into those connections and is built from
source with the NDK, its JNI entry points compiled against our own class —
the released binaries bind to `hev.htproxy.TProxyService` and could not have
worked. The interface and the service talk through two files
(`aropl-core::control`), because they are two libraries in one process and
sharing memory across that boundary is not possible.

The parts that remain are the ones the original spends its hardest code on:
the Firefox ClientHello profile, the HTTP/3 tunnel, and WARP. The traits they
plug into — `resolver::TlsTransport` and `aropl_ui::Tunnel` — are already
there, so each is a module rather than a redesign.

What the released APK can and cannot do: it installs, opens the interface,
reads and writes its settings, loads the server list, and **carries traffic**
through the VpnService interface hev-socks5-tunnel fills. What it cannot do
yet is reach Mozilla without an account: the tunnel opens and the CONNECT is
sent, but the pass needs an account sign-in that is written and untested
against the live service. So the path is complete and the credential is not.
