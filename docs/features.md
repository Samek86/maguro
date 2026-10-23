# Features

Every pane is a real Windows Explorer view, so right-click menus, drag and drop, thumbnails, rename and copy progress all work exactly as they do in Explorer.

A short overview is in the [README](../README.md). Keys are in [Keyboard shortcuts](shortcuts.md).

[한국어](features.ko.md)

## Layout and panes

- **Free layouts**: up to 4 columns, each with its own number of panes (1 to 4). Click the layout button for an even grid, or press and drag across it to set each column; six presets for common setups.
- **Resizable everything**: drag any boundary between panes, the sidebar edge, or the divider between the folder tree and favourites; double-click a boundary to even it out.
- **Columns are a pane setting**: their order, widths and sort stay as the pane moves from folder to folder, and any column can be made narrower than Explorer allows (Size stops at 90 px there).

## Navigation and search

- **Folder tree** that follows the active pane and keeps the current folder's name in view, even in deep folders.
- **Per-pane toolbar**: address bar, back / forward / up, name filter (`*.pdf;*.txt` or any part of a name), open the selected folder in another pane (its columns come along, so you can set one pane up and copy it around) or copy / move the selected files to another pane's folder (up to 10,000), favourite toggle; drag a folder onto a pane's top bar to open it there.
- **Everything**: a subfolder search asks [voidtools Everything](https://www.voidtools.com/) when it is running, and walks the disk otherwise. Nothing from Everything is loaded until you search or open Settings, and `Everything64.dll` is not used. Settings → General shows Installed and running, Installed but not running, or Not installed, plus the version when Everything answers. Use Everything for search is on unless `"use_everything": false` is in `grids.json`. Start Everything launches the installed `Everything.exe`. Install runs `winget install --id voidtools.Everything -e` when winget is available, and otherwise opens the voidtools download page.
- **Drive buttons**: C: D: E: … on the top toolbar open that drive in the active pane. The active pane's drive is underlined in the selection colour, and the buttons come and go as drives are plugged in or removed.

## Favourites and Explorer pins

- **Left panel**: the folder tree on top and favourites below, split by a draggable divider. Each part keeps a minimum height. The split is saved as `side_split` in `grids.json` and restored on startup. Settings hides the whole panel.
- **Favourites**: star a folder from its pane header, or right-click a file or folder and choose Add to favourites, directly above Properties. The bottom of the left panel is that tree: make groups, nest them, and drag items between groups. Double-click a folder to open it here, or a file to open it with its usual app. Ctrl+B lists the same tree. Saved as `favorites_tree` in `grids.json`. An older flat list is moved into the root.
- **Icons**: a file or folder row in the favourites tree uses that item's shell icon, from the same image list Explorer uses. Icons are cached and loaded off the UI thread.
- **Explorer pins**: above the favourites tree, the Explorer pins group lists folders pinned in Quick Access, in Quick Access order. The Explorer favourite files group lists pinned files and stays hidden when it is empty. Drop a folder on the pins group to pin it, or a file on the files group to pin that file. Right-click a pinned folder and choose Unpin from Explorer, or a favourite file and choose Remove from Explorer favourites, to unpin it. Neither group is stored in `favorites_tree`.

## Quick look (F3)

- **Quick look (F3)**: laid out like the rest of Grids. A header shows the file's icon, a bold name and the facts (type, dimensions, pages or lines, size, date). Text, tables, lists, cards and Office or HTML handlers sit on a white plate. Pictures and PDF pages sit on the stage with a 1 px edge. ‹ › step while the pointer is over the window, and × closes; clicking the content does not. PDF pages come from Windows' own PDF engine, each page fitted whole, the first at once and the rest (up to 50) as you look, with no reader toolbars. Text and source code have line numbers, Markdown keeps headings, lists and code, CSV / TSV is a table, and ZIP and folder lists are zebra-striped. Office, HTML, Outlook mail and fonts use the same preview handlers as Explorer, on their own thread (UTF-8 HTML without a charset is given a BOM so it stays readable). Without a handler, Word / Excel / PowerPoint / OpenDocument files show their text or first sheet, HWP / HWPX their built-in preview, and .eml its headers and body. Anything else is a card: a large icon at its own size, plus the facts the header does not already show. Documents over 10 MB are skipped. Esc closes at once, even while a preview is opening. None of this is loaded until F3 is used, and it is dropped when the preview closes.

## Tabs and windows

- **Pane tabs** (View → Tabs in panes, off by default): a strip under each pane header, for folders inside that pane. This is separate from the window tabs along the top (Ctrl+T). Ctrl+Alt+T or + opens the current folder as a new pane tab, Ctrl+Alt+W, × or a middle click closes one, and Ctrl+Alt+Page Down / Page Up or a click switches. Double-click the empty strip for a new pane tab. Those keys are in Settings → Shortcuts, and they run only while the strips are on and the focus is in that pane, so they never take Ctrl+T, Ctrl+W or Ctrl+Page Down from the window tabs and the panes. The folders are saved in `grids.json` (`pane_tabs`, and `folders` on each pane) and in named sessions, and they stay when the strips are hidden.
- **Windows**: Ctrl+N opens another window in the same process. Each window has its own tabs. Drag a tab off the strip to move it, or use the tab menu. Closing the last window saves every window for the next launch; closing any other window just closes that one. A second `grids.exe` opens a new window here instead of a second process. Settings → General → Single-window mode (`one_window` in `grids.json`, off when the line is missing) keeps a single window. Another launch restores it if it is minimized and opens path arguments as tabs in that window. Ctrl+N, dragging a tab off the strip, Move to new window, and Win+Alt+E while Grids is already in front open a tab here instead of a window.
- **Bring to front**: Win+Alt+E brings Grids forward from any app; press it again to minimize. If a Grids dialog is open, that dialog comes forward. View shows a check only while the key is really registered, so one click retries after a failed start. The shortcut can be changed in Settings. `hotkey` in `grids.json` is on when the line is missing.
- **Locked tabs**: a locked window tab draws a lock in the close slot. That control does not close the tab. Middle-click and Ctrl+W leave a locked tab in place.

## Sessions and settings

- **Sessions**: the layout, folders and each pane's columns (order, widths, sort) are saved automatically. A local folder that has been deleted opens the nearest folder that is still there, and the status line says which one was missing. Save named sessions and load them from cards that preview each layout. Hover a card for a ✕ that deletes it, or right-click it to rename it in place (a name that's taken is refused, never overwritten). A green dot on the save button shows unsaved layout changes.
- **File extensions**: View → Show file extensions is Windows' own setting, the same one Explorer uses. It is also on the Settings page.
- **Settings**: the gear on the toolbar, or View → Settings. Language is Auto (Windows display language), English, 한국어, or 日本語, stored as `"lang": "auto"`, `"en"`, `"ko"`, or `"ja"`. An older `lang=ko` in `grids.ini` still loads as Korean. The Explorer parts inside each pane, such as column names and right-click menus, follow your Windows display language. Settings → Shortcuts can change any shortcut; the new key works immediately.

## Appearance

- **Light and dark themes** with six selection colours each; the active pane is outlined and its header tinted. In the dark theme, plain group titles such as "Devices and drives" are drawn in a light colour with a thin rule. New installs follow Windows. View → Follow Windows light / dark is the check. The theme button picks light or dark by hand and turns following off. The lists are recoloured in place, so history, the filter, the selection, the scroll position and an address being typed stay.
- **Pane colour**: right-click the empty part of a pane header, or its number, and pick one of those six colours (or none). A thin strip sits in the gap above the buttons, and the number sits on a chip of that colour. Saved with the session, separate from the tab colour. The ⇄ menu shows the colour name.

## Files and portability

- **Folder sizes**: the status line also shows the total size of selected folders, summed in the background (F5 sums again; "partial" when some items couldn't be read).
- **Portable**: settings live in `%APPDATA%\grids\grids.json`. Put a file named `portable.txt` next to `grids.exe` to keep `grids.json` beside the exe instead. An existing `grids.ini` is read once and renamed to `grids.ini.bak`. Named sessions stay `.grids` files in the `sessions` folder next to the exe. The file is replaced atomically, a failed write is tried again in 5 seconds, and a file that cannot be read is left alone (Retry or Cancel, never overwritten with defaults). Minimizing keeps a maximized window maximized. Unknown keys in the file are kept.
