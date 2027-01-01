# 관리자 앱 Rust 작업공간 (v2.0.0 전환)

관리자 앱 화면을 Rust(Dioxus 0.7.10, 웹 방식, wasm)로 옮긴 Cargo 작업공간이다. 엔진 작업공간(저장소 뿌리
`Cargo.toml`)과 따로 두어 엔진 시험(`cargo test --workspace`)이 화면 crate 를 빌드하지 않는다. 지금은 Linux x86_64
에서만 화면 빌드와 브라우저 시험이 된다. 관리자 창 실행 파일(패키지 `pm-manager`, 실행 파일 `pm-desktop`)은 Linux(Ubuntu 22.04 이상)와 Windows 에서 빌드한다.

## 구성

| crate | 내용 | 빌드 대상 |
|---|---|---|
| `crates/pm-manager-model` | 뒤쪽 호출 이름·인자·응답 자료형, 상태 판정, 기록 줄, 행 동작 문구(비활성 사유, 강제 닫기 설명, todo 줄), 구성 탭 글 줄(슬롯 브랜치 줄, 검증 칸, 보존 브랜치 사유), 설정 탭 행 만들기와 판정(접기, 스위치, 값 칸 꼴, 압축 한도 글), 질문형 순서, 설정 두 조회 합치기, 갱신 탭 출력 줄 강조와 진행 중 세션 수, 어댑터 파일 상태 이름과 칸 글, 전체 보기 행과 칸, 등록·해제 뒤 조회 대상과 고른 프로젝트, 새 프로젝트 대화의 폴더명과 prefix 확인 여부, 입력 글 앞뒤 공백 빼기, 모듈 줄이 물려받는 값의 글, 일의 진행 나누기, 세션 표의 차례와 색, 끝내기 전의 판정, 이름 바꾸기 창의 명령, 티켓의 거르기와 task 마다의 묶음, 여럿을 옮기고 프리픽스를 바꾸고 버리는 명령, 고치는 명령과 그 답 | 네이티브, wasm |
| `crates/pm-manager-ui` | 화면 컴포넌트, 뒤쪽 호출, 서버 알림·창 보임·경로 입력 창 감싸개, wasm 진입 | wasm (컴포넌트는 네이티브 시험에서도 빌드) |
| `crates/pm-manager` | 관리자 창 실행 파일 `pm-desktop`: 인자(`--registry`, `--port`, `--smoke`, `--version`), 렌더러·화면 판정(Linux GTK, Windows WebView2), 웹뷰 자료 폴더(`<사용자 자료 폴더>/project_manager/desktop/webview`), 뒤쪽 서버 시작과 주소 줄, tao·wry 창과 웹뷰, rfd 폴더 대화(뒤쪽 요청 스레드에서 연다), 창 확인 실행(`--smoke`), Linux 독 아이콘 등록. 화면 산출물(`target/ui-dist`)을 빌드 때 실행 파일에 넣는다(`build.rs`) | 네이티브(Linux, Windows) |
| `crates/pm-manager-backend` | 뒤쪽: 127.0.0.1 HTTP 서버(표준 라이브러리, Host 확인, 손님 표시, 본문 상한), 화면 호출 처리, 프로젝트 키별 쓰기 줄 세우기와 알림 스트림, 등록부, 관리자 옆 pm 하나로 모든 홈 부르기, 화면 산출물 표, 개발용 서버 `pm-manager-serve`, 시험 전용 가짜 pm | 네이티브 |

의존 방향은 `pm-manager-ui -> pm-manager-model`, `pm-manager-backend -> pm-manager-model, pm-core, pm-infra`,
`pm-manager -> pm-manager-backend, pm-core, pm-infra` 이다. 뒤쪽만
엔진 crate 둘(저장소 뿌리 `crates/` 의 `pm-core`, `pm-infra`)을 path 로 쓰고 화면 crate 는 쓰지 않는다. `Cargo.lock` 을 추적하고 모든 명령에
`--locked` 를 준다. 상태 점 판정표(`crates/pm-manager-model/src/status-dots.json`)와 설정 행 규칙표
(`crates/pm-manager-model/src/settings-rows.json`)는 모델 crate 가 `include_str!` 로 읽고, Python 시험(`tests/`)이 같은
파일을 읽는다. 시험 자료(`crates/pm-manager-model/tests/fixtures/status.sample.json`, `conf-keys.sample.json`, `session-list.sample.json`, `ticket-list.sample.json`, `ticket.sample.json`)는 모델·화면
시험이 읽고, 실제 엔진 산출과의 대조는 뒤쪽의 실제 pm 맞대기 시험(`crates/pm-manager-backend/tests/real_pm.rs`, `#[ignore]`,
시험 전용 환경 변수 `PM_BIN` 에 뿌리 작업공간이 빌드한 `pm` 을 준다)이 한다. 키 표 시험 자료는 모듈 문서 `coupon`, `order` 가 든 홈에서 그 `pm` 의
`local-conf --keys --json` 산출을 두 칸 들여쓰기로 저장한 것이고, 엔진 시험(`crates/pm-cli/tests/local_conf_process.rs`)도 통째로 견준다.
세션 목록 시험 자료는 `session list --json` 의 꼴로 쓴 것이고, 칸의 이름과 차례를 엔진 시험(`crates/pm-cli/tests/session_state.rs`)이 견준다. 티켓의 시험 자료 둘은 `ticket_links.rs` 가 견준다. Tailwind 설정(`crates/pm-manager-ui/tailwind.config.js`, 대상은 그 crate 의 `src/**/*.rs`)과
전역 CSS(`crates/pm-manager-ui/global.css`)는 화면 crate 에 있고, 아이콘은 창 crate 의 `crates/pm-manager/assets/` 에 있다(화면은 `icon.svg`,
창 crate 는 `icon-256.png`·`icon.ico`). 창 아이콘은 `icon.ico` 의 64×64 그림을 푼 RGBA 바이트(`crates/pm-manager/assets/icon-64.rgba`)다.

## 개발 PC 에 필요한 것

| 도구 | 쓰는 곳 | 얻는 법 |
|---|---|---|
| Rust 1.95.0 과 `wasm32-unknown-unknown` 대상 | 모든 명령 | 저장소 뿌리 `rust-toolchain.toml` 이 정한다. 처음이면 저장소 뿌리에서 `rustup toolchain install` 을 한 번 실행한다 |
| Firefox, geckodriver | 브라우저 시험 | 시스템 꾸러미. geckodriver 는 `GECKODRIVER` 환경 변수나 PATH 에서 찾는다 |
| WebKitGTK 4.1 개발 파일, pkg-config | 관리자 창 빌드(Linux) | 시스템 꾸러미(Debian 계열 `libwebkit2gtk-4.1-dev`, GTK 3·libsoup 3 을 함께 끌어온다) |
| xvfb(`xvfb-run`) | 창 확인(Linux) | 시스템 꾸러미(Debian 계열 `xvfb`) |

화면 빌드 도구 셋(wasm-bindgen CLI, binaryen 의 wasm-opt, Tailwind 독립 실행 파일)은 화면 빌드·브라우저 시험 명령이
처음 실행될 때 GitHub 릴리즈에서 받아 sha256 을 확인한 뒤 `manager-rs/target/uidev-tools/<도구>-<판>/` 에 둔다.
판·주소·체크섬은 개발 도구 `crates/pm-manager-dev/src/tools.rs` 의 도구 표 한 곳에만 있다. 묶음은 표에 적은 항목만 꺼낸다. 체크섬이 다르거나 표에 없는 플랫폼이면 그 자리에서
실패한다. wasm-bindgen CLI 판은 `Cargo.toml` 의 `wasm-bindgen` crate 판과 같아야 한다.
브라우저 시험은 시험 실행기의 전체 시간 상한(`WASM_BINDGEN_TEST_TIMEOUT`, 초)을 개발 도구가 120초로 정해 넘긴다(사용자
환경의 같은 변수는 쓰지 않는다).

## 명령 (저장소 뿌리에서)

차례대로 돌린다. 창 crate 는 화면 산출물을 넣어 빌드하므로 화면 빌드가 cargo 시험보다 먼저다(산출물이 없으면 `build.rs` 가
빌드를 멈춘다).

```bash
cargo run --manifest-path manager-rs/Cargo.toml --locked -p pm-manager-dev -- build          # 화면 산출물 manager-rs/target/ui-dist/ (매번 지우고 다시 만든다)
cargo test --manifest-path manager-rs/Cargo.toml --workspace --locked   # 판정 단위 시험, 문자열 그리기 시험, 뒤쪽 시험, 창 crate 시험
cargo run --manifest-path manager-rs/Cargo.toml --locked -p pm-manager-dev -- browser-test   # 화면 없는 Firefox 에서 앱·새 프로젝트 대화·탭·행 동작·일의 진행·티켓·세션 표·이름 바꾸기 창·구성 탭·설정 탭·질문형·갱신 탭·어댑터 절·전체 보기 누름 시험 (tests/browser.rs)
cargo run --manifest-path manager-rs/Cargo.toml --locked -p pm-manager-dev -- window-smoke   # 관리자 창 dist 빌드의 창 확인을 가상 화면(xvfb-run -a)과 처음부터 만든 환경에서 (Linux, `--out <폴더>` 면 그 폴더의 릴리즈 자산)
cargo run --manifest-path manager-rs/Cargo.toml --locked -p pm-manager-dev -- dist --out <폴더>   # 이 호스트의 릴리즈 자산 pm-desktop-<대상>(경로 바꿔 넣기)과 <자산>.sha256 한 줄
```

창 확인 장치는 `manager-rs/target/window-smoke/` 를 지우고 다시 만든 임시 HOME·XDG·런타임 폴더만 실행 환경으로 넘긴다(화면·D-Bus
변수를 넘기지 않아 사용자 화면에 창이 뜨지 않는다). 종료 코드 0, 첫 줄 주소, `smoke ok` 줄, 등록부·등록 파일 없음, 웹뷰 자료
폴더 있음, 끝난 뒤 5초 안에 그 프로세스 그룹의 프로세스 0개를 본다.

## 개발용 서버

```bash
cargo run --manifest-path manager-rs/Cargo.toml --locked -p pm-manager-backend --bin pm-manager-serve -- \
    --dist manager-rs/target/ui-dist --registry <등록부 파일> --pm <pm 실행 파일> [--port <번호>]
```

Rust 뒤쪽을 창 없이 띄워 Rust 화면 산출물을 낸다. 등록부는 `--registry` 로 준 파일만 쓰므로 사용자 등록부를 건드리지 않는다.
표준 출력 첫 줄이 `관리자 주소: http://127.0.0.1:<포트>` 이고 신호(Ctrl+C 등)로 끝난다. 폴더 고르기 대화는 없다(창 손님이
불러도 거절한다). 등록한 홈의 현황·설정·명령과 새 프로젝트는 모두 `--pm` 으로 준 pm 하나를 부른다(관리자 창에서는 실행 파일 옆
pm 하나다. 개발 빌드 폴더에는 옆 pm 이 없어 따로 준다). 창은 `pm-desktop`(아래 절)이다.

## 관리자 창

```bash
cargo build --manifest-path manager-rs/Cargo.toml --locked --profile dist -p pm-manager   # manager-rs/target/dist/pm-desktop
```

`pm-desktop [--registry <등록부 파일>] [--port <번호>] [--smoke] [--version]`. 표준 출력 첫 줄이 주소 줄이고 그 주소를 창과
브라우저가 함께 쓴다. 종료 코드는 0(창을 닫음, 창 확인 통과, `--version`, `--help`), 1(Linux 화면 없음, 자료 폴더를 정하지 못함,
서버·창·웹뷰 실패, 창 확인 실패), 2(인자 오류), 3(Windows WebView2 런타임 없음)이다. Linux 창 실행은 독 아이콘용
`<사용자 자료 폴더>/applications/pm-manager.desktop`(실행 명령은 옆 pm 의 `pm desktop`, 이름은 1.x 와 같아 독 고정이 이어진다)과
아이콘 파일을 둔다(옆 pm 이 없거나 쓰지 못하면 경고 한 줄 뒤 등록 없이 창을 연다). `dist` 프로필은 release 에 기호 지우기를 더한 것이다.
`--version` 은 `pm-desktop <판> (<커밋 40자>)` 이고(커밋은 빌드한 checkout, `crates/pm-cli/build_commit.rs`), `pm desktop` 이 이 줄을 그
pm 의 정체와 맞댄다.

개발 빌드의 pm 은 릴리즈에 같은 빌드의 자산이 없어 `pm desktop` 이 받지 못한다(`[중단]` 과 개발 빌드 안내). 같은 checkout 에서
위 명령으로 빌드한 `manager-rs/target/dist/pm-desktop`(Windows `pm-desktop.exe`)을 그 pm 과 같은 폴더에 `pm-desktop` 이름으로 두고
`pm desktop` 을 다시 실행한다. 기록은 `<사용자 자료 폴더>/project_manager/desktop/desktop.log` 다.

뒤쪽 시험(`cargo test --manifest-path manager-rs/Cargo.toml --locked -p pm-manager-backend`)은 시험 전용 실행 파일
`pm-manager-fake-pm` 을 시험 서버의 pm 자리(시험 폴더 `desktop/pm`)에 하드 링크로 두고 모든 시험 홈을 그 하나로 부른다(대본은
`--home` 값으로 고른다). 개발용 서버와 가짜 pm 은 예제가 아니라 실행 파일이라
시험 이름 거르개나 `--test` 로 골라 돌려도 함께 빌드된다.
