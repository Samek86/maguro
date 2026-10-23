<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.png">
    <img src="assets/logo-light.png" width="420" alt="Grids">
  </picture>
</p>

<p align="center">A fast, lightweight multi-pane file manager for Windows.</p>

<p align="center">English | <a href="README.ko.md">한국어</a></p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue" alt="License MIT"></a>
  <img src="https://img.shields.io/badge/Windows-10%2F11%20x64-0078D4" alt="Windows 10/11 x64">
  <img src="https://img.shields.io/badge/-Rust-orange?logo=rust&amp;logoColor=white" alt="Rust">
  <a href="https://github.com/efww/grids"><img src="https://img.shields.io/badge/fork%20of-efww%2Fgrids-6e5494" alt="fork of efww/grids"></a>
</p>

Up to 16 Explorer panes share one window, with a folder tree and favourites on the left and layouts you change with one drag. The whole program is one exe of about 450 KB, and there is nothing to install. Every pane is a real Windows Explorer view, so right-click menus, drag and drop, thumbnails, rename and copy progress all work exactly as they do in Explorer.

[![Grids in motion](docs/demo.gif)](docs/demo.mp4)

▶ [Watch the full launch video with sound](docs/demo.mp4) (35 s)

![Grids, light theme](docs/screenshot-light.png)

## Why Grids

- **Free layouts.** Up to 4 columns and 16 panes. Click for an even grid, drag to set each column, or pick one of six presets.
- **Real Explorer panes.** Right-click menus, drag and drop, thumbnails, rename, and copy progress all work as they do in Explorer.
- **Left panel.** Folder tree on top, favourites tree below, with a divider you can drag. The tree follows the active pane.
- **Explorer pins.** Quick Access pins and Explorer favourite files sit in their own groups. Pin and unpin from the panel.
- **Search on every pane.** The box above each pane filters names or searches subfolders, and uses Everything when it is running.
- **Sessions.** Layout, folders, and each pane's columns are saved. Named sessions open from cards that preview the layout.
- **Tabs and windows.** Window tabs on top, pane tabs under each header, and a single-window mode that stays in one window.
- **Quick look and themes.** F3 previews the focused file. Light and dark can follow Windows. One portable exe, about 450 KB.

## What this fork adds

Samek86/grids compared with upstream [efww/grids](https://github.com/efww/grids):

| | This fork | Upstream efww/grids |
| --- | --- | --- |
| Favourites | Folder-style tree with groups and each item's shell icon. Saved as `favorites_tree`. An older flat list moves into the root. | Star list in the toolbar. |
| Explorer Quick Access | Explorer pins group and Explorer favourite files group. Drop a folder on the pins group, or a file on the files group, to pin it. Right-click to unpin. Not stored in `favorites_tree`. | Not included. |
| Left panel | Folder tree above, favourites below. The divider drags, and the split is saved as `side_split`. | Folder tree. The sidebar edge drags. |
| Search | Quick search in the box above each pane: names in this folder, or subfolders. | Name filter on each pane. |
| Everything | A subfolder search asks Everything when it is running. Settings → General shows status and version, and can start or install it (`use_everything`). | Not included. |
| Windows | Several windows in one process (`Ctrl+N`). Single-window mode (`one_window`, off when the line is missing) keeps one window and opens paths as tabs. | Single instance. Another launch reuses the open window. |
| Tabs | Window tabs along the top. A locked tab shows a lock in place of the close button. Pane tabs under each pane are the upstream feature, ported here (`Ctrl+Alt+T`). | Pane tabs (`Ctrl+T` when that strip is on). |
| Shortcuts | Settings → Shortcuts can rebind any shortcut. The new key works immediately. | Fixed defaults. |
| Settings file | `%APPDATA%\grids\grids.json`, or beside `grids.exe` when `portable.txt` is present. | `grids.ini` next to the exe. |
| Upstream 0.4.0 through 0.6.0 | Ported here, including F3 quick look, pane tabs, and F7. | Shipped in the upstream releases. |

This fork tracks upstream. A pull request to efww/grids is sent only after the change has been tested in this fork.

## Screenshots

| Layout picker | Sessions | Favourites |
| --- | --- | --- |
| ![Layout picker](docs/layout-picker.png) | ![Sessions](docs/sessions.png) | ![Favourites](docs/favourites.png) |

![Grids, dark theme](docs/screenshot-dark.png)

## Install

Build from source (see [Build](#build)), or take the upstream exe from [efww/grids releases](https://github.com/efww/grids/releases). This fork publishes no binary releases yet, and there is no installer. The upstream exe does not include this fork's features.

The exe is not code-signed, so Windows SmartScreen may warn the first time: choose **More info → Run anyway**.

**Requirements**: Windows 10 (1903 or later) or Windows 11, x64.

## Quick start

Essential shortcuts. These are the defaults, and Settings → Shortcuts can change any of them.

| Keys | Action |
| --- | --- |
| Ctrl+T | New window tab |
| Ctrl+W | Close the tab (a locked tab stays) |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous window tab |
| Ctrl+Page Down / Ctrl+Page Up | Next / previous pane |
| Alt+← / Alt+→ / Alt+↑ | Back / forward / parent folder |
| Ctrl+L, Alt+D, F4 | Address bar |
| Ctrl+F | Search this folder |
| F3 | Quick look |
| F7 | New folder |
| Ctrl+S | Save the current session |
| Ctrl+B | Favourites |
| Ctrl+, | Settings |

F2, Del, Ctrl+C / X / V, and F5 work as in Explorer. The full list, including address-bar crumbs and search syntax, is in [Keyboard shortcuts](docs/shortcuts.md).

## Documentation

- [Features](docs/features.md): layouts, search, favourites, preview, tabs, sessions, settings
- [Keyboard shortcuts](docs/shortcuts.md): every default key

## Build

Needs the Rust GNU toolchain (`x86_64-pc-windows-gnu`) and MSYS2's MinGW tools (`windres`, `dlltool`, `as` in `C:\msys64\mingw64\bin`).

```
build.cmd
```

This builds `target\release\grids.exe` and copies it to `build\grids.exe`. `icon.py` redraws the app icon (`app.ico`).

## Credits

Inspired by [Q-Dir](https://www.softwareok.com/?seite=Freeware/Q-Dir). Grids is an independent project, not affiliated with Q-Dir or its author.

Forked from [efww/grids](https://github.com/efww/grids).

## License

[MIT](LICENSE)
