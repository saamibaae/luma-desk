# Luma Desk · Windows 11 and iPhone

Stream the Windows desktop to Chrome on your iPhone over home Wi-Fi. Luma Desk uses a local passkey check and a direct encrypted connection. Leave the computer awake, signed in and unlocked. **No phone app is required.**

## Set up once at the laptop

1. Extract the whole Windows ZIP. Run **Install.cmd** as your ordinary Windows user. Choose whether to start at sign-in and add **Luma Desk Switch** to the desktop. To connect from your phone, allow the installer to add its Private-network firewall rules when prompted. Only the firewall step needs Windows administrator approval. This build is unsigned. Only install files you trust. The installer uses the FFmpeg already on your PATH.
2. Open **Luma Desk** from Start. The browser panel on the laptop is for setup. Choose the name of your trusted home network, click **Enable on this network**, then **Pair iPhone**. A Private Windows network is required. Avoid guest Wi-Fi and never forward these ports on your router.
3. With the iPhone on that same Wi-Fi, open the first QR link in **Safari** to download the laptop's public certificate. In **Settings → General → VPN & Device Management**, review the downloaded profile and its certificate details. Compare the **complete SHA-256 fingerprint** with the one displayed by the laptop before installing. Cancel if they differ or you cannot verify it.
4. After installation, go to **Settings → General → About → Certificate Trust Settings**. Enable trust for that matching Luma Desk certificate only. The laptop creates a unique local certificate and discards the authority signing key after issuing its server certificate. This manual step grants device-wide trust to the root until you remove it.
5. Open the **second QR link in Chrome** using Chrome's QR scanner. Select **Pair iPhone**, create the passkey, then compare the displayed codes. Approve the request on the laptop only if they match. The links expire in ten minutes. If the root is already trusted, skip the first code when pairing again.
6. Bookmark **https://laptop.local:8443/** in the same regular Chrome profile. Keep the private pairing link to yourself. After setup, close the laptop dashboard. The tray icon remains available.

Chrome may request local network permission. Your iPhone manages the passkey and may use the password provider you selected. The video and input stream require no external server, public DNS service or relay. The passkey provider may have its own setup and sync requirements.

## Start and stop hosting

After pairing, you can close the browser on the computer. Open **Luma Desk Switch** from the Windows desktop to check hosting status. You can also run LumaSwitch.exe from the installation directory.

- **Start hosting** starts the tray app on your saved home network. If you disabled hosting in the dashboard or changed networks, reopen settings to select a Private network.
- **Stop hosting** quits the tray app and ends any session. Pairing stays saved. Starting the app again restores access on the saved network. The switch runs only while its dialog is open.
- **Open settings** opens the laptop browser for network selection, pairing or revocation. **Close** closes only the switch.
- **Ctrl + Alt + F11** disconnects a phone but leaves the host available. To stay offline after sign-in, leave automatic startup off.

## Away from home

Pair at home first. When both devices are with you, connect them through a password-protected personal hotspot that you control, where permitted. One option is connecting the laptop to your iPhone Personal Hotspot. The laptop must see a Windows Private IPv4 connection and the phone must be able to reach it. Some hotspot configurations block local device communication or multicast name discovery. Do not classify campus, hotel or other shared Wi-Fi as Private.

1. Open **Luma Desk Switch → Open settings**. If the host is stopped, choose **Start and open settings**.
2. In **Personal hotspot**, choose your own connection. Check the displayed network carefully. Windows can check its Private classification. You confirm ownership.
3. Select the ownership checkbox, then **Use hotspot for 2 hours**. Use the same bookmark and passkey in the same iPhone Chrome profile. No new pairing or certificate installation is available in travel mode.
4. Choose **End travel access** when done. The two-hour limit, host restart, observed network loss or the emergency shortcut also end travel access. Your home selection stays saved. Merely ending a phone session allows you to reconnect within the remaining time.

This mode requires both devices to be on the same local network. It cannot reach a computer left at home from campus. Never accept a certificate warning or leave an unlocked laptop unattended in public. If you do not see the hotspot, check the Private network selection and local device permissions. Do not open the firewall to Public networks.

## Everyday use from bed

Open the bookmark, tap **Connect** and approve the passkey using Face ID or your device passcode. Rotate to landscape. Windows needs to stay unlocked. The app leaves your existing sleep settings alone.

| To do this | Use this control |
|---|---|
| Move and click | Tap the desktop directly. Hold for right click. Use **Touch** to switch to a relative trackpad. |
| Drag or scroll | Choose **Drag** and swipe once. Scroll with two fingers at normal zoom. |
| Inspect small text | Pinch to zoom. Pan with two fingers. **Fit** restores the full desktop. |
| Type or send shortcuts | Open **Keys**. Tap a modifier and the next key, or use a physical keyboard. Some system shortcuts stay on iOS. |
| Choose where sound plays | Under **Controls → Audio output**, choose **Laptop**, **Phone** or **Both**. See [audio timing](#audio-timing) for YouTube. |
| Darken the panel | Choose **Controls → Dark screen**. This requests a black local overlay excluded from capture. Tap it again to restore. |
| Recover a dark or stalled display | Choose **Controls → Wake display** to ask Windows to light the panel once. A sleeping or locked PC still needs local attention. |
| Tune picture quality | Leave **Auto** on initially. The target starts at 1920 × 1200 and 60 FPS, then adapts up to 2880 × 1800. Select 1920 × 1200 to cap it there. |
| Inspect the stream | Expand **Controls → Performance**. The laptop rate counts frames sent. The phone rate uses decoded, rendered or submitted frames as labeled. A dash means the browser lacks that metric. |
| Read a small window | Use **Focus window** to zoom the full desktop, then **Fit** to reset. **Follow pointer** works in zoomed Pad mode. |
| Capture one window | Bring the window to the front and choose **Stream window**. Use **Show desktop** to return. The switch discards the previous capture. No automatic desktop fallback occurs in window mode. |
| Stop immediately | Tap **End**, press **Ctrl + Alt + F11** on the laptop or use **Disconnect phone** from the tray. |

**Stream window is a view option for your own paired browser.** It requires FFmpeg gfxcapture and a visible application on your primary display. The host keeps keyboard and mouse actions dependent on the selected window being in front. Keep it visible and unobstructed for clicking. Closing or minimizing it can end the session. Audio, clipboard and power actions remain system-wide. A paired user can choose Show desktop at any time. This mode does not isolate another user.

**Dark screen is visual only.** It does not cut power to the panel, lock Windows, guarantee a hidden pointer or block local input. Windows and graphics drivers can wake the panel or stop rendering while it is off. Test it in person first. If the phone also turns black, turn off Dark screen or disconnect locally. Protected content, administrator prompts and the lock screen are outside the supported desktop.

Connecting from a new browser, clearing site data or losing the passkey requires **Forget this phone** and pairing again. A passkey alone cannot replace the paired browser's local key. Returning Chrome to the background ends a session as a privacy precaution.

## Audio timing

Every session starts on **Laptop**. No audio encoder runs while you use this setting. **Phone** sends system sound to the paired browser and temporarily mutes the default Windows output. **Both** keeps Windows playback and sends the same sound to the phone. It can take a few moments for the browser's audio buffer to settle. The phone can still sound slightly late because its audio has to cross the network.

For a YouTube video in desktop Chrome, you can delay just that tab on the laptop to match the phone.

1. Choose **Both → Sync a Chrome tab** on the phone. This pauses system audio streaming and opens a two-minute window to select the tab.
2. Open **Luma Desk Switch → Open settings** on the laptop. Click **Share tab audio** in desktop Chrome. Select your YouTube tab with audio enabled. The Chrome picker requests video too. Luma Desk disables that tab video track and continues its existing desktop stream separately.
3. Keep the settings tab open. Start with **50 ms**. If you hear the phone second, raise **Laptop delay**. If you hear the laptop second, lower it. Use the plus and minus buttons for single milliseconds. The phone remembers this setting. Recheck after changing audio output devices, especially Bluetooth.
4. Choose **Stop tab sync** or stop sharing in Chrome to return to **Laptop**. Closing the dashboard also ends tab audio. Other apps keep playing locally. Regular **Phone** and **Both** work with the laptop settings tab closed.

The slider adjusts sound on the laptop only. It leaves video timing alone. This is manual alignment for one tab, so an exact match can drift as Wi-Fi or device buffering changes. **Performance → Audio buffer** shows the receiver's recent average jitter buffer time when available. It excludes speaker output and other delays.

When you leave **Phone**, Luma Desk restores the mute it applied unless something else changed the endpoint volume or mute. It leaves a pre-existing mute alone. If Windows, the tray app or the audio driver crashes, check Windows mute manually. If your driver also silences the phone when the laptop is muted, use **Both**. Changing Windows audio devices may require selecting **Laptop** and enabling audio again.

## If something does not work

- **No local address** — confirm the tray is running, the network is still Private, and the correct Wi-Fi network is selected. The phone and laptop must be able to reach each other. The router needs local multicast discovery for laptop.local. VPNs, guest isolation and another device using that name can interfere. Do not click past TLS warnings or substitute a raw IP for the passkey address.
- **No frames** — unlock Windows locally, check that the lid is open, and try Wake display. If a stream is active, switching to H.264 can help a device with limited HEVC support. Check that FFmpeg still supports ddagrab, vpp_amf and h264_amf, or the NVIDIA/software fallback.
- **Firewall** — the installer offers inbound TCP 8443 and 8444, UDP 47778 and 5353 for the installed app on Private local subnets. TCP 8444 only serves the public certificate at a temporary link. The setup panel is bound to the laptop's loopback address on port 47890. Leave Public network access disabled.
- **Windows locked or sleeping** — the host cannot sign in, bypass Windows security prompts, or wake a sleeping laptop. Lock, shutdown, restart and sleep can all end access. Unsaved work can block shutdown.
- **Phone unavailable or lost** — at the laptop, select **Forget this phone**, then **Disable hosting** if you do not plan to use the app. **Quit** in the tray stops the listener entirely.

## Check real performance

The number marked **Control RTT** measures a message round trip. To include capture, encode, Wi-Fi, decoding and display, turn off Dark screen and choose **Controls → Start response test**. Film your finger and the remote colored rectangle together using a second camera at 240 FPS or higher. Count from first contact to the rectangle changing color. Each 240 FPS video frame represents about 4.17 ms. Repeat in your usual spot, including at least 100 taps for a useful median and 95th percentile. The patch ends after 90 seconds or on disconnect.

Before relying on the setup, try streaming motion for 30 minutes, check the frame rate, disconnect and rejoin after the screen timeout, try the emergency shortcut, and check operation with the router's internet uplink unavailable. Real iPhone performance, physical display behavior and end-to-end latency need confirmation on your devices.

## Removal and renewal

Forget the phone, quit the tray app and close the switch dialog. Select **Uninstall Luma Desk** in Start and choose to remove its firewall rules. Remove the Luma Desk profile from iPhone Settings and remove the saved passkey in your password manager. The installer preserves the Windows identity in `%LOCALAPPDATA%\Luma Desk\data` for upgrades. To renew an expired certificate, quit the app, remove the old iPhone profile, rename the old identity.dat on Windows as a backup, reopen the app and pair afresh. Never distribute your identity file.
