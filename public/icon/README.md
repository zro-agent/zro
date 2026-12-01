# zro icon

## Files

The zro icon: an open silver ring around a dot, on a graphite rounded square.

<img src="zro-512.png" width="128" alt="zro icon" />

| File | Use |
|---|---|
| `zro.svg` | Source. Scales to any size; use it wherever SVG works (web favicon, docs). |
| `zro-180.png` · `zro-192.png` · `zro-512.png` · `zro-1024.png` | 180 Apple touch icon, 192/512 web app manifest, 1024 app stores and icon generators. |
| `zro-org-500.png` | Square corners, 500 px: GitHub organization avatar (GitHub rounds it itself). |
| `favicon.ico` | Windows and legacy browser favicon (16, 32, 48, 256). |
| `zro.icns` | macOS app icon (256, 512, 1024). |

Colours: background `#151516`, silver `#b9b9b4` (the app's accent).

To regenerate an app's platform icons, feed `zro-1024.png` to its icon tool (for Tauri: `npx tauri icon zro-1024.png`).
