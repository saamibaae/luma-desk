# Inspiration and remaining work

Version 0.2 adds a receiver statistics panel, cursor follow, a separate window capture source, adaptive Wi-Fi recovery and an optional Intel encoder path. The projects below informed those choices. Their source code was not imported. Keep browser-only access, local transport and low idle use as constraints for future changes.

| Reference | What the project describes | What to try in Luma Desk |
| --- | --- | --- |
| [Glass](https://github.com/Ntarasiuk/glass) | A live capture-to-display meter and a zoomed trackpad view that follows the pointer | Add a pointer-follow option when zoomed. Report separate timing stages and verify the full response with a camera. |
| [NerveDesk](https://github.com/polichdev/NerveDesk) | A mobile performance display showing host and device frame rates plus decoder queue data, and hardware encoding via Windows Media Foundation | Add comparable counters to Controls. Benchmark a native Windows encoder against FFmpeg with the same settings before taking on the maintenance cost. |
| [NexaDesk](https://github.com/dollarkillerx/NexaDesk) | Distinguishes transient Wi-Fi interruptions from congestion and separates control from video delivery | Test a short loss burst against sustained congestion. Preserve reliable commands, recover video at a keyframe and avoid a permanent quality drop after a short stall. |
| [AppRemote](https://github.com/asaday/AppRemote) | Streams a selected Windows window to a phone browser | Offer a laptop-selected application mode for reading or playback. Stop capture if the window closes. Treat input restriction as a separate requirement before advertising privacy. |
| [Sunshine](https://github.com/SunshineStream/Sunshine) and [Moonlight Web Stream](https://github.com/MrCreativ3001/moonlight-web-stream) | GPU encoding across AMD, Intel and NVIDIA, plus a browser client for the streaming host | Add an encoder compatibility check and test Intel Quick Sync. Keep one local host and the existing direct browser path. |
| [QtRemoteDesktop](https://github.com/spygg/QtRemoteDesktop) | Monitor selection, clipboard exchange and streaming fallbacks | Support non-16:10 and multiple displays before adding clipboard or file features. Luma Desk already handles explicit text transfers. |

## Validation and follow-up experiments

1. **Separate network, decode and presentation measurements.** In [phone.js](web/phone.js), count incoming WebCodecs bytes and dropped frames directly. Compare those receiver counters with the host send rate under controlled packet loss. Do not infer data channel loss from unrelated RTP counters. Record frame submissions separately from decoded frames. Compare both with the host's encode rate in [stream.rs](src/stream.rs). Keep measurements local and discard them after a session.
2. **Keep touches responsive under load.** The regular video path is a WebRTC track. The fallback carries encoded frames over an ordered reliable data channel. Compare that fallback with a lower-resolution WebRTC track under congestion. Keep clicks and keystrokes reliable. Track queue age and make recovery wait for a decodable frame. Check that bitrate drops before resolution and that quality returns when the connection stabilizes.
3. **Make small text easier on a phone.** Test the zoomed trackpad at the edge of the viewport on a physical phone. Test taps, drags, rotations and the on-screen keyboard. Check that the existing Fit action always restores the whole desktop. Preserve direct touch and manual pan.
4. **Test physical screen-off behavior separately.** Connect after the Windows display timeout with the machine awake, then try a drag and a reconnect. Compare that with Dark screen. Keep any future virtual display driver optional and require a local recovery path for unplug, crash and disconnect.

## How to judge progress

- Compare 1920 × 1200 at 60 fps first, then test higher levels. Repeat with the same content, Wi-Fi location and encoder. Report freezes and frame drops during 30 minutes of motion.
- Film at least 100 taps at 240 fps or faster. Measure ordinary app clicks separately from the response patch, since the patch reacts on finger contact and normal taps commit on release. Record median and 95th percentile. A 20 ms tap-to-visible response is a goal. A network round trip alone cannot establish it.
- Close the setup tab and desktop switch. Measure the actual installed idle host over ten minutes with its tray and network discovery enabled. Report private working set, total working set and CPU time. Repeat with the host stopped.
- Test with no WAN connection, lock and unlock, network changes, phone backgrounding, revocation and emergency disconnect. A new feature must preserve these safeguards.
