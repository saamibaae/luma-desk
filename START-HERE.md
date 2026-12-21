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

Switching apps, locking the phone or leaving the tab ends the stream. When you come back, tap the connection button and verify your passkey again. If Chrome closed, reopen the bookmark in the same regular profile. This replaces any previous session and starts with audio on **Laptop**. You can leave the laptop browser closed.

| To do this | Use this control |
|---|---|
| Tap or scroll by touch | In **Touch**, tap an item or swipe with one finger on the desktop picture. Windows receives a touch contact. The app decides how scrolling, momentum and long presses work. |
| Use the mouse | Tap **Touch** to switch to **Pad**. Swipe to move the pointer, tap to click and hold to right-click. Tap **Pad** to return to **Touch**. |
| Scroll with two fingers | Move both fingers together at any zoom. **Touch** targets the area between your fingers. **Pad** scrolls at the mouse pointer. Use this for apps that ignore touch. |
| Drag with the mouse | Choose **Drag** and swipe once. Lift to release. |
| Inspect small text | Pinch around the spot you want to enlarge. Tap **Pan** and move the view with one finger. Tap **Pan** again to resume control or **Fit** to restore the full desktop. |
| Type or send shortcuts | Open **Keys**. Tap a modifier and the next key, or use a physical keyboard. Some system shortcuts stay on iOS. |
| Choose where sound plays | Under **Controls → Audio output**, choose **Laptop**, **Phone** or **Both**. See [audio timing](#audio-timing) for automatic sync setup and alternatives. |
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

Every session starts on **Laptop** with audio capture off. **Phone** sends Windows sound to your phone and temporarily mutes the laptop. When you leave Phone, Luma Desk restores the mute setting unless you changed the volume or mute yourself. Some drivers also silence captured audio when muted. If that happens, try **Both**.

### Automatic playback on both devices

1. For automatic sync, download the standard Windows [VB-Audio VB-CABLE](https://vb-audio.com/Cable/) package. This optional driver is [separately licensed donationware](https://vb-audio.com/Services/licensing.htm). Luma Desk does not include or install it. Extract it, run its setup as administrator and restart Windows once as the vendor instructs.
2. In **Windows Settings → System → Sound**, select your usual physical speakers as the default output. Use stereo at 48 kHz on the speakers and cable when available. Leave the player’s output set to **Default** in Volume mixer.
3. On the phone choose **Controls → Audio output → Both**. You can keep the laptop dashboard closed. Luma Desk measures the clock difference and corrects drift automatically. No slider adjustment is needed.

Luma Desk temporarily routes Windows’ default media and console output to **CABLE Input**. It buffers that sound and plays it on the original speakers and the phone. Apps pinned to another device can bypass sync. Both outputs can trail the picture by roughly 100 ms plus hardware latency. Bluetooth can add an uneven delay, so an exact match is not guaranteed.

Choose **Laptop** or end the session to restore normal playback. Selecting a different Windows output also ends sync and keeps your choice. After a power loss or crash, check mute and reselect your usual speakers in Windows Sound if the cable is still selected.

### If automatic sync is unavailable

Tap **Play both without sync** to keep normal laptop playback and stream audio to the phone. The phone may sound slightly later. For a YouTube video in desktop Chrome, you can optionally adjust that tab’s timing manually.

1. Choose **Sync a Chrome tab** on the phone. This pauses system audio streaming and opens a two-minute window to select the tab.
2. Open **Luma Desk Switch → Open settings** on the laptop. Click **Share tab audio** in desktop Chrome. Select your YouTube tab with audio enabled. The Chrome picker requests video too. Luma Desk disables that tab video track and continues its existing desktop stream separately.
3. Keep the dashboard open for manual tab sync. Raise **Laptop delay** if you hear the phone second, or lower it if you hear the laptop second. The phone remembers this setting.
4. Choose **Stop tab sync**, stop sharing in Chrome or close the dashboard to return to **Laptop**. Other apps keep playing locally.

## If something does not work

- **Last frame frozen after switching apps** — reload the page once in the paired Chrome profile, then connect again. Keep your site data and passkey. Clearing them can require another pairing at the laptop.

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
