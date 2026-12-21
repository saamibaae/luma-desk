# Luma Desk

Control your Windows desktop from Chrome on your iPhone while both devices are on your home network. Pair once at the computer. On later visits, open **https://laptop.local:8443/** in the same phone browser, tap **Connect** and verify your passkey.

The Rust host runs in the Windows tray. **You can close the laptop browser after pairing.** Open **Luma Desk Switch** on your desktop to start or stop the host. Stopping the host ends the connection and keeps your pairing.

[Setup and controls](START-HERE.md) · [Build and test](#build-on-windows) · [Security](SECURITY.md) · [Roadmap](ROADMAP.md)

## On this branch

In **Touch**, tap or swipe with one finger directly on the picture. Luma Desk sends [native Windows touch](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-injecttouchinput). For apps built around a mouse, scroll with two fingers or switch to **Pad**. Pinch zoom stays local to the phone. A second finger cancels any active single contact.

The stream worker can wake on a packet between media updates. If Windows cannot set up the wait, the worker falls back to the previous sleep interval. The tray process has no extra idle timer.

## New in 0.3.1

**Reconnect after switching apps.** Leaving Chrome ends the stream and keeps the pairing. Return to the same tab or reopen the bookmark and verify your passkey again. A fresh sign-in can replace a previous connection even when the phone missed its disconnect message.

## New in 0.3.0

- **Two fingers scroll at any zoom.** Pinch to zoom around your fingertips. Tap **Pan** to move the enlarged view with one finger, then tap it again to resume control.
- **Controls → Audio output → Both** automatically aligns laptop and phone playback for apps that follow the Windows default output. It requires the separately licensed [VB-Audio VB-CABLE](https://vb-audio.com/Cable/) driver. After [one-time setup](START-HERE.md#audio-timing), choose Both from the phone with the laptop dashboard closed. Expect roughly 100 ms of added audio delay plus device latency. Actual speaker timing varies.
- **Laptop** and **Phone** work without the driver. If automatic sync is unavailable, choose **Play both without sync** for direct playback on both devices. Optional manual Chrome tab sync remains available there.

## New in 0.2

- **Travel access** keeps the saved home network intact. Choose your own Private hotspot for up to two hours in the laptop dashboard. Only the browser already paired at home can authenticate.
- **Performance** shows host and phone frame rates, received bitrate, drops, control RTT and available decoder or buffer measurements. Auto mode tolerates brief Wi-Fi interruptions and reduces bitrate before resolution.
- **Focus window** zooms the desktop view. **Stream window** changes the video source to a specific Windows window with FFmpeg gfxcapture. System audio and system actions still apply to the whole PC.
- **Follow pointer** keeps the cursor in view on a zoomed trackpad. Intel Quick Sync joins the encoder choices. Run the host with `--encoders` from a console with output redirected to a file to test synthetic video. This check runs only on demand.

## What you can do

- Tap to click, use a relative trackpad, pinch to zoom, type, and send shortcuts.
- Listen to Windows audio, use media controls, adjust brightness where supported and exchange clipboard text on request.
- Stream the full primary desktop at a 60 fps target. Auto starts at 1920 × 1200, adjusts bitrate before resolution, and can step up to 2880 × 1800 on supported devices.
- Darken the laptop with a capture-excluded overlay or request that Windows wake the panel. The overlay leaves Windows unlocked and the display powered.
- Disconnect locally with **Ctrl + Alt + F11** or quit the host with the desktop switch.

## Before you start

This is an early Windows x64 build for one saved home network, one optional temporary Private hotspot, one paired browser and one active session. The current video sizes assume a 16:10 primary display on DXGI output 0. Other aspect ratios can stretch. Keep Windows awake, signed in and unlocked. The host cannot control UAC or the Windows lock screen. Protected video and displays that stop rendering while off may appear black.

The phone needs a browser that supports WebRTC and passkeys, permission to use the local network, and one-time trust in a unique local certificate. Review the **complete** fingerprint on the laptop before granting device-wide trust. Do not expose these ports to the internet.

Luma Desk runs a separate **FFmpeg** executable. Use a Windows build with lavfi, ddagrab, tee, framecrc and at least one supported H.264 path (AMD AMF with vpp_amf, NVIDIA NVENC, Intel QSV, or libx264). HEVC is optional. Phone, direct dual playback and manual tab audio need libopus. Add FFmpeg to PATH before running the installer. Neither FFmpeg nor VB-CABLE is bundled.

## Build on Windows

Use Rust stable for x86_64-pc-windows-gnu with rustfmt, Clippy and rust-docs, MinGW-w64 GCC and windres, CMake and Python 3.11+. Make sure GCC and windres select the GNU toolchain. From PowerShell in the repository root, run

```powershell
$env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-gnu'
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP 'luma-desk-release-build'
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=/builder"
cargo fmt --all --check
cargo clippy --locked --release --all-targets -- -D warnings
cargo test --locked --release
.\package\Build.ps1
```

The build script stages an unsigned Windows package in a new `dist\Luma-Desk-Windows` directory. Use `-Destination` for a different empty location. It checks the dependency notices against the local Cargo cache. Run `Install.cmd` from the staged folder and follow the [setup guide](START-HERE.md). The installer asks separately about starting at sign-in, adding the desktop switch and configuring Private firewall rules. The app runs as the current user. Only firewall changes require administrator approval. Follow your organization's script signing policy.

## Isolated browser test

Use Node 24 and Chrome. The test uses synthetic video and audio, loopback listeners on alternate ports, a temporary browser profile and a virtual passkey authenticator. It simulates mute and the tab picker without opening Windows audio capture. Install Playwright locally for this test only.

```powershell
npm install --no-save --ignore-scripts playwright@1.65.0
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP 'luma-desk-lab-build'
cargo build --locked --release --features idle-test --bin luma-desk
$env:LAB_EXE = Join-Path $env:CARGO_TARGET_DIR 'release\luma-desk.exe'
$env:CYCLES = '3'
node tests/sync-audio.cjs
node tests/browser.cjs
```

The test maps laptop.local to loopback inside the test browser. It verifies the certificate and hostname independently, exercises pairing, checks an unauthorized request is rejected, renders moving video, disconnects and revokes access. It makes no changes to Windows trust or DNS. Never distribute the test build. To extend the run, set SOAK_SECONDS to 1800 or CYCLES to 100.

Set `INPUT_TIMING=1` before the browser test to collect median and 95th percentile round trips during video. It alternates single pings with pings after four zero-distance pointer messages. The synthetic worker rejects desktop input, so burst timings include rejection replies. Compare the same video settings on an idle machine. These measurements exclude physical touch, Windows injection, Wi-Fi and the return video path.

The gesture tests also drive Chrome touch events through the live loopback connection. The isolated worker must reject every desktop input message. To test a release build with a paired phone, try a tap, a short swipe, a long fling, a reversal and a pinch in a browser article and a Windows list. Test after zooming and after a reconnect. Check that an interrupted swipe never clicks an item or leaves it pressed.

For an idle sample, close the dashboard, disconnect the phone and use `node tests/idle.cjs --pid NUMBER --seconds 600` with the tray process ID. This includes discovery. A lab-only idle sample excludes the tray and LAN discovery. Browser control RTT excludes capture, encode, phone decoding and presentation. See [real device tests](START-HERE.md#check-real-performance) before drawing conclusions about latency or fps.

## How it works

1. A local dashboard on loopback controls pairing. The selected Windows Private network serves HTTPS with local multicast DNS. The host requires both a browser binding and a passkey assertion for a new session.
2. A session worker starts FFmpeg after authorization. DXGI captures Windows output 0. FFmpeg interleaves packet sizes and Annex B frames on one pipe. A bounded queue discards stale prediction chains until a keyframe.
3. The Rust str0m library sends WebRTC video and optional Opus audio directly to the browser. Automatic Both uses an encrypted WebRTC data channel for 5 ms blocks of 48 kHz stereo, 16-bit PCM (about 1.54 Mbps before overhead). Startup clock measurements and periodic drift correction align the two playback schedules. A WebCodecs path handles some receivers with limited H.264 negotiation.
4. The host owns the worker through a Windows job. Closing the desktop switch leaves the host running. Stopping hosting exits the tray process and its worker. No relay, public ICE server or cloud login is required for the stream.

The optional Windows integration test `cargo test --release --locked --bin luma-desk isolated_window_video -- --ignored --nocapture` briefly creates a test card and captures only that window with FFmpeg. It needs an interactive desktop and a build of FFmpeg with gfxcapture. It saves no media.

With physical speakers selected and VB-CABLE idle, `cargo test --release --locked --bin luma-desk hardware_silent_cable_timing -- --ignored --nocapture` checks the timing of 100 silent stereo packets without switching outputs. Measuring actual speaker alignment requires a separate recording of both devices.

## License

Luma Desk source is offered under [MIT](LICENSE). Third-party components retain their own terms. See [dependency notices](THIRD-PARTY-NOTICES.txt) and [VB-Audio’s donationware licensing terms](https://vb-audio.com/Services/licensing.htm). Run `python tools/notices.py` after changing dependencies and review the diff before packaging.
