# Security and privacy

Use this early build only on a trusted Private home network. People who can control the paired phone can operate your unlocked Windows desktop as you. Keep the laptop physically secure. Local input remains possible, and the dark overlay is a convenience feature.

## How access works

- The host stores its network selection and installation identity in the current user's Local AppData, protected by Windows DPAPI. The tray opens a dashboard on 127.0.0.1 with a random capability. The switch queries the process and listener state without reading pairing data.
- During setup, a ten-minute HTTP link serves the public root certificate. HTTP alone cannot establish its authenticity. Verify the full SHA-256 fingerprint on the laptop before granting iOS device-wide trust. The root key is discarded after issuing the server certificate. Never ignore a browser certificate warning.
- The separate HTTPS pairing link is private. Approve the new browser at the laptop only when the displayed codes match. Future sessions require both the paired browser's stored random value and a passkey assertion. Your passkey provider may sync credentials separately.
- The selected Private interface serves the phone. The Windows firewall helper restricts its rules to the installed program on Private local subnets. Direct media and input use WebRTC on the LAN. Do not set up router port forwarding.
- A session can control the ordinary desktop and request clipboard text, system audio and power actions. The agent runs at user privilege. Keep the emergency shortcut available. If an unexpected connection appears, stop hosting, reopen settings on a trusted network and forget the phone. Remove the iPhone certificate profile and saved passkey when retiring the installation.

## Reporting

Keep pairing links, QR codes, local dashboard URLs with fragments, browser storage, identity files, passkeys, network captures and personal desktop images out of public issues. Include only the app version, general platform, a sanitized description and the result you expected.

For a sensitive issue, use the repository's private vulnerability reporting option when available. If it is unavailable, ask the maintainer for a private contact route without disclosing details. This project has not undergone an independent security audit.
