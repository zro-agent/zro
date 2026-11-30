# zro icon

## Files

The zro icon: a ring with a red arc around a dot-matrix core, on a dark rounded square with a faint dot grid.

<img src="zro-256.png" width="128" alt="zro icon" />

| File | Use |
|---|---|
| `zro.svg` | Source. Scales to any size; use it wherever SVG works (web favicon, docs). |
| `zro-16.png` … `zro-1024.png` | Raster sizes: 16/32/48 favicons, 180 Apple touch icon, 192/512 web app manifest, 1024 app stores and icon generators. |
| `zro-org-500.png` | Square corners, 500 px: GitHub organization avatar (GitHub rounds it itself). |
| `favicon.ico` | Windows and legacy browser favicon (multi-size). |
| `zro.icns` | macOS app icon. |

Colours: background `#121213`, ring `#323236`, accent red `#D71921`, grid dots `#1E1E21`.

To regenerate an app's platform icons, feed `zro-1024.png` to its icon tool (for Tauri: `npx tauri icon zro-1024.png`).
