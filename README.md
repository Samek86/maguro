<p align="center">
  <img alt="Maguro" src="assets/maguro-icon.svg" width="96">
</p>

<h1 align="center">Maguro</h1>

<p align="center">A fast multi-pane file manager for Windows.<br>Real Explorer panes, side by side.</p>

<p align="center">
  <a href="https://github.com/Samek86/maguro/releases/latest"><img alt="Download for Windows" src="https://img.shields.io/badge/Download-for%20Windows-0078D6?style=for-the-badge&logo=windows&logoColor=white"></a>
</p>

> **Maguro is a fork of [efww/grids](https://github.com/efww/grids) by efww.** It has its own exe (`maguro.exe`), window class, settings folder, and hotkey (Win+Shift+E).

<p align="center">
  <a href="https://github.com/Samek86/maguro"><img alt="Platform: Windows" src="https://img.shields.io/badge/platform-Windows-0078D4?logo=windows&logoColor=white"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue"></a>
  <a href="https://github.com/Samek86/maguro"><img alt="Language: Rust" src="https://img.shields.io/badge/language-Rust-000000?logo=rust&logoColor=white"></a>
  <a href="https://github.com/Samek86/maguro/releases/latest"><img alt="Release 0.3.6" src="https://img.shields.io/badge/release-0.3.6-0A9BD6"></a>
</p>

<p align="center">
  English | <a href="README.ja.md">日本語</a> | <a href="README.ko.md">한국어</a>
</p>

<br>

<p align="center">
  <a href="https://samek86.github.io/maguro/help/en/"><img alt="Open the online help" src="https://img.shields.io/badge/Open%20the%20online%20help-0A9BD6?style=for-the-badge&logo=bookstack&logoColor=white"></a>
  <br><sub>The full guide and every shortcut are in the online help.</sub>
</p>

<br>

<p align="center">
  <a href="https://samek86.github.io/maguro/images-v11/demo/demo-en.mp4"><img src="docs/images-v11/demo/demo-en.gif" width="360" alt="Maguro in motion"></a>
</p>

<p align="center">▶ <a href="https://samek86.github.io/maguro/images-v11/demo/demo-en.mp4">Watch the full video</a> (70 s)</p>

<br>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images-v11/en/hero_dark.png">
    <img alt="Maguro, light theme, two panes" src="docs/images-v11/en/hero_light.png">
  </picture>
</p>

Each pane is a real Windows Explorer view. The right-click menu, drag and drop, thumbnails, and the Windows copy dialog are the ones you already know. A new install opens on **one pane**. Grow the grid when the job needs more room — up to 4×4, sixteen panes.

Copy and move go through **IFileOperation**, so you get the Windows progress window, undo, and the usual conflict prompts. Network transfers can switch to robocopy when you want them to.

## Use Maguro as your default folder app (recommended)

Turn this on, and double-clicking a folder or a drive opens it in Maguro. You don’t have to start Maguro first.

This option is **off by default**. You turn it on yourself: **Settings → General → Use as default folder app**, or the gear menu → **Behavior**.

**Settings → About → Uninstall** removes Maguro. It asks first, and the default button is No. No leaves everything in place. Yes turns off **Use as default folder app**, deletes the settings folder `%APPDATA%\Maguro` (when `portable.txt` is next to the exe, only the files Maguro keeps in that folder), deletes `maguro.exe`, and closes Maguro.

If you remove the program by hand, turn this switch off first, then delete it.

1. Open **Settings → General**, or the gear menu → **Behavior**, and turn off **Use as default folder app**.
2. Check that a folder opens in File Explorer.
3. Delete Maguro.

If Maguro was already deleted and folders no longer open, download and run Maguro again, turn the switch off, then delete it.

How the option works — the registry keys it writes, and how turning it off restores the previous default — is under [Default folder app](#default-folder-app) in Settings.

## Features

### 1. Layout gallery — every preset

Start with one pane, then pick any built-in grid (up to 4×4). Drag boundaries to resize. Named sessions remember layout, folders, columns, and colour labels; opening a session adds a window tab beside the current one.

<p align="center"><img width="760" alt="Multi-pane layout" src="docs/images-v11/en/layout.png"></p>

<table>
<tr>
<td><img alt="1 pane" src="docs/images-v11/common/layout_1.png"></td>
<td><img alt="2 horizontal" src="docs/images-v11/common/layout_2h.png"></td>
<td><img alt="2 vertical" src="docs/images-v11/common/layout_2v.png"></td>
</tr>
<tr>
<td><img alt="3 panes" src="docs/images-v11/common/layout_3.png"></td>
<td><img alt="3 stack" src="docs/images-v11/common/layout_3_stack.png"></td>
<td><img alt="3 columns" src="docs/images-v11/common/layout_3col.png"></td>
</tr>
<tr>
<td><img alt="4 panes" src="docs/images-v11/common/layout_4.png"></td>
<td><img alt="4 tall" src="docs/images-v11/common/layout_4_tall.png"></td>
<td><img alt="5 panes" src="docs/images-v11/common/layout_5.png"></td>
</tr>
<tr>
<td><img alt="1+1+2 preset" src="docs/images-v11/common/layout_preset_112.png"></td>
<td><img alt="3+1 preset" src="docs/images-v11/common/layout_preset_31.png"></td>
<td></td>
</tr>
</table>

### 2. Window tabs and nested pane tabs

Chrome-style tabs across the window, plus tabs inside each pane. With one folder, the pane-tab strip stays hidden and the New pane tab button sits to the right of Up. With two or more folders, the strip is shown and its + adds a tab. A tab is named after its active folder (full path in the tooltip). Duplicate a tab, move it to a new window, or save it as a session.

<p align="center"><img width="760" alt="Window and pane tabs" src="docs/images-v11/en/tabs.png"></p>

### 3. Vertical window tabs

The main-window tab list can be shown as a vertical strip to the right of the favourites panel (Settings → Appearance → Vertical tabs, or the gear menu → View → Vertical tabs; off by default). Drag the strip's right edge to change its width. Double-click the edge to reset it. The width is remembered.

<p align="center"><img width="760" alt="Vertical window tabs" src="docs/images-v11/en/vertical_tabs.png"></p>


### 4. Customizable toolbar

The command toolbar shows icons only — no text labels. When window tabs sit on the top row, the commands are in a vertical column beside the panes. Turn on vertical window tabs and the same commands move to a horizontal bar. The pack has about 99 bundled icons. If the window is too narrow or too short to show every button, the rest move into a **More** overflow menu.

A new install, or **Use Default Set** in the editor, starts with New folder, New text file, Delete, Paste, Rename, View, Properties, and Mark as important, then a separator, Show hidden files, Duplicate pane to the right, Duplicate pane below, Close pane, and Open Terminal. A toolbar you have already saved stays as it is.

<p align="center"><img width="140" alt="Vertical command toolbar" src="docs/images-v12/en/toolbar_vertical.png"></p>
<p align="center"><img width="706" alt="Horizontal command toolbar" src="docs/images-v12/en/toolbar_horizontal.png"></p>

### 5. Toolbar editor

Open the editor from the pencil button at the bottom of the vertical command column, or the matching control on the horizontal bar. Drag commands onto the bar, rearrange them, and pick from the palette underneath. You can add an Open target for a specific folder or file; those targets replace the generic Open item. The editor opens wide and short, and it can be resized. At its smallest size the footer stays on screen and the palette scrolls. A long name on a palette card is one line and ends in an ellipsis; the tooltip shows the full name.

<p align="center"><img width="560" alt="Toolbar editor" src="docs/images-v11/en/toolbar_editor.png"></p>

### 6. Pin, lock, and colour tabs

Double-click or right-click a tab → Rename to pin your own name. Lock a tab so it cannot be closed by accident. Pick a tab colour so related work stands out at a glance. The selected coloured tab shows a colour stripe on its left; other coloured tabs show a light tint.

### 7. Drag a pane to move it — Ctrl+drag to copy

Drag a pane by its number badge or its header. Drop in the centre of another pane to swap the two. Drop on an edge to split that pane. Hold **Ctrl** while dragging to copy the current pane tab: an edge splits the target and leaves this pane in place, and the centre adds a pane tab in that cell.

<p align="center">
  <img width="360" alt="Before pane drag" src="docs/images-v11/common/panedrag_before.png">
  <img width="360" alt="After pane swap" src="docs/images-v11/common/panedrag_after.png">
</p>
<p align="center"><img width="560" alt="Ctrl+drag duplicates a pane" src="docs/images-v11/common/panedrag_dup.png"></p>

### 8. Per-pane colours

Give each pane its own accent so you always know which side is source and which is destination — useful in a busy multi-pane layout.

<p align="center"><img width="760" alt="Per-pane colours" src="docs/images-v11/en/pane_colors.png"></p>

### 9. Built for speed

Cold start measured at **607 ms** on this portable demo build. Paste and drag to or from a network folder can use robocopy (Settings → File operations; off by default). Right-click → Fast paste always uses it, with Maguro's own progress and overwrite / skip / cancel.

**Pane search via Everything.** Ctrl+F filters as you type; tick Subfolders and Maguro asks [voidtools Everything](https://www.voidtools.com/) for instant results (or walks the disk if Everything is not running).

<p align="center"><img width="760" alt="Everything-powered pane search" src="docs/images-v11/en/search.png"></p>

### 10. Favourites — folders and files, in groups

The sidebar is split evenly: favourites on top, folder tree below. Favourites hold Explorer Quick-access pins plus your own groups (nest folders and files, drag to reorder). Ctrl+B opens the quick favourites list. Drop files or folders onto the panel to pin them.

<p align="center"><img width="760" alt="Favourites with groups of folders and files" src="docs/images-v11/en/favorites.png"></p>

### 11. Quick preview

F3 opens Quick look. Space does the same when Preview with Space is on (the default). A space typed within a second of typing a name, or during IME composition, stays part of the name.

Double-click or Enter on a 7z, tar, tar.gz, tar.xz, tar.bz2, or ISO file opens it as a read-only folder in the same pane (Settings → General → Open archives as folders). An encrypted 7z asks for its password, which stays in memory only for that open. Copy, drag, and Open use the real extracted files. Zip files stay with Explorer. Right-click an ISO, IMG, VHD, or VHDX for Mount and open. VHD and VHDX ask Windows for administrator permission when the mount needs it; cancelling that prompt stops the mount. An image with no volume shows a message instead of waiting. Unmount appears while that image is attached, and a mounted virtual drive offers Eject / unmount.

Quick look and the preview pane (Alt+P) show the same files. Pictures include JPEG, PNG, GIF, BMP, TIFF, WebP, ICO, DDS and camera RAW. HEIC, HEIF and AVIF use Windows Imaging Component and need the matching Windows codec. SVG is drawn as an image. The same views show PDF, Markdown, text and code, CSV and TSV, xlsx as a table, RTF, OpenDocument, EPUB, mail (.eml and .msg, with headers, the attachment names and the body), shortcut cards (.lnk and .url), archive listings (zip, tar, gzip and Cabinet), and HWP/HWPX/HWPT. Text encoding is detected from the bytes. Office files Maguro reads, such as docx and pptx, are drawn by Maguro. HTML and other types use a registered Windows preview handler. Video and audio play with Windows Media Foundation.

Ctrl+=, Ctrl+- and Ctrl+0 zoom, and so does Ctrl+mouse wheel (10–800%). The level stays while you move between files. Drag pans a picture and selects text, and the wheel scrolls; Ctrl+A selects all; Ctrl+C copies. In Quick look, ←/→ step through files, Enter opens the file, and Esc, Space or F3 closes the window. **F2** renames and **Del** deletes the file on screen. K pauses or resumes playback, and J and L seek by 5 seconds. In the preview pane, Space pauses or resumes.

<p align="center">
  <img width="480" alt="Preview in a pane" src="docs/images-v11/en/preview.png">
  <img width="240" alt="Quick look" src="docs/images-v11/en/preview_peek.png">
</p>

### 12. Configurable context menu

Settings → Right-click menu items can hide Windows' own commands (the Windows commands group) as well as each Maguro command (the Maguro commands group). Both start on. Hiding a command only affects Maguro's menu, not Explorer. Properties always stays at the bottom, with Maguro's items just above it.

<p align="center"><img width="560" alt="Configurable context menu settings" src="docs/images-v11/en/settings_ctxmenu.png"></p>

### 13. Batch rename with live name preview

Select files, press Ctrl+Shift+R. Find / replace, numbering, extensions, and presets update a live preview of every new name before you commit.

<p align="center"><img width="560" alt="Batch rename with name preview" src="docs/images-v11/en/rename.png"></p>

### 14. Server connections

Right-click the favourites panel (or a group) → **Add server connection…**. SMB and WebDAV open as normal Windows folders. SFTP and FTP are mounted with rclone and WinFsp, then browse like any other folder — including preview, the context menu, and fast copy. Passwords stay in Windows Credential Manager and are never written to `maguro.json`.

<p align="center"><img width="420" alt="Server connection dialog with filled fields" src="docs/images-v11/en/servers.png"></p>


### 15. Excel read-only open & tidy to A1 · 100%

Right-click an `.xls`, `.xlsx`, `.xlsm`, or `.csv` → **Open read-only** to open Excel without locking the file for others. **Tidy to A1 · 100%** is only for `.xlsx` and `.xlsm`. It can move the selection to A1, set zoom to 100%, select the first sheet, and keep a `.bak.xlsx` backup. Each of those four options is remembered for the rest of the session.

<p align="center"><img width="420" alt="Tidy Excel workbooks to A1 and 100% zoom" src="docs/images-v11/en/feature_excel_readonly_tidy.png"></p>

### 16. File basket

Ctrl+Shift+B opens a small always-on-top basket. Drop files into it (or Ctrl+Alt+B for the active selection); copy or move them later into any pane. Paths stay in `maguro.json`, not in session files. Missing originals stay listed until you remove them.

<p align="center"><img width="420" alt="File basket with compact Settings-style rows" src="docs/images-v11/en/feature_basket.png"></p>

### 17. Folder watch

Ctrl+Shift+W opens folder watch. Add folders, the active pane, or **individual files**. Rows use the same tick checkbox as Settings. Maguro notifies you when something changes, but only while Maguro is running. A watched file that disappears shows as missing until you delete the row.

<p align="center"><img width="560" alt="Folder watch with a folder and a file row" src="docs/images-v11/en/feature_folder_watch.png"></p>

### 18. Open clipboard path (Alt+Z)

With Maguro running, **Alt+Z** opens the clipboard path even when another app is in front. A folder opens in a new tab and Maguro comes to the front. A file opens with its default app.

<p align="center"><img width="760" alt="Clipboard path opened as a new tab" src="docs/images-v11/en/feature_win_shift_v.png"></p>

### 19. Tab list

**Ctrl+Shift+L**, the list button at the right end of the tab row, or **Tab list…** on the tab menu shows every tab's layout, panes, and folders. Filter by name, jump with Enter or a double-click, and rename with F2. Each tab starts as one summary row with the representative folder and a `+N` for the rest; **Right** expands, **Left** collapses. The current tab starts open. A filter expands only the tabs that match.

<p align="center"><img width="560" alt="Tab list of each tab's layout, panes, and folders" src="docs/images-v11/en/tab_list.png"></p>

### 20. Workspaces

Up to nine named layouts. **Ctrl+Alt+1…9** loads a slot; **Ctrl+Alt+Shift+1…9** saves the current tabs, panes, and folders into that slot. Gear menu → **Workspaces** can save, load, rename, or clear. Slots live in `maguro.json`.

<p align="center"><img width="480" alt="Gear menu → Workspaces" src="docs/images-v11/en/workspaces.png"></p>

### 21. Dialog Jump

While another app's Open or Save dialog is in front, **Ctrl+Alt+G** lists folders already open in Maguro and jumps the dialog to the one you pick. Virtual folders are skipped. The chord is registered only while such a dialog is front.

<p align="center"><img width="420" alt="Dialog Jump picking a Maguro folder" src="docs/images-v11/en/dialog_jump.png"></p>

### 22. Important marks

Right-click a file or folder → **Mark as important**, or press **Ctrl+Alt+S**. The same command is **Remove important mark** when the selection is already marked. If several items are selected and any of them is unmarked, Maguro marks the selection; if every one is already marked, it clears them. **Show important-mark stars** (on by default) draws or hides a small gold star on marked files and folders in the folder pane. Hiding the stars keeps the marks. The status bar shows how many are in the open folder, such as **2 important**. Maguro draws the star itself. It is not a shell icon overlay, and nothing is written to the registry. A marked folder does not mark the files inside it.

<p align="center"><img width="526" alt="Gold stars on marked files and a folder" src="docs/images-v12/en/feature_marks.png"></p>

The mark follows a rename, a move, and the Recycle Bin, including a restore while Maguro is running. A copy is not marked. A mark whose file cannot be found becomes missing and is dropped after 180 days, or sooner from the list. Gear menu → **Important list** (**Ctrl+Shift+I**) can search, open the folder, remove a mark, clean up missing items, and export or import marks. Settings export, import, and reset leave marks alone. Marks live in `marks.json` next to settings (`%APPDATA%\Maguro\marks.json`, or beside the exe when `portable.txt` is present), separate from `maguro.json`. The first save of each day copies the previous file to `marks.json.bak`. If `marks.json` cannot be read, Maguro leaves it unchanged and the list window says why and shows the path.

<p align="center"><img width="640" alt="Important list with search, states, and export" src="docs/images-v11/common/feature_marks_list.png"></p>

### 23. Disk usage

Gear menu → **Disk usage**, the pane-header menu, or **Show disk usage** on a folder or drive opens one window for that folder. The scan runs off the UI thread and fills the window while it runs. The treemap is a dense per-extension mosaic of every file, with sub-pixel leftovers in the dominant extension colour, plus a folder tree and an extension legend. Double-click a folder to zoom in; the window title and the path at the top follow that folder. Double-click a file to open it with its usual app. Esc closes the window and stops the scan. Refresh or F5 rescans the same folder and keeps the current view when that folder still exists.

### Themes & accent

Light and dark that follow Windows, six accent swatches per theme or a custom colour (default cerulean `#0A9BD6`), and a settings window in English, 日本語, and 한국어.

<table>
<tr>
<td><img alt="Settings" src="docs/images-v11/en/settings.png"></td>
</tr>
<tr>
<td><img alt="Dark theme" src="docs/images-v11/en/hero_dark.png"></td>
</tr>
</table>

📦 **A small single exe.** Nothing to install. Maguro’s own full-bleed tile is what Explorer shows as the file icon.

## Install

Download the latest `maguro.exe` from [Releases](https://github.com/Samek86/maguro/releases/latest). Put it in any folder and run it. Releases ship that raw exe and a `maguro.exe.sha256` checksum, not a zip.

The exe is not code-signed, so Windows SmartScreen may warn the first time. Choose **More info → Run anyway**.

**Requirements:** Windows 10 (1903 or later) or Windows 11, x64. SFTP/FTP also need [rclone](https://rclone.org/) and [WinFsp](https://winfsp.dev/) (Maguro can install them when you add a connection).

Settings live in `%APPDATA%\Maguro\maguro.json`. Put a file named `portable.txt` next to `maguro.exe` to keep `maguro.json` beside the exe instead. Named sessions stay `.maguro` files in `maguro-sessions` next to the settings file (`%APPDATA%\Maguro\maguro-sessions`, or beside the exe when `portable.txt` is present).

To build from source, see [CONTRIBUTING.md](CONTRIBUTING.md).

**Settings → About → Uninstall** removes Maguro: it turns off the default folder app, deletes the settings folder and `maguro.exe`, and closes. The manual steps are under [Use Maguro as your default folder app (recommended)](#use-maguro-as-your-default-folder-app-recommended).

## Keyboard shortcuts

Defaults. A chord that appears under Settings → Shortcuts can be changed there. The online help lists every chord. Explorer keys such as F2, Del, Ctrl+C, Ctrl+V, and F5 stay as they are. Esc and Space close Quick look; they are not separate shortcut rows.

| Group | Keys | Action |
| --- | --- | --- |
| **Tabs** | Ctrl+T | New tab |
|  | Ctrl+W | Close tab |
|  | Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
|  | Ctrl+Shift+T | Reopen closed tab |
|  | Ctrl+Shift+L | Tab list |
| **Panes** | Ctrl+1…9 | Focus pane 1–9 |
|  | Ctrl+PageDown / Ctrl+PageUp | Next / previous pane |
| **Preview** | F3 | Quick look. Space also opens it when Preview with Space is on (the default) |
|  | Esc / Space / F3 | Close Quick look |
|  | Alt+P | Show or hide the preview pane |
|  | Ctrl+= / Ctrl+- / Ctrl+0 | Zoom in Quick look or the preview pane. Ctrl+mouse wheel does the same |
|  | K / J / L | Pause or resume, seek back, or seek forward by 5 seconds |
|  | Space | Pause or resume in the preview pane. In Quick look, Space closes the window |
| **File** | Ctrl+Shift+C | Copy full path |
|  | Ctrl+Shift+B | File basket |
|  | Ctrl+Alt+B | Add selection to basket |
|  | Ctrl+Shift+W | Folder watch |
|  | Ctrl+Alt+S | Mark as important, or remove the mark |
|  | Ctrl+Shift+I | Important list |
|  | Alt+Z | Open a clipboard folder as a new tab and bring Maguro forward, or a file with its default app |
|  | Ctrl+Shift+R | Batch rename |
|  | Ctrl+Alt+R | Recent files (Windows Recent, newest first) |
|  | Ctrl+Enter | Show the selected recent file in its folder |
|  | Num+ or Ctrl+Shift+A / Num− / Num* | Select / deselect / invert by pattern |
|  | Ctrl+Alt+N | New text file |
|  | Ctrl+Shift+N | New folder |
|  | F7 | New folder in this pane (Explorer’s own command) |
|  | Ctrl+Alt+C | Compare the two panes in WinMerge |
|  | F2, Del, Ctrl+C / V, F5 | Same as Explorer. F5 reloads the active pane; a failed network folder is tried again |
| **Other** | Ctrl+B | Quick favourites list |
|  | Ctrl+S | Save this tab |
|  | Ctrl+, | Settings |
|  | F1 / Ctrl+/ | Online help / shortcut list |
|  | Ctrl+N | New window |
|  | Ctrl+Alt+1…9 | Load workspace |
|  | Ctrl+Alt+Shift+1…9 | Save workspace |
|  | Ctrl+Alt+G | Jump to a Maguro folder in another app's Open or Save dialog |
|  | Win+Shift+E | Bring Maguro to the front (global) |

## Known issues

**Don't run Maguro as administrator.** Tools such as PowerToys Mouse Crosshairs cannot follow the cursor over an elevated Maguro window (UIPI). Run Maguro normally, or run both Maguro and PowerToys as administrator.

## Settings

The gear on the tab row is labelled Settings and view and opens that menu. Settings is in the menu (`Ctrl+,`). Between the favourites star and the gear, the basket button opens the file basket (`Ctrl+Shift+B`) and the eye button opens folder watch (`Ctrl+Shift+W`). Those two buttons hide with the toolbar. The gear stays.

Language (Auto, English, and every language file), font, light / dark theme, accent, and shortcuts are all set there. How the file is written, and the full `maguro.json` key table, are in [docs/settings.md](docs/settings.md).

### Default folder app

The switch is **Settings → General → Use as default folder app**, or the gear menu → **Behavior**. It is **off by default**; you turn it on yourself. For why to use it, how to turn it on, and the steps to take before you delete Maguro, see [Use Maguro as your default folder app (recommended)](#use-maguro-as-your-default-folder-app-recommended).

This is not saved in `maguro.json`. Turning the option on writes only to the current-user registry (`HKCU\Software\Classes\Directory\shell` and `HKCU\Software\Classes\Drive\shell`): it adds a `Maguro` verb whose command runs this `maguro.exe`, and sets that verb as the default. Machine-wide settings (HKLM) and the `Folder` class are left alone.

Turn the same option **off** to undo it. Maguro restores the previous default it saved and removes its verb.

## Language files

English is compiled into the program and is the fallback. Korean, Japanese, French, and German ship as `lang/lang.ko.ini`, `lang/lang.ja.ini`, `lang/lang.fr.ini`, and `lang/lang.de.ini`. On first run, and again whenever the version changes, Maguro writes those four files into the `lang` folder next to the settings file. It always overwrites those four. It never writes, overwrites, or deletes a `lang.xx.user.ini`, or any other `lang.xx.ini` you add.

A file is UTF-8 (a leading BOM is ignored). Lines are `key = text`. `[meta]` `name` is the label in the language list. `[meta]` `font` is an optional UI font. A missing key uses the English text. `lang.xx.user.ini` is loaded on top and wins.

## Roadmap

- [ ] Code-signed builds, so SmartScreen does not warn the first time you run `maguro.exe`
- [x] Interface languages beyond English, 한국어, and 日本語

## Credits

Maguro is a fork of [efww/grids](https://github.com/efww/grids) by efww.

Inspired by [Q-Dir](https://www.softwareok.com/?seite=Freeware/Q-Dir) and [voidtools Everything](https://www.voidtools.com/). Maguro is an independent project, not affiliated with Q-Dir or its author.

## License

[MIT](LICENSE) · © 2026 efww, Samek86
