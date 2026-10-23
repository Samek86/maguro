# Keyboard shortcuts

[한국어](shortcuts.ko.md) · [Features](features.md) · [README](../README.md)

These are the defaults. Settings → Shortcuts can change any of them; the new key works immediately. Typing in the address bar, the filter, or a tab name is left alone. F6 still leaves those fields. Coming back from another app restores keyboard focus to the list, the address, the filter, the folder tree, or favourites. A click restores focus only when that click did not land on a control. The address and filter keep their text and caret.

| Keys | Action |
| --- | --- |
| Ctrl+T | New tab |
| Ctrl+W | Close the tab (a locked tab stays) |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
| Ctrl+Shift+T | Reopen the last closed tab |
| Ctrl+PageDown / Ctrl+PageUp | Next / previous pane |
| Ctrl+1 … Ctrl+9 | Go to pane 1–9 (the number at the left of each pane header; hidden in very narrow panes) |
| Alt+Shift+← / → / ↑ / ↓ | Pane to the left / right / above / below |
| Ctrl+Alt+Shift+← / → / ↑ / ↓ | Swap the active pane with the one in that direction (folder, history, filter and columns stay; also ⇄ → Swap places with). The save dot stays until you save or swap back, including after a restart |
| Alt+← / Alt+→ | Back / forward |
| Alt+↑ | Parent folder |
| Alt+↓ | Recent folders (all panes, newest first; right-click ← / → too) |
| Ctrl+L, Alt+D, F4 | Address bar, with the current folder's icon on the left when the field is wide enough. Idle, it shows the path as crumbs (`C: › Users › Public`): click a crumb to open it, click a › to list the folders inside (the one this pane shows is bold), `…` lists the folded parents, and the current folder or an empty part of the bar edits the path. A slow folder is listed off the UI thread, and the menu is placed again just before it opens. Resizing or a DPI change cancels it. Also `..`, a subfolder name, a file to open, or a command such as `cmd`, `wt`, `powershell` (runs in this pane's folder). A fragment such as `down` opens the best recent folder, or a favourite folder from the tree |
| Ctrl+F | Search this folder (the same box still filters the list). An empty box shows “Search · Ctrl+F” until you type or focus it. A word matches anywhere in the name, `*` and `?` are wildcards, and `;` means either term; case does not matter. Matches stream in while you type, a new keystroke or Esc cancels the search. A folder walk stops at 300 and says there are more; Everything stops at 5,000. Enter or double-click opens a file (and moves the pane to the folder that holds it) or opens a folder in this pane. Subfolders, on the result list, searches below this folder. When Everything is running and Use Everything for search is on (Settings → General, on by default), that search asks Everything and the list says Everything; otherwise it walks and the list says Folders. Everything's own syntax is passed through (`ext:`, `size:`, `dm:`, `regex:`, `path:`). This folder or All drives on that list, or a query starting with `all:`, chooses this folder or every indexed drive. ZIP, 7z, RAR and CAB match by name, the same as other files. Folders stay in the filtered list. The icon, or Alt+↓ while the box has focus, opens file kinds. The shortcut can be changed in Settings → Shortcuts. A screen reader hears “Pane N address” and “Pane N search” |
| Num+ or Ctrl+Shift+A / Num− / Num* | Select, deselect, or invert files by a pattern such as `*.jpg`. The count stays on the status line for 5 seconds |
| F6 / Shift+F6 | Next / previous focus: file list, address, filter, folder tree, favourites |
| F3 | Quick look at the focused file: pictures, text and code (line numbers), Markdown, CSV tables, Office / PDF / HTML / mail up to 10 MB, HWP / HWPX, ZIP contents and folders. Anything else is a card of facts. Arrows or the wheel move to the next or previous file and the preview stays open. On long text the wheel scrolls first and moves on past the end after it has rested there for 350 ms; tilting the wheel always steps. Page Up / Page Down scroll. Esc or F3 closes it, including while it is still opening, and returns to the list. Holding F3 opens it once |
| F7 | New folder through Explorer's own command, selected and ready to rename |
| Ctrl+Alt+T | New pane tab (the current folder). Only while Tabs in panes is on and the focus is in a pane |
| Ctrl+Alt+W | Close the pane tab (the last one stays) |
| Ctrl+Alt+Page Down / Ctrl+Alt+Page Up | Next / previous pane tab |
| Enter / Esc | Apply / cancel the address or filter |
| Ctrl+H | Show hidden files |
| Ctrl+Shift+E | Show or hide the left panel (folder tree and favourites). The width comes back as it was |
| Ctrl+Shift+O | Open the folders of open Explorer windows and tabs in panes, from the active pane on (also View menu; panes already showing one of them stay put) |
| Ctrl+S | Save the current session |
| Ctrl+B | Favourites (↑/↓, Enter to open, Del to remove). With the panel or this list focused, Alt+↑/↓ moves the selected row. Dragging in the panel reorders it; letting go outside cancels |
| Ctrl+Shift+M | Maximize / restore the active pane (or double-click its header) |
| Ctrl+Shift+C | Copy the full path of the selected items (or of the current folder) |
| Ctrl+Alt+N | New text file |
| Ctrl+Shift+N | New folder |
| Ctrl+, | Settings |
| Ctrl+/ | Shortcut list, in the app's own colours. Holding the keys opens it once |
| F2, Del, Ctrl+C / X / V, F5 | Same as Explorer. Ctrl+V of a copied picture (screenshot or a browser image) saves a PNG in the folder and leaves the selection, focus and folder as they were. The status line shows the file name |

Double-clicking empty space in a pane goes up a folder (can be turned off in the view menu). A splitter under the pointer shows a thin line in the selection colour, including the left-panel edge and the divider between the folder tree and favourites.
