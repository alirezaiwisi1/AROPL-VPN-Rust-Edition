# Architecture

## Layers

```
┌──────────────────────────────────────────────────────────────┐
│ Slint interface (crates/aropl-ui)                            │
│   ui/*.slint   home, servers, settings                       │
│   lib.rs       App: binds the window to the settings file    │
│                and the connection state                      │
├──────────────────────────────────────────────────────────────┤
│ Core (crates/aropl-core) — no platform, no I/O policy         │
│   config      settings, validation, Reset, 0600 save          │
│   routing     geosite/geoip parsing, rule matching, regions   │
│   resolver    DNS forms, wire codec, racing, system fallback  │
│   tun         interface plan, fake range, IP modes, MTU       │
│   serverlist  Remote Settings, JEXL subset, selection         │
│   state       connection state machine                        │
│   netcheck    "is this device online at all"                  │
│   hellosplit  ClientHello split points                        │
│   evasion     host-name validation for WARP SNI               │
├──────────────────────────────────────────────────────────────┤
│ Android bridge (crates/aropl-android + android/)             │
│   JNI: init/start/stop/state/MTU/apps   ~200 lines of Rust    │
│   Kotlin: VpnService + permission flow  ~130 lines           │
└──────────────────────────────────────────────────────────────┘
```

Everything above the bridge knows nothing about Android; everything below it
knows nothing about policy. The Kotlin layer has no conditionals about the
VPN's behaviour: it receives a JSON interface plan and applies it.

## The three boundaries

**`aropl_core::config::Config`** — the single source of truth, byte
compatible with the Go edition's `config.json`. The UI writes it, the core
reads it, and a file written by the old app loads here unchanged (there is a
test for that, `loads_a_go_written_config`).

**`aropl_ui::Tunnel`** — what carries traffic. `start(&Config)` returns the
endpoint it opened at or the reason it failed; `stop()` closes it;
`speed()` feeds the home page. The transport crate implements it; today
`UnavailableTunnel` returns a readable error instead of pretending.

**`aropl_core::resolver::TlsTransport`** — the two TLS operations the
resolver needs (a DoH POST and a DoT exchange). Keeping them abstract is what
lets the core build and test on a machine with no C toolchain.

## Why these choices

**Rust core, no platform types.** `std` only, plus `serde`, `serde_json`,
`regex`. No `tokio`, no `hyper`, no TLS: the core must build in seconds and
be testable in a loop, and none of those belong in a decision layer.

**A hand-written protobuf reader.** `geosite.dat` is 8–17 MB of nested
messages; reading only the wanted tags keeps the parse to a few hundred
milliseconds and lets the routing folder be reloaded without a dependency on
`prost` and its build script.

**Merged ranges, not a prefix list.** `geoip.dat` has hundreds of thousands
of CIDRs; merging them once at load makes a decision a binary search over
`[u8;16]` — which is also how the Go version keeps it fast.

**Slint with the software renderer.** The screen is a list and a switch.
Software rendering means no GL context, no GPU wake-up on every frame, and no
`libEGL` cost at startup; it also removes the C++ toolchain from the build.

**One `.so` per ABI, three ABIs.** `arm64-v8a`, `armeabi-v7a`, `x86_64` — the
same set the original shipped, built by `cargo-ndk` in CI.

## The state machine

`state.rs` has the transitions the app showed: Off → Connecting → On, with
`Reconnecting{attempt}` (bounded retries, no retry without a network),
`Sleeping` (after `proxy.idle_sleep`, woken by activity), and
`Failed{reason}`. Five tests cover the paths; nothing in the UI invents its
own state.

## What is deliberately not here yet

The transport. See [FEATURE-MATRIX.md](FEATURE-MATRIX.md#why-the-transport-is-missing-precisely):
the machine this was written on cannot compile a TLS stack, so the tunnels,
FxA, Guardian, uTLS, and WARP are the next crate rather than untested code
committed today.
