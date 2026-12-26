# CLAUDE.md — Claude Project Framework 공개 제품

> 이 repo 는 **Claude Project Framework 의 공개 제품** `project_manager` 다 — Rust 엔진(`crates/`, 실행 파일 `pm`) +
> 데스크톱 관리자(`manager-rs/`) + 방법론(`wiki/pm_role.md`·`roles/`·`testing.md`·`_template`·`domain/`) + 하네스별 출하
> 템플릿(`templates/`). 도그푸딩 **PM 운영**(board·wiki·ADR·roadmap·dev-state)은 별도 PM 홈 repo
> `project_manager_dev` 가 **adopter#0** 로 수행하며, PM 홈의 슬롯(`work/project_manager_<N>`)이 이 repo 의
> working checkout 이다. **엔진은 세션이 잡은 슬롯에서 고치고 `cargo test` 로 검증한다**
> ("고치는 곳 = 테스트하는 곳"). (채택자용 출하 템플릿은 `templates/` 직계 하위의 **모든 타깃** — 현재
> `templates/claude_code/`·`templates/codex/`·`templates/opencode/`·`templates/agy/` —
> 그쪽 CLAUDE.md/AGENTS.md 는 출하 스캐폴드이고, 이 문서는 *엔진 개발자(=PM 세션)* 용이다.)

## 새 세션 부트스트랩

1. **이 문서** → 구성·구조·핵심 규칙 파악.
2. **방법론**(이 repo 안):
   - [`pm_role.md`](.project_manager/wiki/pm_role.md) — PM 의 역할과 판단 기준.
   - [`roles/`](.project_manager/wiki/roles/) — 역할마다의 판단 기준. [`testing.md`](.project_manager/wiki/testing.md) — 시험하는 법.
3. **dev-state(architecture·ADR·roadmap·board·spike)는 PM 홈 `project_manager_dev` 가 소유** — 이
   worktree 의 `.project_manager/wiki/` 에는 없다. 현재-진실 아키텍처/결정이 필요하면 PM 홈
   `.project_manager/wiki/` 의 `architecture.md`(현재-아키텍처 단일 진실·ADR 은 *왜*의 히스토리·충돌 시
   architecture 기준)·`decisions/`(ADR — 상한·목록은 색인 `decisions/README.md`)·`roadmap.md` 를 본다.

## 구조

```
crates/                # Rust 엔진 (pm-cli: 실행 파일 pm, pm-infra, pm-core, pm-pycompat). 출하 파일은 빌드 때 실행 파일에 넣는다
manager-rs/            # 데스크톱 관리자 (자체 작업공간)
.project_manager/
  engine.manifest      # 뿌리 판 manifest (첫 줄은 1.x 갱신기를 멈추는 줄)
  wiki/                # 방법론 원본 (pm_role.md·roles/·testing.md·_template·domain/)
templates/
  claude_code/         # 출하 Claude Code 템플릿 고유 파일 (.claude 설정 + CLAUDE.md + wiki 시작 파일)
  codex/               # 출하 Codex 템플릿 고유 파일 (.codex 어댑터 + AGENTS.md + wiki 시작 파일)
  opencode/            # 출하 opencode 템플릿 고유 파일 (.opencode 어댑터 + AGENTS.md + wiki 시작 파일)
  agy/                 # 출하 agy 템플릿 고유 파일 (AGENTS.md + wiki 시작 파일)
```

## 핵심 규칙 (반드시)

- **엔진은 이 공개 제품 repo(PM 홈에서 세션이 잡은 슬롯)에서 고친다.** 엔진 코드 + `wiki/` 방법론·`_template` 의
  **canonical 단일 진실 = 이 repo**. "고치는 곳 = 테스트하는 곳" — 여기서 고치고 `cargo test` 로 검증한다.
- **출하 원본은 파일마다 하나다.** `templates/<타깃>/` 의 `engine.manifest` 가 뿌리에서 읽는 행(`.claude/skills`, 방법론
  문서 등)의 파일은 뿌리만 고친다. 빌드가 그 글로 타깃의 출하 파일을 만들며(`@render` 행의 모델 값은 설치와 갱신이 채운다), 같은
  자리에 사본이 추적되면 빌드가 실패한다.
- **타깃별로 다른 건 어댑터층뿐** — claude=`.claude/`(훅 설정, 스킬 `pm`·`pm-qa`)+`CLAUDE.md` /
  codex=`.codex/`+`.agents/skills`+`AGENTS.md` / opencode=`.opencode/`(주 에이전트 `pm.md`·플러그인·command)+`AGENTS.md` / agy=`.agents/skills`+`AGENTS.md`.
  엔진은 공유.
- **설계 산출(ADR·roadmap·spike)은 PM 홈 `.project_manager/wiki/`**(decisions/·raw/spikes/·roadmap)에
  둔다 — 이 제품 repo 의 wiki 는 엔진 방법론(pm_role·roles·testing·_template·domain)만.
- **테스트 없이는 끝난 게 아니다.** `cargo test --workspace --locked` 통과가 완료 조건이다.
- **Rust 통합 시험은 crate 마다 실행 파일 하나다**(`crates/<crate>/tests/it.rs`, `Cargo.toml` 의 `autotests = false`). 새 시험
  파일 `tests/<이름>.rs` 는 `tests/it.rs` 에 `mod <이름>;` 을 더해야 빌드된다. 공용 도우미는 `tests/it.rs` 에서 한 번 선언하고
  시험 파일은 `use crate::<도우미>;` 로 쓴다. 하나만 돌리기: `cargo test -p <crate> --test it <이름>::`. 한 프로세스에서 함께
  돌므로 프로세스 전역 상태(환경 변수, 현재 폴더, panic·신호 처리기)를 바꾸지 않고, 시험이 실행할 파일은 `fake_exec` 도우미로
  쓰며, 임시 폴더 이름은 파일마다 다른 머리말로 짓는다. 따로 둘 실행 파일은 `Cargo.toml` 의 `[[test]]` 에 까닭과 함께 적는다.
- **작은 단위 분할 → 단계별 검증 · 최소 변경 · 명시적 풀네임.**

## 의존성

- Rust: `rust-toolchain.toml` 이 정한 판(1.95.0). rustup 이 첫 빌드 때 받는다.
- node: OpenCode 플러그인 시험(`crates/pm-cli/tests/opencode_plugin.rs`)이 PATH 의 `node` 로 플러그인 시험을 돌린다.
  node 가 없으면 그 시험이 실패한다.
- git: 엔진과 시험이 PATH 의 `git` 을 부른다.

## 자주 쓰는 명령

> **PowerShell 5.x 는 `&&` 체이닝 미지원**(ParseError·실측) — `cd X && cmd` 대신 도구의 workdir
> 파라미터나 명령 분리로 실행한다.

```bash
cargo test --workspace --locked                           # 엔진 시험 전체
cargo test -p pm-cli --locked --test it <이름>::           # 통합 시험 파일 하나
cargo build --locked --release -p pm-cli                  # 실행 파일 pm (target/release/pm)
cargo test --manifest-path manager-rs/Cargo.toml --locked # 데스크톱 관리자 시험
```

## 후속 (roadmap 단일 진실)

후속 작업의 단일 진실은 PM 홈(`project_manager_dev`)의 `.project_manager/wiki/roadmap.md` 다 —
**여기에 목록을 복제하지 않는다**(복제본은 반드시 drift 한다).
