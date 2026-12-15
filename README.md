# Peninsula Sensor Atlas

한반도 중심의 3D 지구본과 검색 가능한 목록을 한 화면에 배치한 한국어 관제 콘솔 UI 시제품입니다. Rust와 Leptos로 작성했으며 WebAssembly로 빌드되어 브라우저에서 실행됩니다.

> **데모 전용** · 화면의 수치와 기록은 저장소에 포함된 예제 시나리오를 바탕으로 생성됩니다. 실제 장비나 실시간 데이터에 연결되지 않습니다.

![데스크톱 화면. 왼쪽에는 검색과 목록, 가운데에는 지구본, 오른쪽에는 상세 정보와 기록이 표시됩니다.](screenshots/ux-pro-1280.png)

## 화면 구성

데스크톱에서는 목록과 상세 정보를 지구본 양쪽에 표시합니다. 휴대전화에서는 목록을 먼저 보여 주고 부가 도구를 **더보기**에 모았습니다. 높이가 낮은 가로 화면에서는 검색 조건과 결과를 나란히 배치합니다.

### 모바일 세로 화면과 단축키 도움말

<p>
  <img src="screenshots/ux-final-max-375.png" width="280" alt="모바일에서 검색 범위와 필터, 목록이 지도 위에 표시된 모습">
  <img src="screenshots/ux-final-max-help320.png" width="280" alt="한 글자 단축키 설정과 키별 동작 조건을 설명하는 도움말">
</p>

### 모바일 가로 화면

![더보기를 펼친 가로 화면. 왼쪽에 검색창과 필터, 오른쪽에 결과 목록이 표시됩니다.](screenshots/ux-final-max-open700.png)

## 로컬 실행

[Rustup](https://rustup.rs/)으로 Rust를 설치한 뒤 저장소 루트에서 다음 명령을 실행합니다. 이미 설치된 도구는 해당 단계를 건너뛰어도 됩니다.

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk --locked
trunk serve
```

빌드가 끝나면 [로컬 미리보기](http://127.0.0.1:8765/)를 엽니다. 주소와 포트는 [Trunk.toml](Trunk.toml)에서 변경할 수 있습니다. 서버를 종료하려면 터미널에서 **Ctrl+C**를 누릅니다.

Windows용 [serve.cmd](serve.cmd)는 Rust 도구가 `E:\dev\rust`에 설치된 개발 환경을 기준으로 합니다. 다른 경로에 설치했다면 위의 `trunk serve`를 사용하세요.

### 릴리스 빌드

```sh
trunk build --release
```

정적 파일은 `dist/`에 생성됩니다. 별도 백엔드는 필요하지 않습니다. 웹 폰트는 jsDelivr에서 불러오므로 오프라인에서는 대체 글꼴로 표시될 수 있습니다.

## 검색과 키보드 접근성

| 동작 | 키 |
| --- | --- |
| 검색창으로 이동 | `Ctrl+K` 또는 `⌘K` |
| 탭 사이 이동 | 탭에 초점이 있을 때 `←` · `→` |
| 첫 탭 또는 마지막 탭으로 이동 | 탭에 초점이 있을 때 `Home` · `End` |
| 검색어 지우기 또는 대화상자 닫기 | `Esc` |

탭을 바꿔도 검색어는 유지됩니다. 검색 결과가 없으면 **필터만 해제**해 같은 검색어로 범위를 넓힐 수 있습니다. 상단 **단축키**에서 한 글자 단축키를 끄거나 켤 수 있으며, 설정은 현재 브라우저에 저장됩니다.

## 주요 파일

| 파일 | 역할 |
| --- | --- |
| [src/main.rs](src/main.rs) | Leptos 화면 구성, 앱 상태와 사용자 입력 |
| [src/globe.rs](src/globe.rs) | Canvas 기반 지구본 렌더링 |
| [src/scenario.rs](src/scenario.rs) | 예제 데이터 형식과 유효성 검사 |
| [style.css](style.css) | 색상, 글꼴, 반응형 레이아웃 |
| [rust-toolchain.toml](rust-toolchain.toml) | Rust 도구 체인과 빌드 대상 |
| [screenshots/](screenshots/) | 화면 크기별 캡처와 디자인 검토 이력 |
