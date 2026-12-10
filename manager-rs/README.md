# 관리자 앱 Rust 작업공간 (v2.0.0 전환)

관리자 앱 화면을 Rust(Dioxus 0.7.10, 웹 방식, wasm)로 옮기는 Cargo 작업공간이다. 엔진 작업공간(저장소 뿌리
`Cargo.toml`)과 따로 두어 엔진 시험(`cargo test --workspace`)이 화면 crate 를 빌드하지 않는다. 지금은 Linux x86_64
에서만 화면 빌드와 브라우저 시험이 된다.

## 구성

| crate | 내용 | 빌드 대상 |
|---|---|---|
| `crates/pm-manager-model` | 뒤쪽 호출 이름·인자·응답 자료형, 상태 판정, 기록 줄, 행 동작 문구(비활성 사유, 강제 닫기 설명, todo 줄), 구성 탭 글 줄(슬롯 브랜치 줄, 검증 칸, 보존 브랜치 사유), 설정 탭 행 만들기와 판정(접기, 스위치, 값 칸 꼴, 압축 한도 글), 질문형 순서, 설정 두 조회 합치기, 갱신 탭 출력 줄 강조와 진행 중 세션 수, 어댑터 파일 상태 이름과 칸 글, 전체 보기 행과 칸 | 네이티브, wasm |
| `crates/pm-manager-ui` | 화면 컴포넌트, 뒤쪽 호출, wasm 진입 | wasm (컴포넌트는 네이티브 시험에서도 빌드) |

의존 방향은 `pm-manager-ui -> pm-manager-model` 이고 엔진 crate 는 쓰지 않는다. `Cargo.lock` 을 추적하고 모든 명령에
`--locked` 를 준다. 상태 점 판정표(`manager/ui/src/lib/status-dots.json`), 설정 행 규칙표(`manager/ui/src/lib/settings-rows.json`),
시험 자료(`manager/ui/src/fixtures/status.sample.json`, `manager/ui/src/fixtures/conf-keys.sample.json`), Tailwind 설정(`manager/ui/tailwind.config.js`), 전역 CSS
(`manager/ui/src/index.css`), 아이콘(`manager/assets/icon.svg`)은 TypeScript 화면의 파일을 읽기만 한다.

## 개발 PC 에 필요한 것

| 도구 | 쓰는 곳 | 얻는 법 |
|---|---|---|
| Rust 1.95.0 과 `wasm32-unknown-unknown` 대상 | 모든 명령 | 저장소 뿌리 `rust-toolchain.toml` 이 정한다. 처음이면 저장소 뿌리에서 `rustup toolchain install` 을 한 번 실행한다 |
| Python 3.11 이상 | 화면 빌드, 브라우저 시험, 시험용 진입, 구조 비교 | 표준 라이브러리만 쓴다 |
| Firefox, geckodriver | 브라우저 시험 | 시스템 꾸러미. geckodriver 는 `GECKODRIVER` 환경 변수나 PATH 에서 찾는다 |
| Node 22, npm, Google Chrome | 구조 비교 | 시스템 꾸러미. Chrome 자리는 `--chrome` 으로 바꾼다(기본 `/usr/bin/google-chrome`) |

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
python3 tools/uidev/ui.py browser-test   # 화면 없는 Firefox 에서 탭·행 동작·구성 탭·설정 탭·질문형·갱신 탭·어댑터 절·전체 보기 누름 시험 (tests/browser.rs)
python3 tools/uidev/compare.py           # React 화면과의 구조 비교 (로컬 전용, 마지막 줄 "구조 비교 결과: 같음")
```

구조 비교는 화면 빌드를 먼저 하고, 임시 작업 폴더(`--work <없는 폴더>` 로 자리를 정하면 끝나도 남는다)에 시험 홈 둘
(`homes/`, 홈 A 에는 아이들·readonly 슬롯과 둘째 task `t2` 를 더한다)과 그 둘만 적힌 등록부를 만든다. 두 홈이 받는
원본은 작업 폴더 안 저장소(`upstream/`. 이 저장소 HEAD 를 clone 해 엔진 판 하나 올림과 codex 설정 한 줄 바꿈을 커밋하고
그 판으로 태그를 단 것)로 돌린 뒤 홈의 처음 상태를 `homes-initial/` 에 복사해 둔다. 각본(`tools/uidev/scenarios/*.json`)
마다, 화면마다 시험 홈을 처음 상태로 되돌리고(같은 자리라 화면에 보이는 경로가 같다) 같은 Python 뒤쪽에서 각본의
동작(누름, 고르기, 입력, 가운데 탭 고르기, 글이나 이름표로 찾은 단추 누름(표의 한 행 안으로 좁힐 수 있다), 체크 칸
누름. 입력은 칸의 글을 바꾼다)을 한 뒤, 단계마다 React 화면과 Rust 화면의 `data-testid` 요소(단추 꺼짐과 체크 여부
포함), 탭 상태, 이름표를 단 입력 칸, `/api` 호출을 비교한다. 쓰기 호출(`run`, `conf_save`, `conf_reset`,
`upstream_set`, `update_apply`, `adapter_accept`)은 순서까지 비교한다. 행 동작·구성 탭·설정 탭·갱신 탭 각본은 시험 홈에
실제로 쓰고, repo 추가는 시험 홈 A 옆의 원본 저장소(`homes/A-code.git`)를, 갱신은 작업 폴더 안 원본(`upstream/`)을
쓴다(네트워크 너머 저장소를 쓰지 않는다). 창을 띄우지 않고 작업 폴더 안의 임시 프로필, npm 설정 파일, npm 캐시만 쓴다.

## 시험용 진입

```bash
python3 tools/uidev/serve.py --dist <화면 산출물 폴더> --registry <등록부 파일> [--port <번호>]
```

관리자 Python 뒤쪽(`manager/server.py`, `manager/bridge.py`)을 창 없이 띄운다. 등록부는 `--registry` 로 준 파일만
쓰므로 사용자 등록부를 건드리지 않는다. 표준 출력 첫 줄이 `관리자 주소: http://127.0.0.1:<포트>` 이고 SIGTERM·SIGINT
로 끝난다(Linux·macOS 전용). 사람이 화면을 볼 때는 `compare.py --work <폴더>` 로 시험 홈과 등록부를 남긴 뒤
`serve.py --dist manager-rs/target/ui-dist --registry <폴더>/registry/projects.json` 을 띄우고 주소를 브라우저로 연다.
남긴 시험 홈은 마지막 각본을 누른 뒤의 상태이고, 처음 상태는 `<폴더>/homes-initial/` 에 있다.

## 전환 기간 파일

TypeScript 화면을 지우는 화면 티켓(UI-6)에서 함께 지운다: `tools/uidev/serve.py`, `tools/uidev/compare.py`,
`tools/uidev/scenarios/`, `tools/uidev/node/`(구조 뽑기 Node 스크립트, puppeteer-core 26.0.0). 그때 판정표 JSON·설정 행
규칙표·시험 자료·Tailwind 설정·전역 CSS 는 이 작업공간으로 옮긴다.
