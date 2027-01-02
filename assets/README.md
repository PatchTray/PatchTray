# Logo, banner and pictures

| File | What it is |
| --- | --- |
| `patchtray-mark.svg` | The PatchTray logo. It has its own dark background, so it works on light and dark pages. |
| `repository-banner-3200x1120.png` | The banner at the top of the main [README](../README.md) |
| `repository-banner.html` | The page the banner is made from |
| `app-icon.ico`, `app-icon-128.png` | The icon of the program and the installer, and the one in the system tray |
| `fonts/` | Geist and Geist Mono, the fonts of the app and the banner, with [their license](fonts/Geist-LICENSE.txt) |

To draw the banner again after a change, run this in PowerShell at the top of the repository:

```powershell
& "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe" --headless=new --hide-scrollbars `
  --user-data-dir="$env:TEMP\patchtray-banner" --window-size=3200,1120 `
  --screenshot="$PWD\assets\repository-banner-3200x1120.png" "$PWD\assets\repository-banner.html"
```

## Using them

© 2026 CyR1en. The [license of the code](../LICENSE) does not cover the logo, the banner and the pictures.

You are welcome to use the logo, the banner and the pictures, unchanged, in reviews, tutorials, videos, posts and links that describe PatchTray accurately.

Please don't use them to suggest that PatchTray supports you or works with you, or to make something else look like PatchTray.

For anything else, ask through [PatchTray support](https://patchtray.io/support).
