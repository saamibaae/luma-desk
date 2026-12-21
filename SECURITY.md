# Security and privacy

Use this early build only on a trusted Private home network. People who can control the paired phone can operate your unlocked Windows desktop as you. Keep the laptop physically secure. Local input remains possible, and the dark overlay is a convenience feature.

## How access works

- The host stores its network selection and installation identity in the current user's Local AppData, protected by Windows DPAPI. The tray opens a dashboard on 127.0.0.1 with a random capability. The switch queries the process and listener state without reading pairing data.
- During setup, a ten-minute HTTP link serves the public root certificate. HTTP alone cannot establish its authenticity. Verify the full SHA-256 fingerprint on the laptop before granting iOS device-wide trust. The root key is discarded after issuing the server certificate. Never ignore a browser certificate warning.
- The separate HTTPS pairing link is private. Approve the new browser at the laptop only when the displayed codes match. Future sessions require both the paired browser's stored random value and a passkey assertion. Your passkey provider may sync credentials separately.
- The selected Private interface serves the phone. The Windows firewall helper restricts its rules to the installed program on Private local subnets. Direct media and input use WebRTC on the LAN. Do not set up router port forwarding.
- A session can control the ordinary desktop and request clipboard text, system audio and power actions. The agent runs at user privilege. Keep the emergency shortcut available. If an unexpected connection appears, stop hosting, reopen settings on a trusted network and forget the phone. Remove the iPhone certificate profile and saved passkey when retiring the installation.

## What if somebody knows the URL?

The bookmark contains no session credential. A reachable unpaired browser may see the pairing page. It cannot use the bookmark to join an existing video session. The phone needs its local browser binding and a fresh WebAuthn assertion with user verification. The host issues a single-use, peer-bound signaling grant valid for 25 seconds. Only one session can be active. The private dashboard link, pairing QR codes, browser storage and an unlocked paired phone deserve separate protection.

A fresh verified connection from the paired browser replaces a previous stream if its disconnect message never arrived. The previous worker releases control and closes before the replacement starts. Returning to the page alone cannot resume streaming. If two tabs in the paired browser connect, the latest verified connection takes control.

Travel access requires a pre-existing pairing. It binds one additional selected Private network temporarily, suspending the normal home listener. The certificate download listener stays off. The dashboard cannot approve a new pairing while traveling. The host checks the selected network, IPv4 address, prefix and expiry. Travel mode ends on a detected change, address removal, manual stop or restart. Ownership of the network remains the user's responsibility.

A controlled network is still important. Nearby devices may see discovery traffic, send requests or try to interrupt availability. The local machine and phone must be trustworthy. Anyone physically at an unlocked laptop can use it. If you lose your phone, stop hosting immediately, return to home mode and use **Forget this phone**. Do not depend on the dark overlay for physical security.

## Audio routing

Each session starts on **Laptop** with audio capture off. **Phone** and **Play both without sync** capture the default Windows playback mix. Phone requests a temporary mute. System audio can include notifications and sound from other apps, even when you stream a single window.

**Both** lets the paired session temporarily change the default Windows console and multimedia playback device to **CABLE Input**. Luma Desk captures that virtual output, sends stereo PCM over the encrypted WebRTC data channel and plays a buffered copy on the previous physical speakers. It does not open the microphone or change the communications device selection. The [separate VB-CABLE driver](https://vb-audio.com/Cable/) requires administrator installation. See [audio setup](START-HERE.md#audio-timing).

The routing helper watches the worker’s control pipe. When the pipe closes, including on worker exit, the helper tries to restore each output role still assigned to the cable. A user-selected output takes priority and ends sync. Windows routing uses an undocumented desktop interface, so compatibility can change. If power loss or a crash interrupts restoration, reselect your speakers in **Windows Settings → System → Sound** and check mute.

Only **manual Chrome tab sync** uses the laptop dashboard. It stops Windows audio capture and opens a temporary loopback listener with an exact origin check and separate random values for both ends. An unused invitation expires after two minutes. Chrome requires tab selection. The dashboard disables that tab’s video track and sends only the chosen audio through the paired session. The separate desktop stream continues. Stopping tab audio returns to Laptop. Keep the dashboard, its status response and the tab invitation private.

## Reporting

Keep pairing links, QR codes, local dashboard URLs with fragments, browser storage, identity files, passkeys, network captures and personal desktop images out of public issues. Include only the app version, general platform, a sanitized description and the result you expected.

For a sensitive issue, use the repository's private vulnerability reporting option when available. If it is unavailable, ask the maintainer for a private contact route without disclosing details. This project has not undergone an independent security audit.
