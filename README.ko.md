<p align="center">
  <img alt="Maguro" src="assets/maguro-icon.svg" width="96">
</p>

<h1 align="center">Maguro</h1>

<p align="center">빠르고 가벼운 Windows용 다중 패널 파일 관리자.<br>진짜 탐색기 패널을 나란히.</p>

<p align="center">
  <a href="https://github.com/Samek86/maguro/releases/latest"><img alt="Windows용 다운로드" src="https://img.shields.io/badge/%EB%8B%A4%EC%9A%B4%EB%A1%9C%EB%93%9C-Windows%EC%9A%A9-0078D6?style=for-the-badge&logo=windows&logoColor=white"></a>
</p>

> **Maguro는 efww의 [efww/grids](https://github.com/efww/grids) 포크입니다.** exe 이름(`maguro.exe`), 창 클래스, 설정 폴더, 단축키(Win+Shift+E)가 다릅니다.

<p align="center">
  <a href="https://github.com/Samek86/maguro"><img alt="플랫폼: Windows" src="https://img.shields.io/badge/platform-Windows-0078D4?logo=windows&logoColor=white"></a>
  <a href="LICENSE"><img alt="라이선스: MIT" src="https://img.shields.io/badge/license-MIT-blue"></a>
  <a href="https://github.com/Samek86/maguro"><img alt="언어: Rust" src="https://img.shields.io/badge/language-Rust-000000?logo=rust&logoColor=white"></a>
  <a href="https://github.com/Samek86/maguro/releases/latest"><img alt="릴리스 0.3.6" src="https://img.shields.io/badge/release-0.3.6-0A9BD6"></a>
</p>

<p align="center">
  <a href="README.md">English</a> | <a href="README.ja.md">日本語</a> | 한국어
</p>

<br>

<p align="center">
  <a href="https://samek86.github.io/maguro/help/"><img alt="온라인 도움말 열기" src="https://img.shields.io/badge/%EC%98%A8%EB%9D%BC%EC%9D%B8%20%EB%8F%84%EC%9B%80%EB%A7%90%20%EC%97%B4%EA%B8%B0-0A9BD6?style=for-the-badge&logo=bookstack&logoColor=white"></a>
  <br><sub>사용법 전체와 단축키는 온라인 도움말에 있습니다.</sub>
</p>

<br>

<p align="center">
  <a href="https://samek86.github.io/maguro/images-v11/demo/demo-ko.mp4"><img src="docs/images-v11/demo/demo-ko.gif" width="360" alt="Maguro 동작 화면"></a>
</p>

<p align="center">▶ <a href="https://samek86.github.io/maguro/images-v11/demo/demo-ko.mp4">전체 영상 보기</a> (70초)</p>

<br>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images-v11/ko/hero_dark.png">
    <img alt="Maguro, 라이트 테마, 패널 두 개" src="docs/images-v11/ko/hero_light.png">
  </picture>
</p>

각 패널은 진짜 Windows 탐색기 보기입니다. 우클릭 메뉴, 끌어서 놓기, 썸네일, Windows 복사 대화상자가 그대로입니다. 새로 설치하면 **패널 하나**로 열립니다. 일이 커지면 격자를 넓히세요. 최대 4×4, 패널 열여섯 개입니다.

복사와 이동은 **IFileOperation**을 탑니다. Windows 진행 창, 실행 취소, 익숙한 충돌 확인이 그대로입니다. 네트워크 전송은 원할 때 robocopy로 바꿀 수 있습니다.

## 기본 폴더 앱으로 쓰기 (추천)

이 옵션을 켜면, 폴더나 드라이브를 더블클릭했을 때 Maguro가 열립니다. Maguro를 먼저 실행하지 않아도 됩니다.

이 옵션은 **기본값이 꺼짐**입니다. 직접 **설정 → 일반 → 기본 폴더 앱으로 사용**에서, 또는 톱니바퀴 메뉴의 **동작**에서 켭니다.

**설정 → 정보 → 언인스톨**이 Maguro를 제거합니다. 먼저 확인을 묻고, 기본 단추는 아니요입니다. 아니요를 누르면 아무것도 바꾸지 않습니다. 예를 누르면 **기본 폴더 앱으로 사용**을 끄고, 설정 폴더 `%APPDATA%\Maguro`를 지웁니다(`portable.txt`가 exe 옆에 있으면 그 폴더에서 Maguro가 만든 파일만 지웁니다). 그리고 `maguro.exe`를 지운 뒤 Maguro를 종료합니다.

프로그램을 직접 지울 때는 이 스위치를 끄고 나서 삭제해 주세요.

1. **설정 → 일반**에서, 또는 톱니바퀴 메뉴의 **동작**에서 **기본 폴더 앱으로 사용**을 끕니다.
2. 폴더가 탐색기에서 열리는지 확인합니다.
3. Maguro를 삭제합니다.

이미 Maguro를 지웠는데 폴더가 열리지 않으면, Maguro를 다시 받아 실행한 다음 스위치를 끄고 삭제하세요.

동작 방식(쓰는 레지스트리 키, 끌 때 이전 기본값으로 되돌리는 방법)은 설정의 [기본 폴더 앱](#기본-폴더-앱)에 있습니다.

## 기능

### 1. 레이아웃 갤러리 — 모든 프리셋

패널 하나로 시작한 뒤 내장 격자(최대 4×4)를 고를 수 있습니다. 경계를 끌어 크기를 바꿉니다. 이름 있는 세션에는 레이아웃·폴더·열·색 라벨이 들어가고, 세션을 열면 지금 탭 옆에 창 탭이 추가됩니다.

<p align="center"><img width="760" alt="다중 패널 레이아웃" src="docs/images-v11/ko/layout.png"></p>

<table>
<tr>
<td><img alt="1 패널" src="docs/images-v11/common/layout_1.png"></td>
<td><img alt="가로 2" src="docs/images-v11/common/layout_2h.png"></td>
<td><img alt="세로 2" src="docs/images-v11/common/layout_2v.png"></td>
</tr>
<tr>
<td><img alt="3 패널" src="docs/images-v11/common/layout_3.png"></td>
<td><img alt="세로 쌓기 3" src="docs/images-v11/common/layout_3_stack.png"></td>
<td><img alt="3열" src="docs/images-v11/common/layout_3col.png"></td>
</tr>
<tr>
<td><img alt="4 패널" src="docs/images-v11/common/layout_4.png"></td>
<td><img alt="세로형 4" src="docs/images-v11/common/layout_4_tall.png"></td>
<td><img alt="5 패널" src="docs/images-v11/common/layout_5.png"></td>
</tr>
<tr>
<td><img alt="1+1+2" src="docs/images-v11/common/layout_preset_112.png"></td>
<td><img alt="3+1" src="docs/images-v11/common/layout_preset_31.png"></td>
<td></td>
</tr>
</table>

### 2. 창 탭과 패널 안 중첩 탭

창 전체의 크롬 스타일 탭에 더해, 각 패널 안에도 탭이 있습니다. 폴더가 하나면 패널 탭 줄은 숨고, 새 패널 탭 단추는 위(상위 폴더) 오른쪽에 있습니다. 폴더가 둘 이상이면 탭 줄이 나오고, 그 + 로 탭을 더합니다. 탭 이름은 활성 폴더에서 오고, 툴팁에 전체 경로가 보입니다. 탭 복제, 새 창으로 이동, 세션 저장도 됩니다.

<p align="center"><img width="760" alt="창 탭과 패널 탭" src="docs/images-v11/ko/tabs.png"></p>

### 3. 세로 창 탭

창 탭 목록을 즐겨찾기 패널 오른쪽에 세로로 둘 수 있습니다(설정 → 모양 → 탭을 세로로 표시, 또는 톱니바퀴 메뉴 → 보기 → 탭을 세로로 표시. 기본값은 꺼짐). 오른쪽 가장자리를 끌어 너비를 바꾸고, 가장자리를 더블클릭하면 원래 너비로 돌아갑니다. 너비는 기억됩니다.

<p align="center"><img width="760" alt="세로 창 탭" src="docs/images-v11/ko/vertical_tabs.png"></p>


### 4. 사용자가 꾸밀 수 있는 도구 모음

명령 도구 모음은 아이콘만 보여 줍니다. 창 탭이 위쪽에 있을 때는 패널 옆의 세로 열이고, 세로 창 탭을 켜면 같은 명령이 가로 막대로 옮깁니다. 묶음 아이콘은 약 99개입니다. 창이 좁거나 짧아서 단추를 다 넣을 수 없으면 나머지는 **더 보기** 메뉴로 갑니다.

새로 설치하거나 편집기에서 **기본값으로**를 누르면, 새 폴더, 새 텍스트 문서, 삭제, 붙여넣기, 이름 바꾸기, 표시, 속성, 중요 표시 다음에 구분선, 숨김 파일 표시, 오른쪽에 패널 복제, 아래쪽에 패널 복제, 패널 닫기, 터미널 열기가 기본값입니다. 이미 저장한 도구 모음은 그대로 둡니다.

<p align="center"><img width="140" alt="세로 명령 도구 모음" src="docs/images-v12/ko/toolbar_vertical.png"></p>
<p align="center"><img width="706" alt="가로 명령 도구 모음" src="docs/images-v12/ko/toolbar_horizontal.png"></p>

### 5. 도구 모음 편집기

세로 명령 열 아래의 연필(변경) 단추, 또는 가로 막대의 같은 단추로 편집기를 엽니다. 막대에 명령을 끌어 넣고 순서를 바꾸고, 아래 팔레트에서 고릅니다. 특정 폴더나 파일을 여는 대상을 넣을 수 있고, 이 대상이 일반 열기 항목을 대신합니다. 편집기는 가로로 넓고 세로로 짧은 창이며, 크기를 바꿀 수 있습니다. 가장 작게 줄이면 아래쪽 단추는 화면에 남고 팔레트는 스크롤됩니다. 팔레트 카드의 긴 이름은 한 줄로 말줄임표가 붙고, 툴팁에 전체 이름이 있습니다.

<p align="center"><img width="560" alt="도구 모음 편집기" src="docs/images-v11/ko/toolbar_editor.png"></p>

### 6. 탭 이름 고정·잠금·색

탭을 더블클릭하거나 우클릭 → 이름 바꾸기로 원하는 이름을 고정할 수 있습니다. 잠그면 실수로 닫기 어렵습니다. 색을 입히면 관련 작업을 한눈에 구분할 수 있습니다. 선택한 색 탭만 왼쪽에 색 줄이 있고, 다른 색 탭은 옅게 보입니다.

### 7. 패널을 끌어 옮기기 — Ctrl+끌기로 복사

패널 번호 배지나 머리글을 끌어 옮깁니다. 다른 패널 한가운데에 놓으면 둘이 자리를 바꿉니다. 가장자리에 놓으면 그 패널이 나뉩니다. **Ctrl**을 누른 채 끌면 지금 패널 탭을 복사합니다. 가장자리는 대상을 나누고 이 패널은 그대로 두며, 한가운데는 그 칸에 패널 탭을 더합니다.

<p align="center">
  <img width="360" alt="끌기 전" src="docs/images-v11/common/panedrag_before.png">
  <img width="360" alt="자리 바꾼 뒤" src="docs/images-v11/common/panedrag_after.png">
</p>
<p align="center"><img width="560" alt="Ctrl+끌기로 패널 복제" src="docs/images-v11/common/panedrag_dup.png"></p>

### 8. 패널별 색

패널마다 강조색을 줄 수 있습니다. 소스와 목적지를 헷갈리기 쉬운 다중 패널에서 특히 유용합니다.

<p align="center"><img width="760" alt="패널별 색" src="docs/images-v11/ko/pane_colors.png"></p>

### 9. 속도를 위한 설계

이 포터블 데모에서 콜드 스타트 실측은 **607 ms**입니다. 네트워크 폴더로 붙여넣기·끌기는 robocopy를 쓸 수 있습니다(설정 → 파일 작업, 기본 끔). 우클릭 → 빠른 붙여넣기는 항상 쓰고, Maguro 자체 진행률과 덮어쓰기/건너뛰기/취소를 제공합니다.

**Everything 연동 패널 검색.** 패널에서 Ctrl+F로 입력하는 대로 걸러집니다. 하위 폴더를 켜면 [voidtools Everything](https://www.voidtools.com/)에 물어 바로 결과를 받고, Everything이 없으면 디스크를 직접 걷습니다.

<p align="center"><img width="760" alt="Everything 연동 패널 검색" src="docs/images-v11/ko/search.png"></p>

### 10. 즐겨찾기 — 폴더와 파일, 그룹으로

사이드바는 위·아래 절반입니다. 위는 즐겨찾기, 아래는 폴더 트리. 즐겨찾기에는 탐색기 빠른 액세스 고정과 직접 만든 그룹(폴더·파일 모두, 끌어 정렬)이 들어갑니다. Ctrl+B는 빠른 즐겨찾기 목록을 엽니다. 패널에 파일·폴더를 놓으면 즐겨찾기에 추가됩니다.

<p align="center"><img width="760" alt="그룹으로 나눈 즐겨찾기" src="docs/images-v11/ko/favorites.png"></p>

### 11. 빠른 미리보기

F3으로 빠른 미리보기를 엽니다. 스페이스로 미리보기가 켜져 있으면(기본값) 스페이스로도 열립니다. 글자를 입력한 뒤 1초 안의 스페이스나 IME 조합 중의 스페이스는 이름의 일부로 들어갑니다.

7z, tar, tar.gz, tar.xz, tar.bz2, ISO 파일은 두 번 클릭하거나 Enter로 같은 창에서 읽기 전용 폴더로 엽니다(설정 → 일반 → 압축 파일을 폴더처럼 열기). 암호가 걸린 7z는 암호를 묻으며, 그 암호는 그 한 번을 여는 동안만 메모리에 있습니다. 복사, 끌기, 열기는 풀어 둔 실제 파일을 씁니다. Zip은 탐색기 그대로입니다. ISO, IMG, VHD, VHDX는 우클릭의 마운트하고 열기로 붙입니다. VHD와 VHDX는 마운트에 권한이 필요하면 Windows 관리자 확인을 띄우며, 그 확인을 취소하면 마운트를 멈춥니다. 볼륨이 없는 이미지는 기다리지 않고 안내를 보여 줍니다. 붙어 있는 동안 마운트 해제가 나오고, 마운트된 가상 드라이브에는 꺼내기 / 마운트 해제가 나옵니다.

빠른 미리보기와 미리보기 창(Alt+P)은 같은 파일을 보여 줍니다. 그림은 JPEG, PNG, GIF, BMP, TIFF, WebP, ICO, DDS, 카메라 RAW를 포함합니다. HEIC, HEIF, AVIF는 Windows 이미징 구성 요소를 쓰며 해당하는 Windows 코덱이 필요합니다. SVG는 이미지로 그립니다. 같은 보기에서 PDF, Markdown, 텍스트와 코드, CSV·TSV, 표로 보는 xlsx, RTF, OpenDocument, EPUB, 메일(.eml과 .msg. 머리글, 첨부 이름, 본문), 바로 가기(.lnk와 .url), 압축 목록(zip, tar, gzip, Cabinet), HWP/HWPX/HWPT를 보여 줍니다. 텍스트 인코딩은 바이트로 정합니다. Maguro가 읽는 Office 파일(docx, pptx 등)은 Maguro가 그립니다. HTML과 그 밖의 형식은 등록된 Windows 미리보기 처리기를 씁니다. 동영상과 오디오는 Windows Media Foundation으로 재생합니다.

Ctrl+=, Ctrl+-, Ctrl+0과 Ctrl+휠로 확대·축소합니다(10–800%). 파일을 옮겨도 배율은 유지됩니다. 그림은 끌어서 이동하고 휠로 스크롤합니다. 텍스트는 끌어서 선택하고, Ctrl+A는 모두 선택, Ctrl+C는 복사입니다. 빠른 미리보기에서 ←/→는 파일 이동, Enter는 파일 열기, Esc·Space·F3은 창을 닫습니다. **F2**로 이름을 바꾸고 **Del**로 보고 있는 파일을 지웁니다. K는 재생과 일시정지, J와 L은 5초 이동합니다. 미리보기 창에서 Space는 일시정지입니다.

<p align="center">
  <img width="480" alt="패널 미리보기" src="docs/images-v11/ko/preview.png">
  <img width="240" alt="빠른 미리보기" src="docs/images-v11/ko/preview_peek.png">
</p>

### 12. 구성 가능한 우클릭 메뉴

설정 → 우클릭 메뉴 항목에서 Windows 명령과 Maguro 명령을 각각 숨길 수 있습니다. 둘 다 켜진 채로 시작하고, 숨김은 Maguro 메뉴에만 적용되며 탐색기는 바뀌지 않습니다. 속성은 항상 맨 아래에 있고, Maguro 항목은 그 바로 위에 있습니다.

<p align="center"><img width="560" alt="우클릭 메뉴 설정" src="docs/images-v11/ko/settings_ctxmenu.png"></p>

### 13. 이름 미리보기가 있는 일괄 이름 바꾸기

파일을 고른 뒤 Ctrl+Shift+R. 찾기/바꾸기, 번호 매기기, 확장자, 프리셋을 바꿀 때마다 확정 전 새 이름이 목록으로 갱신됩니다.

<p align="center"><img width="560" alt="이름 미리보기 일괄 바꾸기" src="docs/images-v11/ko/rename.png"></p>

### 14. 서버 연결

즐겨찾기 패널(또는 그룹)을 우클릭 → **서버 연결 추가…**. SMB·WebDAV는 일반 Windows 폴더로 열립니다. SFTP·FTP는 rclone과 WinFsp로 마운트한 뒤 미리보기·우클릭 메뉴·빠른 복사까지 다른 폴더처럼 씁니다. 비밀번호는 Windows 자격 증명 관리자에만 두고 `maguro.json`에는 쓰지 않습니다.

<p align="center"><img width="420" alt="값이 채워진 서버 연결 대화상자" src="docs/images-v11/ko/servers.png"></p>


### 15. Excel 읽기 모드 열기 · A1·100% 정리

`.xls`, `.xlsx`, `.xlsm`, `.csv`를 우클릭 → **읽기 모드로 열기**로 잠그지 않고 Excel을 엽니다. **A1·100%로 정리**는 `.xlsx`와 `.xlsm`만 해당합니다. 선택을 A1로, 확대를 100%로 맞추고, 첫 시트를 고르고, `.bak.xlsx` 백업을 남기는 네 가지를 각각 고를 수 있으며, 그 선택은 이번 실행 동안 기억됩니다.

<p align="center"><img width="420" alt="Excel을 A1·100%로 정리" src="docs/images-v11/ko/feature_excel_readonly_tidy.png"></p>

### 16. 파일 바구니

Ctrl+Shift+B로 항상 위 작은 바구니를 엽니다. 파일을 놓거나 Ctrl+Alt+B로 활성 패널 선택을 담고, 나중에 아무 패널로 복사·이동합니다. 경로는 세션이 아니라 `maguro.json`에만 남습니다. 원본이 없어도 목록에 남고, 직접 지울 때까지 표시됩니다.

<p align="center"><img width="420" alt="설정 스타일 컴팩트 행의 파일 바구니" src="docs/images-v11/ko/feature_basket.png"></p>

### 17. 폴더 감시

Ctrl+Shift+W로 폴더 감시를 엽니다. 폴더·활성 패널뿐 아니라 **개별 파일**도 추가할 수 있습니다. 행 체크박스는 설정과 같은 틱입니다. Maguro가 실행 중일 때만 변경을 알려 줍니다. 감시 중이던 파일이 사라지면 「파일을 찾을 수 없음」으로 표시됩니다.

<p align="center"><img width="560" alt="폴더와 파일 행이 있는 폴더 감시" src="docs/images-v11/ko/feature_folder_watch.png"></p>

### 18. 클립보드 경로 열기 (Alt+Z)

Maguro가 켜져 있으면 **Alt+Z**로 다른 창이 앞에 있어도 클립보드의 경로를 엽니다. 폴더는 새 탭으로 연 뒤 Maguro가 앞으로 나오고, 파일은 기본 앱으로 엽니다.

<p align="center"><img width="760" alt="클립보드 경로를 새 탭으로 연 모습" src="docs/images-v11/ko/feature_win_shift_v.png"></p>

### 19. 탭 목록

**Ctrl+Shift+L**, 탭 줄 오른쪽 끝의 목록 버튼, 또는 탭 우클릭의 **탭 목록…**으로 각 탭의 배치·패널·폴더를 봅니다. 이름으로 거르고, Enter나 두 번 클릭으로 이동하고, F2로 이름을 바꿉니다. 각 탭은 대표 폴더와 나머지 `+N`만 보이는 한 줄로 시작하고, **Right**로 펼치고 **Left**로 접습니다. 현재 탭은 처음부터 펼쳐집니다. 필터는 맞는 탭만 펼칩니다.

<p align="center"><img width="560" alt="각 탭의 배치·패널·폴더를 보여주는 탭 목록" src="docs/images-v11/en/tab_list.png"></p>

### 20. 작업 공간

이름 있는 레이아웃을 최대 아홉 개. **Ctrl+Alt+1…9**로 슬롯을 불러오고, **Ctrl+Alt+Shift+1…9**로 현재 탭·패널·폴더를 그 슬롯에 저장합니다. 톱니바퀴 메뉴 → **작업 공간**에서 저장·불러오기·이름 바꾸기·지우기가 됩니다. 슬롯은 `maguro.json`에 있습니다.

<p align="center"><img width="480" alt="톱니 메뉴 → 작업 공간" src="docs/images-v11/ko/workspaces.png"></p>

### 21. 대화 상자 점프

다른 앱의 열기/저장 대화 상자가 앞에 있을 때 **Ctrl+Alt+G**로 Maguro에 열린 폴더를 고르면, 그 대화 상자가 그 폴더로 이동합니다. 가상 폴더는 빠집니다. 이 키는 그런 대화 상자가 앞에 있을 때만 등록됩니다.

<p align="center"><img width="420" alt="대화 상자 점프로 Maguro 폴더 고르기" src="docs/images-v11/ko/dialog_jump.png"></p>

### 22. 중요 표시

파일이나 폴더를 우클릭해 **중요 표시**를 하거나 **Ctrl+Alt+S**를 누릅니다. 이미 표시된 항목이면 **중요 표시 해제**입니다. 여러 개를 선택했을 때, 표시되지 않은 항목이 하나라도 있으면 선택 전체를 표시하고, 모두 표시되어 있으면 한꺼번에 해제합니다. **중요 표시 별 보이기**(기본 켜짐)는 폴더 창에서 표시한 파일과 폴더에 작은 금색 별을 그리거나 숨깁니다. 별을 숨겨도 표시는 남습니다. 상태 표시줄에는 그 폴더의 개수가 나옵니다(예: **중요 6**). 별은 Maguro가 직접 그리며, 셸 아이콘 오버레이가 아니고 레지스트리도 바꾸지 않습니다. 폴더를 표시해도 그 안의 파일에는 별이 붙지 않습니다.

<p align="center"><img width="526" alt="표시한 파일과 폴더 위의 금색 별" src="docs/images-v12/ko/feature_marks.png"></p>

표시는 이름 바꾸기, 이동, 휴지통을 따라가며, Maguro가 켜져 있는 동안 복원해도 남습니다. 복사본에는 표시가 없습니다. 파일을 찾을 수 없으면 180일 뒤에 빠지고, 목록에서 그보다 먼저 지울 수도 있습니다. 톱니바퀴 메뉴의 **중요 목록**, 또는 **Ctrl+Shift+I**로 목록을 엽니다. 검색하고, **위치 열기**로 폴더에 가고, **중요 표시 해제**로 빼고, **찾을 수 없는 항목 정리**로 없는 항목을 지우고, **내보내기**와 **가져오기**를 할 수 있습니다. 설정을 내보내거나 가져오거나 초기화해도 표시는 바뀌지 않습니다. 표시는 설정 옆 `marks.json`에 있습니다(`%APPDATA%\Maguro\marks.json`, `portable.txt`가 있으면 exe 옆). `maguro.json`과는 다른 파일입니다. 하루의 첫 저장 때 이전 파일을 `marks.json.bak`으로 남깁니다. `marks.json`을 읽지 못하면 그 파일을 덮어쓰지 않고, 목록 창에 이유와 경로가 나옵니다.

<p align="center"><img width="640" alt="검색과 상태, 내보내기가 있는 중요 목록" src="docs/images-v11/common/feature_marks_list.png"></p>

### 23. 디스크 사용량

톱니바퀴 → **디스크 사용량**, 패널 머리글 메뉴, 또는 폴더·드라이브의 **디스크 사용량 보기**로 그 폴더의 창을 하나 엽니다. 검사는 UI 밖에서 돌아가고, 진행되는 동안 창이 채워집니다. 트리맵은 파일마다 확장자 색으로 촘촘히 채우고, 1픽셀보다 작은 나머지는 그 파일들 중 가장 큰 확장자 색으로 두며, 폴더 트리와 확장자 범례를 함께 보여 줍니다. 폴더를 두 번 클릭하면 그 안으로 들어가고, 창 제목과 위쪽 경로는 그 폴더를 따라갑니다. 파일은 두 번 클릭하면 기본 앱으로 엽니다. Esc는 창을 닫고 검사를 멈춥니다. 새로고침 또는 F5는 같은 폴더를 다시 검사하고, 그 폴더가 남아 있으면 보고 있던 위치를 유지합니다.

### 테마와 강조색

Windows를 따르는 라이트/다크, 테마마다 강조색 견본 여섯 또는 직접 선택(기본 세룰리안 `#0A9BD6`). 설정 창은 English·日本語·한국어를 지원합니다.

<table>
<tr>
<td><img alt="설정" src="docs/images-v11/ko/settings.png"></td>
</tr>
<tr>
<td><img alt="다크 테마" src="docs/images-v11/ko/hero_dark.png"></td>
</tr>
</table>

📦 **작은 단일 exe.** 설치할 것이 없습니다. 탐색기에 보이는 아이콘은 Maguro 전체면 타일입니다.

## 설치

[Releases](https://github.com/Samek86/maguro/releases/latest)에서 최신 `maguro.exe`를 받아 아무 폴더에 두고 실행합니다. 릴리스는 zip이 아니라 exe와 `maguro.exe.sha256`을 올립니다.

코드 서명이 없어 처음 실행 때 SmartScreen이 경고할 수 있습니다. **추가 정보 → 실행**을 고르세요.

**요구 사항:** Windows 10 (1903 이상) 또는 Windows 11, x64. SFTP/FTP는 [rclone](https://rclone.org/)과 [WinFsp](https://winfsp.dev/)도 필요합니다(연결 추가 때 Maguro가 설치를 안내할 수 있음).

설정은 `%APPDATA%\Maguro\maguro.json`에 있습니다. `maguro.exe` 옆에 `portable.txt`를 두면 설정이 exe 옆에 생깁니다. 이름 있는 세션은 설정 파일 옆 `maguro-sessions`의 `.maguro` 파일입니다(`%APPDATA%\Maguro\maguro-sessions`, `portable.txt`가 있으면 exe 옆).

소스에서 빌드하려면 [CONTRIBUTING.md](CONTRIBUTING.md)를 보세요.

**설정 → 정보 → 언인스톨**이 Maguro를 제거합니다. 기본 폴더 앱 등록을 끄고, 설정 폴더와 `maguro.exe`를 지운 뒤 종료합니다. 직접 지우는 순서는 [기본 폴더 앱으로 쓰기 (추천)](#기본-폴더-앱으로-쓰기-추천)에 있습니다.

## 단축키

기본값입니다. 설정 → 단축키에 나오는 키는 거기서 바꿀 수 있습니다. 전체 목록은 온라인 도움말에 있습니다. F2, Del, Ctrl+C, Ctrl+V, F5처럼 탐색기가 쓰는 키는 그대로 둡니다. Esc와 Space는 빠른 미리보기를 닫으며, 별도의 단축키 줄이 아닙니다.

| 구분 | 키 | 동작 |
| --- | --- | --- |
| **탭** | Ctrl+T | 새 탭 |
|  | Ctrl+W | 탭 닫기 |
|  | Ctrl+Tab / Ctrl+Shift+Tab | 다음 / 이전 탭 |
|  | Ctrl+Shift+T | 닫은 탭 다시 열기 |
|  | Ctrl+Shift+L | 탭 목록 |
| **패널** | Ctrl+1…9 | 패널 1–9에 포커스 |
|  | Ctrl+PageDown / Ctrl+PageUp | 다음 / 이전 패널 |
| **미리보기** | F3 | 빠른 미리보기. 스페이스로 미리보기가 켜져 있으면(기본값) Space도 엽니다 |
|  | Esc / Space / F3 | 빠른 미리보기 닫기 |
|  | Alt+P | 미리보기 창 표시/숨기기 |
|  | Ctrl+= / Ctrl+- / Ctrl+0 | 빠른 미리보기와 미리보기 창에서 확대·축소. Ctrl+휠도 같습니다 |
|  | K / J / L | 일시정지 또는 재생, 5초 뒤로, 5초 앞으로 |
|  | Space | 미리보기 창에서 일시정지 또는 재생. 빠른 미리보기에서 Space는 창을 닫습니다 |
| **파일** | Ctrl+Shift+C | 전체 경로 복사 |
|  | Ctrl+Shift+B | 파일 바구니 |
|  | Ctrl+Alt+B | 선택을 바구니에 담기 |
|  | Ctrl+Shift+W | 폴더 감시 |
|  | Ctrl+Alt+S | 중요 표시 또는 해제 |
|  | Ctrl+Shift+I | 중요 목록 |
|  | Alt+Z | 클립보드 폴더는 새 탭으로 열고 Maguro를 앞으로, 파일은 기본 앱으로 열기 |
|  | Ctrl+Shift+R | 일괄 이름 바꾸기 |
|  | Ctrl+Alt+R | 최근 파일 (Windows 최근 항목, 최신순) |
|  | Ctrl+Enter | 선택한 최근 파일을 폴더에서 표시 |
|  | Num+ 또는 Ctrl+Shift+A / Num− / Num* | 패턴으로 선택 / 해제 / 반전 |
|  | Ctrl+Alt+N | 새 텍스트 파일 |
|  | Ctrl+Shift+N | 새 폴더 |
|  | F7 | 이 패널에서 새 폴더 (탐색기 자체 명령) |
|  | Ctrl+Alt+C | WinMerge로 두 패널 비교 |
|  | F2, Del, Ctrl+C / V, F5 | 탐색기와 같음. F5는 활성 패널 다시 로드, 실패한 네트워크 폴더도 다시 시도 |
| **기타** | Ctrl+B | 빠른 즐겨찾기 |
|  | Ctrl+S | 이 탭 저장 |
|  | Ctrl+, | 설정 |
|  | F1 / Ctrl+/ | 온라인 도움말 / 단축키 목록 |
|  | Ctrl+N | 새 창 |
|  | Ctrl+Alt+1…9 | 작업 공간 불러오기 |
|  | Ctrl+Alt+Shift+1…9 | 작업 공간 저장 |
|  | Ctrl+Alt+G | 다른 앱의 열기/저장 대화 상자에서 Maguro 폴더로 이동 |
|  | Win+Shift+E | Maguro를 앞으로 (전역) |

## 알려진 문제

**Maguro를 관리자로 실행하지 마세요.** PowerToys Mouse Crosshairs 같은 도구는 권한이 높은 Maguro 창 위에서 커서를 따라가지 못합니다(UIPI). Maguro는 일반으로 실행하거나, Maguro와 PowerToys를 둘 다 관리자로 실행하세요.

## 설정

탭 줄의 톱니바퀴 이름은 설정 및 보기이고, 그 메뉴를 엽니다. 설정은 그 메뉴에 있습니다(`Ctrl+,`). 즐겨찾기 별과 톱니바퀴 사이에서 바구니 단추는 파일 바구니를 열고(`Ctrl+Shift+B`), 눈 단추는 폴더 감시를 엽니다(`Ctrl+Shift+W`). 이 두 단추는 도구 모음을 숨기면 함께 숨겨집니다. 톱니바퀴는 남습니다.

언어(자동, English, 그리고 언어 파일마다), 글꼴, 라이트/다크, 강조색, 단축키는 설정에서 바꿉니다. 파일 저장 방식과 `maguro.json` 키 전체 표는 [docs/settings.ko.md](docs/settings.ko.md)에 있습니다.

### 기본 폴더 앱

스위치는 **설정 → 일반 → 기본 폴더 앱으로 사용**이고, 톱니바퀴 메뉴의 **동작**에도 있습니다. **기본값은 꺼짐**이고, 직접 켭니다. 왜 쓰는지, 어떻게 켜는지, 삭제 전에 할 일은 [기본 폴더 앱으로 쓰기 (추천)](#기본-폴더-앱으로-쓰기-추천)에 있습니다.

이 옵션은 `maguro.json`에 저장되지 않습니다. 켜면 현재 사용자 레지스트리(`HKCU\Software\Classes\Directory\shell`과 `HKCU\Software\Classes\Drive\shell`)에만 씁니다. `Maguro`라는 동사를 추가하고, 그 명령이 이 `maguro.exe`를 실행하도록 한 뒤, 그 동사를 기본값으로 둡니다. 컴퓨터 전체(HKLM) 설정과 `Folder` 클래스는 바꾸지 않습니다.

같은 옵션을 **끄면** 그 변경을 되돌립니다. Maguro가 저장해 둔 이전 기본값을 복구하고, 자신의 동사를 삭제합니다.

## 언어 파일

English는 프로그램에 들어가 있고 대체값입니다. 한국어·日本語·French·German은 `lang/lang.ko.ini` 등으로 배포됩니다. 처음 실행과 버전이 바뀔 때마다 설정 옆 `lang` 폴더에 그 네 파일을 다시 씁니다. `lang.xx.user.ini`나 직접 추가한 `lang.xx.ini`는 건드리지 않습니다.

파일은 UTF-8입니다. 줄은 `key = text`. `[meta]` `name`은 언어 목록 라벨, `[meta]` `font`는 선택 UI 글꼴. 없는 키는 English를 씁니다. `lang.xx.user.ini`가 위에 덮어씁니다.

## 로드맵

- [ ] 코드 서명 빌드 — SmartScreen이 처음 실행을 막지 않도록
- [x] English·한국어·日本語 밖의 인터페이스 언어

## 감사

Maguro는 efww의 [efww/grids](https://github.com/efww/grids) 포크입니다.

[Q-Dir](https://www.softwareok.com/?seite=Freeware/Q-Dir)과 [voidtools Everything](https://www.voidtools.com/)에서 영감을 받았습니다. Maguro는 독립 프로젝트이며 Q-Dir 및 제작자와 무관합니다.

## 라이선스

[MIT](LICENSE) · © 2026 efww, Samek86
