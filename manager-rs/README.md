# 관리자 앱 Rust 작업공간 (v2.0.0 전환)

관리자 앱 화면을 Rust(Dioxus 0.7.10, 웹 방식, wasm)로 옮긴 Cargo 작업공간이다. 엔진 작업공간(저장소 뿌리
`Cargo.toml`)과 따로 두어 엔진 시험(`cargo test --workspace`)이 화면 crate 를 빌드하지 않는다. 지금은 Linux x86_64
에서만 화면 빌드와 브라우저 시험이 된다.

## 구성

| crate | 내용 | 빌드 대상 |
|---|---|---|
| `crates/pm-manager-model` | 뒤쪽 호출 이름·인자·응답 자료형, 상태 판정, 기록 줄, 행 동작 문구(비활성 사유, 강제 닫기 설명, todo 줄), 구성 탭 글 줄(슬롯 브랜치 줄, 검증 칸, 보존 브랜치 사유), 설정 탭 행 만들기와 판정(접기, 스위치, 값 칸 꼴, 압축 한도 글), 질문형 순서, 설정 두 조회 합치기, 갱신 탭 출력 줄 강조와 진행 중 세션 수, 어댑터 파일 상태 이름과 칸 글, 전체 보기 행과 칸, 등록·해제 뒤 조회 대상과 고른 프로젝트, 새 프로젝트 대화의 폴더명과 prefix 확인 여부, 입력 글 앞뒤 공백 빼기 | 네이티브, wasm |
| `crates/pm-manager-ui` | 화면 컴포넌트, 뒤쪽 호출, 서버 알림·창 보임·경로 입력 창 감싸개, wasm 진입 | wasm (컴포넌트는 네이티브 시험에서도 빌드) |

의존 방향은 `pm-manager-ui -> pm-manager-model` 이고 엔진 crate 는 쓰지 않는다. `Cargo.lock` 을 추적하고 모든 명령에
`--locked` 를 준다. 상태 점 판정표(`crates/pm-manager-model/src/status-dots.json`)와 설정 행 규칙표
(`crates/pm-manager-model/src/settings-rows.json`)는 모델 crate 가 `include_str!` 로 읽고, Python 시험(`tests/`)이 같은
파일을 읽는다. 시험 자료(`crates/pm-manager-model/tests/fixtures/status.sample.json`, `conf-keys.sample.json`)는 모델·화면
시험과 Python 시험이 함께 읽는다. Tailwind 설정(`crates/pm-manager-ui/tailwind.config.js`, 대상은 그 crate 의 `src/**/*.rs`)과
전역 CSS(`crates/pm-manager-ui/global.css`)는 화면 crate 에 있고, 아이콘은 `manager/assets/icon.svg` 를 읽기만 한다.

## 개발 PC 에 필요한 것

| 도구 | 쓰는 곳 | 얻는 법 |
|---|---|---|
| Rust 1.95.0 과 `wasm32-unknown-unknown` 대상 | 모든 명령 | 저장소 뿌리 `rust-toolchain.toml` 이 정한다. 처음이면 저장소 뿌리에서 `rustup toolchain install` 을 한 번 실행한다 |
| Python 3.11 이상 | 화면 빌드, 브라우저 시험, 시험용 진입 | 표준 라이브러리만 쓴다 |
| Firefox, geckodriver | 브라우저 시험 | 시스템 꾸러미. geckodriver 는 `GECKODRIVER` 환경 변수나 PATH 에서 찾는다 |

화면 빌드 도구 셋(wasm-bindgen CLI, binaryen 의 wasm-opt, Tailwind 독립 실행 파일)은 화면 빌드·브라우저 시험 명령이
처음 실행될 때 GitHub 릴리즈에서 받아 sha256 을 확인한 뒤 `manager-rs/target/uidev-tools/<도구>-<판>/` 에 둔다.
판·주소·체크섬은 `tools/uidev/ui.py` 의 `TOOLS` 표 한 곳에만 있다. 체크섬이 다르거나 표에 없는 플랫폼이면 그 자리에서
실패한다. wasm-bindgen CLI 판은 `Cargo.toml` 의 `wasm-bindgen` crate 판과 같아야 한다.
브라우저 시험은 시험 실행기의 전체 시간 상한(`WASM_BINDGEN_TEST_TIMEOUT`, 초)을 `ui.py` 가 120초로 정해 넘긴다(사용자
환경의 같은 변수는 쓰지 않는다).

## 명령 (저장소 뿌리에서)

```bash
cargo test --manifest-path manager-rs/Cargo.toml --workspace --locked   # 판정 단위 시험, 문자열 그리기 시험
python3 tools/uidev/ui.py build          # 화면 산출물 manager-rs/target/ui-dist/ (매번 지우고 다시 만든다)
python3 tools/uidev/ui.py browser-test   # 화면 없는 Firefox 에서 앱·새 프로젝트 대화·탭·행 동작·구성 탭·설정 탭·질문형·갱신 탭·어댑터 절·전체 보기 누름 시험 (tests/browser.rs)
```

## 시험용 진입

```bash
python3 tools/uidev/serve.py --dist manager-rs/target/ui-dist --registry <등록부 파일> [--port <번호>]
```

관리자 Python 뒤쪽(`manager/server.py`, `manager/bridge.py`)을 창 없이 띄워 Rust 화면을 붙인다. 등록부는 `--registry` 로
준 파일만 쓰므로 사용자 등록부를 건드리지 않는다. 표준 출력 첫 줄이 `관리자 주소: http://127.0.0.1:<포트>` 이고
SIGTERM·SIGINT 로 끝난다(Linux·macOS 전용). 뒤쪽을 Rust 로 옮기는 티켓(BE-1) 전까지 Rust 화면을 Python 뒤쪽에 붙여 보는
자리는 이 진입 하나다(`python3 -m manager` 의 창과 `manager/build.py` 는 BE-3·BE-4 가 Rust 화면으로 바꾼다).
