# Building

## The core and the interface (any machine)

```bash
cargo test -p aropl-core        # 66 tests
cargo check -p aropl-ui         # the Slint interface type-checks
```

On Linux you need the GUI development packages Slint's window backend links
against:

```bash
sudo apt-get install -y pkg-config libfontconfig-dev libxkbcommon-dev \
  libwayland-dev libx11-xcb-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

## The APK

Needs the Android SDK (platform 34, build-tools 34), NDK 27, JDK 17, and
`cargo-ndk`:

Signed with `android/keystore/aropl-release.p12` (password in
`android/keystore.properties`). That key is deliberate and public: it lets
each build install over the one before it. Replace both files with your own
for a store listing — and never reuse this one there.

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
cargo install cargo-ndk

# arm64-v8a and x86_64 only: the 32-bit build fails inside Skia's own
# toolchain (API 21 vs the NDK's API 26 requirement).
for abi_target in aarch64-linux-android x86_64-linux-android; do
  cargo ndk -t "$abi_target" -o android/app/src/main/jniLibs \
    build --release -p aropl-ui -p aropl-android --features aropl-ui/android-backend
done

cd android && gradle assembleRelease
```

CI does exactly this (`.github/workflows/ci.yml`) and uploads the APK. That is
the only place the APK path has been exercised.

Every push to `main` also publishes the APK as a GitHub Release, tagged
`apk-<short sha>`, with its SHA-256 in the notes — that is the download link
to hand to a phone.

## How this was developed, and the limits of that

The development machine is an Android phone running a Linux userspace with:

- **no C compiler** (`cc`, `gcc`, `clang`, `make`, `pkg-config` all absent),
- **no JDK, no Android SDK, no NDK**,
- 7 GB of RAM, of which about 1 GB free while compiling.

What that allowed, and what it did not:

| Work | Possible here | How it was verified |
| --- | --- | --- |
| `aropl-core` (std + serde + regex) | Yes | `cargo test`, 66 tests |
| Slint markup and the UI controller | Yes | `cargo check --target aarch64-linux-android` |
| JNI bridge | Yes | `cargo check` |
| Kotlin, Gradle, manifest | No | CI only |
| The TLS/QUIC transport | No | not written (see FEATURE-MATRIX) |

Two local workarounds made Rust buildable at all, and neither is committed:

1. `/usr/local/bin/cc` — a small `cc` that drives the bundled `rust-lld` and
   adds the crt objects, so rustc can link without a C compiler.
2. `rustup target add aarch64-unknown-linux-musl` was tried first (static,
   no libc needed) but the host-arch binaries that proc macros and build
   scripts produce still need a linker, which is why (1) exists.

To reproduce on a normal machine: install `build-essential` (or any `cc`) and
none of this is needed.
