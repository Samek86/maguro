# GUI verification — feat/ctx-hide-builtins

Portable launch: `C:\WORK\CARGO_TARGET\itemdlg-design\ctx-hide\portable\maguro.exe` with `portable.txt` beside it. Testdata: `C:\WORK\CARGO_TARGET\itemdlg-design\ctx-hide\testdata\ctx-hide-sample.txt`. UI language Korean. DPI 96. PostMessage only (no SendInput). Right-click on the pane `DirectUIHWND`.

## Shots

### 01_settings_groups.png

Settings → 우클릭 메뉴 항목, classic list, top of the page. Heading **Windows 명령**, note that Windows and Maguro commands start on and that turning one off hides it only in Maguro's menu. Rows 열기, 다른 앱으로 열기, 잘라내기, 복사, 붙여넣기, 삭제 are checked and sit in their own group, above the third-party list.

### 01b_settings_maguro.png

Same page, scrolled to the Maguro group. Heading **Maguro 명령**. **Maguro 즐겨찾기에 추가** is unchecked. 중요 표시, 일괄 이름 바꾸기, and 이 파일을 사용 중인 프로그램 stay checked. The Windows rows above the heading (꺼내기 through 암호화) stay checked.

### 02_menu_hidden_builtin_and_maguro.png

Real pane right-click on `ctx-hide-sample.txt`.

Turned off in the portable `maguro.json` (not by clicking, so the shot matches the file):

- Built-in `previousversions` (이전 버전 복원). An earlier menu on this same file, before the hide, included that row.
- Maguro `fav` (Maguro 즐겨찾기에 추가).

The popup has neither row. Still present: 열기, 공유, 보내기, 잘라내기, 복사, 삭제, 이름 바꾸기, 속성, 이 파일을 사용 중인 프로그램 (32772), 일괄 이름 바꾸기 (32770), 중요 표시 (32777). Microsoft Defender stays. No Windows SID is visible.

### 03_win11_item_hidden.png

Same popup as shot 02 (copied). The shell on this PC draws **Copilot에게 질문하기** on a file menu (seen on the previous binary, id 141). Packaged commands start off. The catalogue name is `Copilot`. The row is absent. No CoCreate of that off command. Defender was not removed by the "Microsoft …" package names.

## Menu dump (ids and labels)

Source: `shots\menu-dump.txt` and `shots\ctx-menu.log` (verb included).

```
0  138        verb=open                 열기(&O)
1  140        verb=edit                 편집(&E)
2  143        verb=tailscale            Send with Tailscale...
3  145        verb=VSCode               Code で開く
4  135                                  "ctx-hide-sample.&zip" に圧縮
5  136                                  "ctx-hide-sample.7z" に圧縮
6  137                                  圧縮(&B)...
8  123                                  Adobe PDF に変換(&B)
9  125                                  Adobe Acrobat で結合...
11 122                                  Microsoft Defender(으)로 검사...
13 120                                  What's locking this file?
15 118        verb=Windows.ModernShare  공유
16 submenu                              연결 프로그램(&H)
18 submenu                              TortoiseGit
20 submenu                              TortoiseSVN
22 submenu                              보내기(&N)
24 25         verb=cut                  잘라내기(&T)
25 26         verb=copy                 복사(&C)
27 17         verb=link                 바로 가기 만들기(&S)
28 18         verb=delete               삭제(&D)
29 19         verb=rename               이름 바꾸기(&M)
31 32772                                이 파일을 사용 중인 프로그램
32 32770                                일괄 이름 바꾸기…  Ctrl+Shift+R
33 20         verb=properties           속성(&R)
34 32777                                중요 표시  Ctrl+Alt+S
```

Absent: 이전 버전 복원, Maguro 즐겨찾기에 추가 (32768), Copilot에게 질문하기.

Pack-strip candidates logged: ChatGPT, Copilot, Microsoft Clipchamp, Microsoft 사진, Windows 터미널. Copilot was removed. Defender stayed.

## AppData

Backed up `%APPDATA%\Maguro` to `C:\WORK\CARGO_TARGET\itemdlg-design\ctx-hide\appdata-bak` before launch and restored in `finally`.

- `maguro.json` sha256 before and after: `3899B420756BCFB7181EC82CDCCB1D345CD54F45E77AE35753BBFF80B2A37735`
- `grids.json` sha256 before and after: `67D7D27701259AB2B4FBC0C61C1F93B29072AFE04D21CE14D6BD11D6A65EFF5A`
- No real `marks.json` left behind.
- `GUI.lock` deleted. No heartbeat left.
- Closed only the portable pid started by this run (last pid 11680, path under `ctx-hide\portable`).
- Left alone: `%APPDATA%\grids`, `C:\WORK\Maguro`, `C:\WORK\Maguro-latest`, `C:\WORK\pgtest\maguro-app` (pids 16956 and 2828 still running).

## Skipped

Nothing skipped. Shot 03 is the same popup as shot 02 because that menu is the one where the shell-drawn Copilot row is gone.
