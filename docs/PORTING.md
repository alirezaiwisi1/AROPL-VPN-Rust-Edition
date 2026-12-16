# Porting AROPL VPN from Go to Rust

The goal: the original AROPL VPN app (alirezaiwisi1/AROPL-VPN, v1.0.38) with
its Flutter UI unchanged and its Go core replaced by Rust, piece by piece.
This file maps what the UI calls in the core, what is ported, and what is
left.

## 1. The interface the Flutter app uses

The Go core is a **gomobile library**, not FFI from Dart. There are two
layers, and the Rust core keeps both:

### a) Kotlin → core: `mobile.Mobile` (gomobile, core/mobile/mobile.go)

Kotlin (`app/android/.../CoreService.kt`, `MainActivity.kt`,
`CrashReport.kt`) calls static methods of the class gomobile generated. In
the Rust Edition the same class is `app/android/app/src/main/java/mobile/Mobile.java`
with `native` methods implemented in `crates/aropl-mobile/src/lib.rs`
(`libaropl_mobile.so`). Same names, same types, errors thrown as
`java.lang.Exception` as gomobile does, so the Kotlin is unchanged.

| Method | What it does | Rust |
| --- | --- | --- |
| `start(dataDir, on)` throws | start the daemon, its local API and token | ported |
| `stop()`, `running()` | stop / is it running | ported |
| `setOn(on)`, `connect()`, `isOn()`, `connectPending()` | power, and "connect within a minute or give up" | ported |
| `confirmed()` | the one "connected" rule: a real request went through | ported (set only after a request through Mozilla's proxy returns) |
| `exitCountry()` | country the traffic leaves from | ported (from the test request's Cloudflare trace) |
| `tunConfig(mtu)` throws, `stopTun()`, `tunMTU()` | open the VPN's SOCKS5 listener, write hev-socks5-tunnel's config | ported (MTU override returns 0 = app default) |
| `dashboardAddress()`, `lastError()` | where the local API listens / why the core stopped | ported |
| `networkChanged(connected)`, `note(msg)` | Android network state, log lines | ported |
| `directApps()` | apps the routing region leaves out | stub: empty (routing not ported) |
| `proxyAddress()`, `setProxyListener(open)` | proxy mode's open 127.0.0.1:10810 | stub: not ported (logs it) |
| `speed()` | traffic rate for the notification | stub: "0,0" |
| `setTimeZone`, `setWarpEngine`, `diagnostic` | time zone, WARP engine path, diagnostics flag | no-ops |

### b) Flutter → core: the local HTTP API (core/internal/service/dashboard_api.go)

`app/lib/core/android_core.dart` gets the address from `dashboardAddress`,
reads the token from `<dataDir>/local-api.token`, and `core_api.dart` calls
the API with `X-Local-Token`. JSON in, JSON out; errors are
`{"error": "..."}` with a 4xx/5xx status. The Rust server is
`crates/aropl-mobile/src/api.rs`; the JSON shapes follow the app's own
lenient parsers (`app/lib/core/models.dart`).

| Endpoint | Rust |
| --- | --- |
| `GET /api/status` | ported (phase, accounts, connect_pending/failure, confirmed, exit, pass, selection) |
| `GET /api/accounts`, `POST /api/accounts/{id}/activate`, `/enabled`, `DELETE /api/accounts/{id}`, `POST /api/accounts/order` | ported |
| `POST /api/accounts/{id}/refresh` | 501 not ported yet |
| `POST /api/signin` (email+password), `GET/POST/DELETE /api/signin/{id}` | ported (steps: working, need_unblock_code, need_email_code, need_totp, need_email_link, done, failed, cancelled) |
| `POST /api/signin` with `account_id` (sign in again with stored password) | 409: the Rust store keeps no password, the user types it |
| `POST /api/signin/browser` (session token from the WebView) | ported |
| `POST/DELETE /api/signin/browser/proxy` (the WebView's proxy) | 501 not ported yet |
| `POST /api/backup/inspect`, `POST /api/backup/import` | ported (accounts + refresh tokens from the original's backup zip) |
| `GET /api/backup` (export) | 501 not ported yet |
| `GET/PUT /api/settings`, `POST /api/settings/reset` | ported (config.json kept as raw JSON) |
| `POST /api/power`, `POST /api/retry`, `POST /api/test` | ported |
| `GET /api/locations`, `POST /api/location` | ported (Mozilla's Remote Settings server list) |
| `POST /api/locations/ping`, `POST /api/delay` | 501 not ported yet ("fastest" uses the recommended location) |
| `GET /api/logs?after=` | ported |
| `GET/DELETE /api/usage`, `GET/DELETE /api/connections` | empty lists (counters not ported) |
| `GET /api/warp` | `available: false` (Phase 2) |
| `GET /api/routing` | `enabled: false` with "not ported yet" |
| everything else under `/api/` (warp test, routing update/test, dns test, relay test, upstream proxy test, system proxy, session link, tun programs) | 501 "not ported yet" |

## 2. Where the Go core does each part

| Part | Go | Rust |
| --- | --- | --- |
| Firefox Account sign-in (onepw `authPW`, HAWK, `/account/login`, unblock code, email code, TOTP, OAuth `fxa-credentials` grant, refresh) | `internal/fxa/{fxa,signin,hawk,tokens,oauth_code}.go`, flow in `internal/service/signin_flow.go` | `crates/aropl-transport/src/{fxa,hawk}.rs`, flow in `crates/aropl-mobile/src/signin.rs` |
| Fastly's client challenge on HTTP 406 (PAT declined, proof of work, client metrics; image CAPTCHA asked of the user) | `internal/fxa/challenge.go` | `crates/aropl-transport/src/challenge.rs` (CAPTCHA: fails with "not ported yet") |
| Backup import | `internal/service/backup.go` | `crates/aropl-mobile/src/backup.rs` |
| Account store, quota threshold, failover order | `internal/accounts` | `crates/aropl-core/src/{accounts,accounts_manager}.rs` |
| Guardian ProxyPass (`GET vpn.mozilla.org/api/v1/fpn/token`, quota headers) | `internal/guardian` | `crates/aropl-transport/src/guardian.rs` |
| Server list (Remote Settings `vpn-serverlist`) | `internal/serverlist` | `crates/aropl-core/src/serverlist.rs` |
| Mozilla tunnel: TLS to `*.fastly-masque.net`, HTTP/2 extended CONNECT with `Proxy-Authorization: Bearer <pass>` | `internal/proxy/{upstream_h2,upstream_tls,session,pool}.go` | `crates/aropl-transport/src/{h2tunnel,tls,engine}.rs` |
| HTTP/1.1 CONNECT fallback | `internal/proxy/upstream_h1.go` | `crates/aropl-transport/src/h1tunnel.rs` |
| HTTP/3 (QUIC) tunnel | `internal/proxy/upstream_h3.go` | not ported (falls back to HTTP/2) |
| Firefox ClientHello (uTLS) | `internal/firefoxtls`, `internal/controlplane` | not ported: rustls (see gaps) |
| ClientHello splitting / evasion, API relays | `internal/hellosplit`, `internal/evasion`, `internal/service/relay_*` | not ported |
| SOCKS5 for the VPN (hev-socks5-tunnel → core) | `internal/proxy/socks.go`, `core/mobile` `TunConfig` | `crates/aropl-transport/src/socks5.rs`, `crates/aropl-mobile/src/daemon.rs` |
| WARP / Aether (separate `libaether.so` process, SOCKS5 on loopback; the core's connections to Mozilla go through it) | `internal/warp`, `internal/proxy/warp_session.go`, `.github/actions/warp-engine` | Phase 2 |
| Routing (region lists, direct apps), DNS settings, system proxy, TUN on desktop, updates | `internal/routing`, `internal/resolver`, `internal/service/*` | later (some pieces exist in `aropl-core`, not wired) |

## 3. Phases

- **Phase 1 (this):** the original Flutter app on a Rust engine for the
  account (sign-in, browser sign-in's token step, backup import) and the
  Mozilla tunnel (Guardian pass, server list, HTTP/2 CONNECT, the VPN's
  SOCKS5). Unported features answer "not ported yet".
- **Phase 2:** WARP/Aether: run `libaether.so` as the original does (or a
  Rust MASQUE client), route the Mozilla connections through its SOCKS5,
  `/api/warp*`, and the status's `warp` block.
- **Later:** HTTP/3, the delay test and "fastest", routing and direct apps,
  proxy mode, traffic counters and data usage, backup export, stored
  passwords, the WebView sign-in proxy, CAPTCHA answers, relays/evasion,
  a Firefox-shaped ClientHello.

## 4. Known gaps and risks

- **ClientHello.** Go presents desktop Firefox's ClientHello (uTLS) to
  Mozilla. The Rust engine uses rustls, whose hello is not Firefox's. Tested
  from a datacenter network (2026-12-16): Firefox Accounts answers 406 to
  any client there, including a Firefox-impersonating one, and the Rust
  challenge solver clears it (`examples/probe406.rs` reaches "Unknown
  account", errno 102); Guardian answers 401 to a fake token over rustls;
  a Mozilla proxy answers a rustls HTTP/2 CONNECT with a fake pass
  ("parsing JWT failed", `examples/probe_h2.rs`). So rustls is accepted
  today. If Fastly starts refusing by fingerprint, the fix is a
  BoringSSL-based stack with a configurable hello (the `boring` crate, as
  `wreq` does for Firefox), not rustls.
- **No real account was used in Phase 1.** The full chain (pass → CONNECT
  with a real pass → traffic) has not been exercised end to end.
- The image CAPTCHA Fastly sometimes asks is not answered: the sign-in
  fails with "not ported yet"; the original shows the image.
- "Fastest" location = recommended location until the delay test is ported.
- UDP through the VPN (QUIC, calls) is refused by the SOCKS5 listener; apps
  fall back to TCP. DNS is answered by hev-socks5-tunnel's mapdns as in the
  original.
