<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.png">
    <img src="assets/logo-light.png" width="420" alt="Grids">
  </picture>
</p>

<p align="center">Windows용 빠르고 가벼운 다중 패널 파일 관리자.</p>

<p align="center"><a href="README.md">English</a> | 한국어</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue" alt="License MIT"></a>
  <img src="https://img.shields.io/badge/Windows-10%2F11%20x64-0078D4" alt="Windows 10/11 x64">
  <img src="https://img.shields.io/badge/-Rust-orange?logo=rust&amp;logoColor=white" alt="Rust">
  <a href="https://github.com/efww/grids"><img src="https://img.shields.io/badge/fork%20of-efww%2Fgrids-6e5494" alt="fork of efww/grids"></a>
</p>

한 창에 탐색기 패널을 최대 16개 두고, 왼쪽에는 폴더 트리와 즐겨찾기, 배치는 끌기 한 번으로 바꿉니다. 프로그램은 약 450KB짜리 exe 하나이고, 설치할 것이 없습니다. 각 패널이 실제 Windows 탐색기 화면이라 우클릭 메뉴, 끌어다 놓기, 썸네일, 이름 바꾸기, 복사 진행 표시가 탐색기와 똑같이 동작합니다.

[![Grids 데모](docs/demo.ko.gif)](docs/demo.ko.mp4)

▶ [소리 있는 전체 소개 영상 보기](docs/demo.ko.mp4) (35초)

![Grids 라이트 테마](docs/screenshot-light.png)

## 왜 Grids인가

- **자유 배치.** 최대 4열, 패널 16개. 클릭하면 균등 배치, 끌면 열마다 칸 수, 프리셋은 6개.
- **진짜 탐색기 패널.** 우클릭 메뉴, 끌어다 놓기, 썸네일, 이름 바꾸기, 복사 진행 표시가 탐색기와 같습니다.
- **왼쪽 패널.** 위는 폴더 트리, 아래는 즐겨찾기 트리이고, 사이 구분선을 끌 수 있습니다. 트리는 활성 패널을 따라갑니다.
- **탐색기 고정.** 빠른 액세스 고정과 탐색기 즐겨찾기 파일이 각자 그룹입니다. 패널에서 고정하고 해제합니다.
- **패널마다 검색.** 패널 위 칸에서 이름을 거르거나 하위 폴더를 찾고, Everything이 실행 중이면 Everything을 씁니다.
- **세션.** 배치, 폴더, 패널별 열이 저장됩니다. 이름 붙인 세션은 배치 미리보기 카드에서 엽니다.
- **탭과 창.** 위쪽에는 창 탭, 머리줄 아래에는 패널 탭, 창을 하나로 두는 모드가 있습니다.
- **빠른 미리보기와 테마.** F3으로 선택한 파일을 봅니다. 라이트·다크는 Windows를 따를 수 있습니다. 포터블 exe 하나, 약 450KB.

## 이 포크가 더한 것

Samek86/grids와 원본 [efww/grids](https://github.com/efww/grids)를 나란히 둔 표입니다.

| | 이 포크 | 원본 efww/grids |
| --- | --- | --- |
| 즐겨찾기 | 그룹이 있는 폴더형 트리이고, 항목마다 셸 아이콘이 있습니다. `favorites_tree`에 저장됩니다. 예전 목록은 맨 위로 옮겨집니다. | 도구줄의 별 목록. |
| 탐색기 빠른 액세스 | 탐색기 고정 그룹과 탐색기 즐겨찾기 파일 그룹. 폴더는 고정 그룹에, 파일은 파일 그룹에 놓으면 고정됩니다. 오른쪽 클릭으로 해제합니다. `favorites_tree`에는 들어 있지 않습니다. | 없습니다. |
| 왼쪽 패널 | 위는 폴더 트리, 아래는 즐겨찾기. 구분선을 끌 수 있고, 나눈 비율은 `side_split`에 저장됩니다. | 폴더 트리. 사이드바 가장자리를 끌 수 있습니다. |
| 검색 | 패널 위 칸에서 이 폴더의 이름을 거르거나 하위 폴더를 찾습니다. | 패널마다 이름 필터. |
| Everything | 하위 폴더 검색은 Everything이 실행 중이면 Everything에 묻습니다. 설정 → 일반에 상태와 버전이 있고, 시작하거나 설치할 수 있습니다 (`use_everything`). | 없습니다. |
| 창 | 한 프로세스에 창이 여러 개입니다 (`Ctrl+N`). 창 하나만 쓰기(`one_window`, 줄이 없으면 꺼짐)는 창을 하나로 두고 경로는 탭으로 엽니다. | 단일 인스턴스입니다. 다시 실행하면 이미 열린 창을 씁니다. |
| 탭 | 위쪽에 창 탭. 잠긴 탭은 닫기 자리에 자물쇠를 보여 줍니다. 패널 탭은 원본 기능을 여기로 가져온 것이고, 각 패널 머리줄 아래에 있습니다 (`Ctrl+Alt+T`). | 패널 탭(그 줄이 켜져 있으면 `Ctrl+T`). |
| 단축키 | 설정 → 단축키에서 어떤 단축키든 바꿀 수 있습니다. 바꾼 키는 바로 동작합니다. | 기본 키는 고정입니다. |
| 설정 파일 | `%APPDATA%\grids\grids.json`. `portable.txt`가 있으면 `grids.exe` 옆. | exe 옆의 `grids.ini`. |
| 원본 0.4.0부터 0.6.0까지 | 여기에도 들어와 있습니다. F3 빠른 미리보기, 패널 탭, F7이 포함됩니다. | 원본 릴리스에 들어 있습니다. |

이 포크는 원본을 따라갑니다. efww/grids로 보내는 pull request는 이 포크에서 시험한 뒤에만 보냅니다.

## 스크린샷

| 레이아웃 선택 | 세션 | 즐겨찾기 |
| --- | --- | --- |
| ![레이아웃 선택](docs/layout-picker.png) | ![세션](docs/sessions.png) | ![즐겨찾기](docs/favourites.png) |

![Grids 다크 테마](docs/screenshot-dark.png)

## 설치

소스에서 빌드하거나([빌드](#빌드)), [efww/grids 릴리스](https://github.com/efww/grids/releases)의 exe를 받습니다. 이 포크는 아직 바이너리 릴리스를 올리지 않고, 설치 프로그램도 없습니다. 원본 exe에는 이 포크의 기능이 없습니다.

코드 서명이 없는 exe라 처음 실행할 때 Windows SmartScreen 경고가 뜰 수 있습니다. **추가 정보 → 실행**을 누르세요.

**요구 사항**: Windows 10(1903 이상) 또는 Windows 11, x64.

## 빠른 시작

자주 쓰는 단축키입니다. 아래는 기본값이고, 설정 → 단축키에서 바꿀 수 있습니다.

| 키 | 동작 |
| --- | --- |
| Ctrl+T | 새 창 탭 |
| Ctrl+W | 탭 닫기 (잠긴 탭은 그대로) |
| Ctrl+Tab / Ctrl+Shift+Tab | 다음 / 이전 창 탭 |
| Ctrl+Page Down / Ctrl+Page Up | 다음 / 이전 패널 |
| Alt+← / Alt+→ / Alt+↑ | 뒤로 / 앞으로 / 상위 폴더 |
| Ctrl+L, Alt+D, F4 | 주소창 |
| Ctrl+F | 이 폴더 검색 |
| F3 | 빠른 미리보기 |
| F7 | 새 폴더 |
| Ctrl+S | 지금 세션 저장 |
| Ctrl+B | 즐겨찾기 |
| Ctrl+, | 설정 |

F2, Del, Ctrl+C / X / V, F5는 탐색기와 같습니다. 주소 조각과 검색 문법을 포함한 전체 목록은 [단축키](docs/shortcuts.ko.md)에 있습니다.

## 문서

- [기능](docs/features.ko.md): 배치, 검색, 즐겨찾기, 미리보기, 탭, 세션, 설정
- [단축키](docs/shortcuts.ko.md): 기본 키 전체

## 빌드

Rust GNU 툴체인(`x86_64-pc-windows-gnu`)과 MSYS2의 MinGW 도구(`C:\msys64\mingw64\bin`의 `windres`, `dlltool`, `as`)가 필요합니다.

```
build.cmd
```

`target\release\grids.exe`를 빌드해 `build\grids.exe`로 복사합니다. 앱 아이콘(`app.ico`)은 `icon.py`로 다시 그립니다.

## 감사

[Q-Dir](https://www.softwareok.com/?seite=Freeware/Q-Dir)에서 영감을 받았습니다. Grids는 Q-Dir 및 그 제작자와 관계없는 독립 프로젝트입니다.

[efww/grids](https://github.com/efww/grids)에서 갈라진 포크입니다.

## 라이선스

[MIT](LICENSE)
