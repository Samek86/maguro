# RESULT — feat/ctx-hide-builtins

- PR: https://github.com/Samek86/maguro/pull/440 (number 440, open, base `main`, head `feat/ctx-hide-builtins`). Not merged. No release.
- Branch: `feat/ctx-hide-builtins`
- Commit: `4d5261e43af4b4ed2d7cc6b0490c321ac827711c` (`feat(ctxmenu): allow hiding built-in and Maguro items, and strip off packaged rows`)
- Base: `8c7e304152260f3decf71dfbdebf7480095d56e7` (v0.2.24). Version was not bumped.

## Files

20 files, +1161 / −140:

- `src/shell/ctxmenu.rs` — built-in allowlist, hide built-in and Maguro rows, settings ids
- `src/shell/ctxpack.rs` — strip off packaged rows already on the menu, without CoCreate
- `src/shell/fav.rs`, `src/excel/ui.rs`, `src/shell/termadmin.rs`, `src/winmerge/menu.rs` — skip a Maguro row when its toggle is off; batch/who still insert when favourites is hidden
- `src/settings/mod.rs`, `src/settings/win.rs`, `src/settings/store.rs` — two groups, reset, `ctx_builtin_off` / `ctx_maguro_off` in `maguro.json` only
- `src/session/model.rs`, `src/app/state.rs`, `src/shell/fileop.rs` — session copy and preferences reset
- `src/langkey.rs`, `lang/lang.{ko,ja,de,fr}.ini` — Korean, Japanese, English, plus de/fr so every key stays covered
- `docs/help/index.html`, `docs/help/en/index.html`, `docs/help/ja/index.html` — help no longer says Windows items stay as they are or that off packaged apps are only not added again

## Tests and build

```
cargo test --bin maguro --target-dir C:\WORK\CARGO_TARGET\itemdlg-design\ctx-hide\target-ctx-hide -- --test-threads=1
```

1027 passed, 0 failed, 0 ignored, 28.29s. Main was 1021.

```
cargo build --release --bin maguro --target-dir C:\WORK\CARGO_TARGET\itemdlg-design\ctx-hide\target-ctx-hide
```

Finished release in 6m 45s, exit 0. 65 warnings, all pre-existing (unused imports, dead `Key` variants, `drop` of a reference in `prevpane.rs`). None are in the files this branch adds.

## GUI

Shots (not committed): `C:\WORK\CARGO_TARGET\itemdlg-design\ctx-hide\shots\`

- `01_settings_groups.png` — Windows commands group, separate, default on
- `01b_settings_maguro.png` — Maguro commands group; favourites unchecked, the other Maguro rows checked
- `02_menu_hidden_builtin_and_maguro.png` — file menu. Off: 이전 버전 복원 (`previousversions`) and Maguro 즐겨찾기에 추가 (`fav`). Still present: 공유, 보내기, 열기, 속성, 일괄 이름 바꾸기, 이 파일을 사용 중인 프로그램, 중요 표시
- `03_win11_item_hidden.png` — same popup. Shell-drawn Copilot에게 질문하기 is absent. Defender stayed.

Details and the raw menu dump: `shots\VERIFY.md`.

Real `%APPDATA%\Maguro\maguro.json` sha256 after restore: `3899B420756BCFB7181EC82CDCCB1D345CD54F45E77AE35753BBFF80B2A37735` (unchanged). `grids.json` sha256 unchanged: `67D7D27701259AB2B4FBC0C61C1F93B29072AFE04D21CE14D6BD11D6A65EFF5A`. `C:\WORK\Maguro`, `C:\WORK\Maguro-latest`, and `C:\WORK\pgtest\maguro-app` were not touched. `GUI.lock` was deleted.

## Notes

- Maguro's WinMerge toggle defaults on, but the insert still requires the classic WinMerge handler, which starts off. Turning the Maguro toggle off hides Maguro's rows even if the classic handler is on.
- Packaged title matching treats a long product token as a prefix (`Copilot` matches `Copilot에게 질문하기`, `Clipchamp` matches `Clipchamp로 편집`) and does not use a leading vendor word such as `Microsoft`, so Defender is not stripped with Clipchamp.
- An off built-in still requests the menu strip when WinMerge already covers the click and nothing else is filtered.
