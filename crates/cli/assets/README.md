# Existing mpv application identity

The purple mpv artwork is reused without modification to identify the actual
mpv playback engine in Neon. This matches the existing Windows player resource,
Start-menu icon, and Linux `Icon=mpv` launcher. Neon is a separate project built
around mpv; the icon does not imply endorsement by the upstream project.

Source: [mpv v0.42.0, commit b0841e8c4d156b8403dc1876c4cbd9011eb583f3](https://github.com/mpv-player/mpv/tree/b0841e8c4d156b8403dc1876c4cbd9011eb583f3/etc).
Upstream: https://mpv.io/ · [upstream copyright and licensing](https://github.com/mpv-player/mpv/blob/b0841e8c4d156b8403dc1876c4cbd9011eb583f3/Copyright).
The upstream project distributes the artwork alongside mpv under its GPLv2-or-later
distribution; Neon is GPLv3. The original SVG and unmodified PNG/ICO/ICNS are included.
The RGBA is simply the decoded 64×64 PNG (no image changes).

- `mpv-icon.ico`: upstream `etc/mpv-icon.ico`
- `mpv-icon.icns`: upstream `TOOLS/osxbundle/mpv.app/Contents/Resources/icon.icns`
- `mpv-icon-64.png`: upstream `etc/mpv-icon-8bit-64x64.png`
- `mpv-gradient.svg`: upstream source SVG
- `mpv-icon-64.rgba`: RGBA bytes (row-major) decoded from the PNG

The manager build converts the ICO container to the native RT_ICON and
RT_GROUP_ICON resources that link.exe accepts; no image is redrawn.


SHA-256 of source and decoded assets:

| File | SHA-256 |
|---|---|
| mpv-gradient.svg | `bf6082c81dcc8b8c6351326b53530f461258af9ca71c4642372654eba29c598f` |
| mpv-icon-64.png | `37776bc73a93f8ea6221edefbffbab326d3ae8cf19d3f1d2845028af9baec0f4` |
| mpv-icon-64.rgba | `9b4e3d54c8a454d44cbad1f2807c81023c0fbc57efd3a6ba885fafe2846ac0d5` |
| mpv-icon.ico | `c42ee25aeddb88e741cf94fb12867f61edd012cd82ef346e43c5f01c27898434` |
| mpv-icon.icns | `044d61e5008b516d17342a000eb171cb9a023ee4baafd8848d201e63eb155589` |

The fixed RGBA avoids adding an image decoder dependency to the manager. It can
be regenerated with Pillow: `Image.open("mpv-icon-64.png").convert("RGBA").tobytes()`.
The native icon container files are needed independently by Windows and macOS.

The About view uses the unmodified 256×256 RGBA layer decoded from the already included upstream ICO for sharp rendering at high DPI.

- `mpv-icon-256.rgba` SHA-256: `a130048a6be9f7c5e630302529d02f6ef034a73bdb010feb293d8397cedbae3c`
- Reproduce: `Image.open("mpv-icon.ico").ico.getimage((256, 256)).convert("RGBA").tobytes()`
