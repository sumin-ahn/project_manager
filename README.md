# Project Manager Framework

LLM 코딩 에이전트의 작업을 대화가 아니라 repo 안의 `board/wiki/log/ADR/domain`에 영속화해,
Claude Code·opencode·codex가 같은 프로젝트를 안전하게 이어받고 병렬로 진행하게 하는
harness-neutral PM 운영 프레임워크다.

실행 환경은 **Python 3.11 이상**이 필요하다(`tomllib` 표준 라이브러리가 지배 제약). opencode 하네스는
**opencode 2.3.0 이상**(npm 패키지 `@opencode/cli`)이 필요하다(설치는 [`templates/opencode/README.md`](templates/opencode/README.md)).

v2.0.0 엔진(`pm` 실행 파일)은 **git 2.25.1 이상**에서 돈다. 지원 OS 는 엔진이 Ubuntu 20.04 이상과 Windows,
관리자 앱이 Ubuntu 22.04 이상과 Windows 이며 macOS 판은 내지 않는다. 작업 폴더의 폴더 제한(`--folders`)만
git 2.36 이상이 필요하다.

LLM 으로 하루짜리 수정은 쉽게 끝난다. 문제는 며칠짜리 프로젝트다. 세션이 compaction 되고,
어제의 결정이 사라지고, 여러 에이전트가 같은 파일을 고치며, 만든 주체가 스스로 검토한다.
이 프레임워크는 그 문제를 더 긴 프롬프트가 아니라 파일로 남는 운영 구조로 푼다.

실전 멀티-에이전트 프로젝트에서 260개 이상의 ticket 과 70개 이상의 ADR 을 거치며 다듬은
운영 방식을 도메인 무관 템플릿으로 추출했다.

이 문서는 사람을 위한 개요다. 에이전트의 진입점은 [`CLAUDE.md`](CLAUDE.md)(Claude Code) 와
`AGENTS.md`(opencode·codex) 이고, 세부 절차는 [`docs/`](docs/) 와 각 타깃 README 에 있다.

---

## 해결하는 문제

며칠짜리 LLM 프로젝트가 깨지는 근본 원인은 프로젝트 상태가 대화와 한 실행 환경 안에 갇혀 있기
때문이다. compaction 때 결정 근거가 사라지고, 한 하네스의 토큰·출력·권한 한계가 전체 작업을
멈추며, 병렬 세션은 소유권 없이 충돌하고, 구현한 세션이 스스로 검토하게 된다.

```mermaid
flowchart TB
    Context["세션 단절<br/>compaction · 결정 유실"]
    Harness["하네스 종속<br/>토큰 · 출력 · 권한 · 장애"]
    Parallel["병렬 충돌<br/>작업 소유와 검토 경계 부재"]
    Risk["프로젝트 상태가<br/>대화 안에만 존재"]
    Persist["repo 안의 지속층<br/>board · wiki · log · ADR · domain"]
    Outcome["세션과 하네스가 바뀌어도<br/>같은 작업을 안전하게 이어감"]

    Context --> Risk
    Harness --> Risk
    Parallel --> Risk
    Risk ==>|"상태와 절차를 밖으로"| Persist --> Outcome
```

opencode 의 대용량 응답 잘림과 startup stall, Claude Code 의 컨텍스트 임계와 권한·훅 차이는
이 문제가 실제 하네스마다 다른 형태로 드러나는 사례다. 프레임워크는 이를 더 긴 프롬프트가 아니라
파일로 남는 상태, 역할 분리, 하네스별 안전장치로 다룬다.

---

## 무엇이 다른가

많은 도구는 agent 를 더 잘 실행하는 데 집중한다. 이 프레임워크는 실행 도구가 아니라, 여러
하네스가 같이 읽고 이어받을 수 있는 프로젝트 운영층을 repo 안에 둔다.

| 보통의 agent 실행 도구 | 이 프레임워크 |
|---|---|
| 특정 제품이나 하네스의 session 이 중심 | repo 안의 PM 홈이 중심 |
| 작업 흐름이 UI/대화 기록에 남음 | board/wiki/log/ADR/domain 파일에 남음 |
| agent 를 실행하고 결과를 받음 | PM 이 ticket 을 쪼개고, 역할을 위임하고, 검토와 핸드오프를 남김 |
| 한 도구의 장애·토큰·권한 모델에 묶이기 쉬움 | Claude Code, opencode, codex 가 같은 상태를 공유해 교차 사용 |
| 병렬 실행은 가능해도 소유·인계 규칙은 별도 설계 필요 | claim, task, slot, readonly slot, handoff 가 기본 운영 규칙 |

즉, agent 를 대체하거나 실행하는 제품이 아니라 agent 들이 오래 함께 일할 수 있게 만드는
repo-native 운영층이다.

---

## 구성

repo 안 PM 홈은 다섯 가지 부품으로 구성된다. 모두 도메인과 하네스에 독립적이라 기존 프로젝트에
그대로 이식할 수 있다.

```mermaid
flowchart TB
    Skills["PM 스킬<br/>bootstrap · claim · finish · handoff"]
    PM["역할 분리<br/>PM · researcher · architect<br/>developer · code-reviewer"]
    Board["Ticket 보드<br/>할 일 · 소유 · 의존성 · 상태"]
    Wiki["문서 위키<br/>architecture · domain · ADR · log"]
    Slots["Worktree slot<br/>병렬 작업 실행 경계"]

    Skills -->|반복 절차 자동화| PM
    PM -->|발행 · claim · 위임| Board
    PM -->|결정 · 지식 · 인계| Wiki
    Board -->|작업 위치 배정| Slots
```

---

## 빠른 시작

도입이 끝난 프로젝트에서 사용자가 기억할 명령은 두 개다. 세션을 열 때 `/pm-bootstrap --task <task>`,
넘길 때 `/pm-handoff`. 그 사이의 ticket 발행, claim, slot 대여, 위임, 검토, finish 는 PM 에게
자연어로 말하면 된다.

| 순간 | 사용자가 하는 일 |
|---|---|
| 세션 시작 | `/pm-bootstrap --task <task>` 로 그 작업 흐름을 열고 현재 상태와 다음 선택지를 받는다. |
| 작업 중 | "티켓 만들어줘", "4번 slot 받아줘", "developer 에게 맡기고 검토해줘"처럼 말한다. |
| 세션 교대 | `/pm-handoff` 로 다음 세션이 이어받을 기록을 남긴다. |

### 1. 세션 열고 부트스트랩하기

새 프로젝트 폴더에서 `claude`, `opencode`, `codex` 중 원하는 하네스를 실행한 뒤 이 세션이 맡을
작업 이름(task)을 준다. 처음 쓰는 이름이면 새로 만든다:

```text
/pm-bootstrap --task <task>
```

그러면 PM 세션이 board, git, 최근 log, 남은 작업을 읽고 다음 선택지를 제안한다.
사람이 `board.py` 플래그나 slot 명령을 외울 필요는 없다. 반복 절차는 PM 스킬과 엔진이 감싼다.

### 2. 자연어로 일 시키기

예를 들어:

```text
결제 취소가 두 번 청구되는 버그를 티켓으로 만들어줘.
```

```text
그 티켓 developer 에게 위임하고, 끝나면 reviewer 로 검토까지 돌려줘.
```

PM 은 ticket 을 발행하고, 필요하면 설계 spike 나 ADR 로 결정을 남기고, 구현과 검토를 분리해서
진행한다.

### 3. 다음 세션에 넘기기

```text
/pm-handoff
```

이 사용자 메시지가 핸드오프의 명시 지시다. 스킬은 메시지에서 승인된 task/slot 대상값을 backbone의
`--user-ack <값>`으로 그대로 전달하며, 세션이 승인값을 만들거나 자동 부착하지 않는다.

세션을 마칠 때는 다음 세션이 이어받을 산출물, 결정, 남은 작업, 테스트와 git 상태가 파일로
남는다. 프레임워크를 처음 넣는 절차는 아래 [도입과 엔진 관리](#도입과-엔진-관리)에 분리했다.
이 간단한 사용감 뒤에서는 다음 라이프사이클이 반복된다.

---

## 세션 라이프사이클

한 PM 세션은 부트스트랩으로 시작한다. 그 뒤에는 ticket 을 하나 처리하고 바로 끝날 수도 있고,
남은 컨텍스트가 충분하면 다음 ticket 으로 이어 갈 수도 있다. 세션을 넘겨야 할 때만 핸드오프를
남긴다.

```mermaid
flowchart TB
    Start["세션 시작<br/>claude / opencode / codex"]
    Boot["/pm-bootstrap<br/>board · git · log · 남은 작업"]
    Pick["다음 작업 선택<br/>open ticket · 사용자 요청"]
    Claim["claim<br/>한 세션이 소유"]
    Plan["PM 계획<br/>DoD · touches · 위임 경계"]
    Research["architect<br/>경계 · 필수 테스트 계약"]
    Dev["developer 위임<br/>코드 · 테스트 · domain 갱신"]
    Review["code-reviewer 검토<br/>generate ≠ evaluate"]
    Fix["fix<br/>수정 계약 · 추가 회귀 · 검증 명령"]
    Capture["지식 채록<br/>domain capture · ADR · log"]
    Finish["finish / qa<br/>테스트 · lint · ticket done"]
    Continue{"계속 진행?"}
    Handoff["/pm-handoff<br/>다음 세션이 이어받을 기록"]

    Start --> Boot --> Pick --> Claim --> Plan --> Research --> Dev --> Review
    Review --> Fix --> Capture --> Finish --> Continue
    Continue -->|다음 작업| Pick
    Continue -->|세션 종료 · ctx 임계| Handoff
    Pick -. 새 이슈 .-> New["ticket 발행<br/>draft → open"]
    New --> Claim
    Research -. 설계 불확실 .-> Spike["spike / ADR<br/>옵션 합의 · 결정 기록"]
    Spike --> Dev
    Plan -. 바로 구현 가능 .-> Dev
    Fix -. 실패 .-> Stop["티켓 정지<br/>사용자에게 근거 보고"]
```

세션 안에서 자주 갈라지는 작업은 네 종류다.

| 상황 | 보통 하는 일 | 남는 기록 |
|---|---|---|
| 바로 구현 가능한 일 | ticket claim → architect → developer → reviewer → fix → finish | ticket done, log |
| 사실 확인이 필요한 일 | researcher 로 읽기 조사 → PM 이 종합 | log, domain research |
| 설계 결정이 필요한 일 | spike 로 옵션 합의 → ADR 발행 → 구현 ticket 분할 | spike, ADR, ticket |
| 작업 중 배운 지식 | 관련 `covers:` domain 페이지 갱신 | domain page, stale 해소 |

---

## 작업을 영속시키는 방식

이 프레임워크의 핵심 가치는 "긴 대화를 오래 붙잡는 것"이 아니라, 어느 세션이 끝나도 다음
세션이 같은 작업을 이어받을 수 있게 만드는 것이다. PM 세션은 진행 중인 판단을 대화 안에만
두지 않고, board, wiki, log, per-slot state 에 나눠 남긴다. 다음 세션은 `/pm-bootstrap` 으로
그 파일들을 다시 읽고 현재 작업 상태를 복원한다.

```mermaid
flowchart TB
    Work["작업 중<br/>ticket · 코드 · 결정 · 새로 배운 지식"]
    Capture["상태 채록<br/>ticket 상태 · domain · ADR · status"]
    Handoff["/pm-handoff<br/>다음 세션용 요약 생성"]
    Files["세션 밖 지속 파일<br/>board · wiki · log · pm_state"]
    Boot["/pm-bootstrap<br/>board/git/log/남은 작업 로드"]
    Next["다음 PM 세션<br/>이어 할 ticket 선택"]

    Work --> Capture --> Handoff --> Files
    Files --> Boot --> Next
    Next --> Work
```

핸드오프와 부트스트랩은 서로 맞물린다. 앞 세션이 판단에 필요한 근거를 남기면, 다음 세션은 기억이나
긴 대화 요약이 아니라 저장된 현재 상태에서 시작한다.

| `/pm-handoff` 가 남기는 것 | `/pm-bootstrap` 이 인계받는 것 |
|---|---|
| 이번 세션 산출물과 완료·진행·막힌 ticket | board 의 open·claimed·blocked·done 상태 |
| 남은 작업과 권장 다음 액션 | pm_state 와 마지막 handoff 의 남은 작업 |
| 결정 근거, 사용자 판단, domain·ADR 갱신점 | AGENTS/CLAUDE, pm_role, architecture 의 운영·설계 기준 |
| 바뀐 슬롯의 검증 상태, lint, branch, dirty, 최근 commit | git 상태와 슬롯별 검증 방법·최근 회귀 기록 상태 |
| 다음 세션용 인계 요약 | 현재 요약, 후보 작업, 사용자에게 물을 결정 |

사람은 시작과 교대 명령만 호출한다. 그 사이에는 "티켓 잡아줘", "developer 에게 맡겨줘",
"reviewer 로 검토해줘", "domain 에 남겨줘"처럼 요청하면 스킬과 엔진이 의존성 검사, claim,
위임 프롬프트, 테스트, 완료 기록과 지식 채록을 실행한다.

그래서 작업의 단위는 "한 대화"가 아니라 "파일에 남은 ticket 과 인계 상태"가 된다. Claude Code,
opencode, codex 중 어느 하네스로 다음 세션을 열어도 같은 board/wiki/log 를 읽기 때문에 이어받는
기준이 같다.

---

## 작업 흐름

한 묶음에서 PM 은 researcher, architect, developer, code-reviewer 네 역할에 일을 나눠 주고
결과를 종합한다. 발표에서는 한 그림에 모두 넣기보다 유즈케이스별로 보면 이해하기 쉽다.

**조사만 필요한 경우**

```mermaid
sequenceDiagram
    actor U as 사람
    participant PM as PM 세션
    participant Res as researcher
    U->>PM: "이 흐름이 실제로 어떻게 동작하는지 파악해줘"
    PM->>Res: 관련 코드 · 로그 · 문서 read-only 조사
    Res-->>PM: 사실 요약 · 위험 지점 · 참고 파일
    PM-->>U: 판단 가능한 요약과 다음 선택지
```

**설계 결정이 필요한 경우**

```mermaid
sequenceDiagram
    actor U as 사람
    participant PM as PM 세션
    participant Arch as architect
    U->>PM: "이 구조를 어떻게 바꿀지 설계해줘"
    PM->>Arch: 제약 · 현행 구조 · 목표 전달
    Arch-->>PM: 옵션 · trade-off · 권고안 · ADR/spike 초안
    PM-->>U: 선택지 제시 · 결정 요청
```

**구현과 검토가 필요한 경우**

```mermaid
sequenceDiagram
    actor U as 사람
    participant PM as PM 세션
    participant Dev as developer
    participant Rev as code-reviewer
    U->>PM: "이 버그를 ticket 으로 잡고 고쳐줘"
    PM->>PM: ticket 발행 · claim
    PM->>Dev: 구현 위임 (DoD · touches · 결정 포함)
    Dev-->>PM: 코드 + 테스트
    PM->>Rev: 독립 검토 (generate ≠ evaluate)
    Rev-->>PM: 승인 / must-fix
    PM-->>U: 묶음 완료 보고
```

**작업 중 배운 것을 남기는 경우**

```mermaid
sequenceDiagram
    participant PM as PM 세션
    participant Wiki as domain / ADR / log
    PM->>Wiki: 코드 이해는 domain page 에 채록
    PM->>Wiki: 결정 근거는 ADR 로 기록
    PM->>Wiki: 세션 연속성은 log/handoff 에 기록
    Wiki-->>PM: 다음 세션의 복원 지점
```

---

## Task 와 Slot

여기까지가 한 세션의 기본 흐름이다. 여러 세션이나 여러 repo 를 동시에 굴릴 때는 task 와 slot 으로
작업 흐름과 실제 코드 작업공간을 분리한다.

여러 repo 를 하나의 PM 홈(공유 보드와 위키)에 묶어 여러 세션이 같이 쓸 수 있다. 혼자 한 repo 만
쓰면 슬롯 1개짜리 홈이 되고 별도 설정이 필요 없다. 사용자는 보통 "4번
slot 받아서 doc task 로 작업하자"처럼 말하면 되고, PM 이 slot 대여와 보드 귀속을 처리한다.
상세는 [`docs/multi-repo.md`](docs/multi-repo.md)에 있다.

이때 용어가 둘 있다.

- **slot**: 실제 코드 작업공간이다. `work/<repo>_<N>` 형태의 git worktree 로 만들어지고,
  한 세션이나 task 가 빌려 쓴다.
- **task**: 사람이 붙이는 작업 흐름 이름이다. `doc`, `release`, `main` 처럼 부를 수 있고,
  slot 과 독립적이다. task 는 필요할 때 slot 을 빌리고, 끝나면 반납한다.

```mermaid
flowchart TB
    Home["PM 홈<br/>공유 board · wiki · engine"]
    Repo["repo<br/>project_manager / app / api"]
    Pool["worktree slot 풀<br/>work/repo_1 · work/repo_2 · ..."]
    SlotDoc["work slot 4<br/>doc task 가 배타 대여"]
    SlotRelease["work slot 1<br/>release task 가 배타 대여"]
    SlotRead["readonly slot<br/>detached<br/>여러 task 가 공유 읽기"]
    TaskA["task: doc<br/>README 발표 작업"]
    TaskB["task: release<br/>릴리즈 검증"]
    BoardView["ticket 렌즈<br/>기본: 자기 task/slot"]
    AllView["명시 전체 보기<br/>PM 에게 요청"]

    Home -->|repo 등록| Repo
    Repo -->|worktree add| Pool
    Pool --> SlotDoc
    Pool --> SlotRelease
    Pool --> SlotRead
    TaskA -->|alloc / release| SlotDoc
    TaskB -->|alloc / release| SlotRelease
    SlotRead -. 참고 .-> TaskA
    SlotRead -. 참고 .-> TaskB
    TaskA --> BoardView
    TaskB --> BoardView
    BoardView -. 필요할 때만 .-> AllView
    BoardView --> Home
```

slot 을 새로 만드는 것은 코드 checkout 을 추가하는 물리 작업이라 사용자가 명시적으로 승인한다.
하지만 대여, 반납, task 종료, ticket prefix 같은 일상 조작은 보통 PM 에게 자연어로 요청한다.

```text
4번 slot 받아서 doc task 로 README 작업하자.
작업 끝났으면 doc task slot 반납까지 정리해줘.
```

세션은 부트스트랩할 때 task 이름을 준다. "나는 이 작업 흐름의 PM" 이라고 선언하는 것이고,
이후 그 세션의 작업 위치와 보드 조작 귀속은 그 task 가 빌린 slot 으로 잡힌다:

```text
/pm-bootstrap --task doc
```

코드를 읽기만 할 기준면이 필요하면 readonly slot 을 만든다. readonly slot 은 detached HEAD 이고,
배타 대여 대상이 아니다. research, release live-test 기준면, 추가 리뷰 경로 핀처럼 "읽는 슬롯"으로
쓴다. 생성도 PM 에게 요청하면 물리 작업임을 확인받은 뒤 진행한다:

```text
repo-a의 최신 main을 함께 볼 readonly slot 만들어줘.
```

---

## 다른 사람·다른 세션과 작업할 때

공유 보드와 위키를 쓰면 여러 세션이 같은 프로젝트를 동시에 볼 수 있다. 안전하게 굴리는 기준은
간단하다.

먼저 경계를 나눈다. 내 slot 과 task lease 는 내 작업 실행 경계이고, board/wiki 는 공유 지식
경계다. 다른 사람의 ticket 과 slot 은 기본 렌즈에 섞이지 않고, 전체 상황을 볼 때만 명시적으로
넓힌다.

```mermaid
flowchart TB
    subgraph Mine["내 작업 경계"]
        MyTask["task=docs"]
        MySlot["slot 4<br/>내가 빌린 worktree"]
        MyTickets["기본 ticket 렌즈<br/>내 task/slot claim"]
    end

    subgraph Shared["공유되는 것"]
        Board["board<br/>ticket 상태"]
        Wiki["wiki<br/>architecture · domain · ADR · log"]
        Readonly["readonly slot<br/>공유 읽기 기준면"]
    end

    subgraph Others["다른 사람·다른 세션"]
        OtherTask["task=main"]
        OtherSlot["slot 1"]
        OtherTickets["다른 claim"]
    end

    MyTask --> MySlot
    MyTask --> MyTickets
    MyTickets --> Board
    MyTask -->|배운 지식 기록| Wiki
    Readonly -. 읽기만 .-> MyTask
    Readonly -. 읽기만 .-> OtherTask
    OtherTask --> OtherSlot
    OtherTask --> OtherTickets
    OtherTickets --> Board
    Board -. "전체 · 내 것 · 특정 task 보기 요청" .-> MyTickets
```

- **내 것**: checkout, dirty state, branch/base, task lease 와 기본 ticket 화면. 다른 사용자와
  세션의 backlog 는 자동으로 섞이지 않고, 남이 claim 한 ticket 도 건드리지 않는다.
- **공유하는 것**: board 의 ticket 상태와 wiki 의 domain·ADR·log. 코드는 배타 work slot 에서
  수정하고, 여러 세션이 함께 읽을 기준면에는 readonly slot 을 쓴다.
- **범위를 넓힐 때**: "내 것 전체를 보여줘", "doc task 만 보여줘", "다른 사용자까지 보여줘"라고
  PM 에게 요청한다. 세션 정체성은 `/pm-bootstrap --task doc` 처럼 task 이름으로 준다.
- **신뢰할 수 있는 시점**: 부트스트랩이 fetch 실패 경고를 내면 보드 숫자를 최신 원격
  상태로 단정하지 않는다.

---

## 하네스 교차 사용

하네스는 LLM 실행 환경 어댑터다. Claude Code, opencode, codex 를 같은 PM 홈에 붙일 수 있고,
셋 모두 같은 엔진(`.project_manager/`)과 같은 board/wiki 를 공유한다. 그래서 한 프로젝트에서
하네스를 섞어 쓸 수 있다.

이게 중요한 이유는 하네스마다 강점과 실패 모드가 다르기 때문이다. PM 대화는 Claude Code 로
열고, 대용량 산출은 opencode 의 파일-전달 규약을 쓰고, codex 는 별도 실행 하네스나
추가 리뷰로 돌릴 수 있다. 어느 하나가 토큰 한도나 도구 문제에 걸려도 ticket, log, ADR,
domain 지식은 같은 PM 홈에 남아 다른 하네스가 이어받는다.

```mermaid
flowchart LR
    Home["공유 PM 홈<br/>board · wiki · engine"]
    Claude["Claude Code<br/>대화형 PM · 설계"]
    OpenCode["opencode<br/>대용량 산출"]
    Codex["codex<br/>실행 하네스 · 추가 리뷰"]

    Claude --> Home
    OpenCode --> Home
    Codex --> Home
    Home --> Ticket["같은 ticket · 같은 log · 같은 ADR"]
```

에이전트는 바뀌어도 프로젝트의 기억은 바뀌지 않는다. 한 하네스의 세션이나 출력 한계가 곧
프로젝트의 한계가 되지 않고, 역할과 상황에 맞는 하네스를 선택하면서 같은 일을 이어갈 수 있다.

여기까지가 발표의 본편이다. 아래는 실제 도입과 운영 중 세부 동작을 확인할 때 펼쳐 보는
레퍼런스다.

---

## 운영 레퍼런스

일상 사용자는 이 절의 명령을 외울 필요가 없다. 초기 도입과 엔진 갱신은 관리자 또는 PM 에게
맡기고, 평소에는 `/pm-bootstrap --task <task>`, 자연어 요청, `/pm-handoff` 흐름만 사용하면 된다.

### 도입과 엔진 관리

새 프로젝트에는 Claude Code, opencode, codex 중 하나만 넣거나 여러 하네스를 함께 넣을 수 있다.
프레임워크 checkout 루트(`<manager>`)에서 실행한다:

```bash
<manager>/pm-import.sh --new <project> --harness claude
<manager>/pm-import.sh --new <project> --harness opencode
<manager>/pm-import.sh --new <project> --harness codex
<manager>/pm-import.sh --new <project> --harness claude,codex
<manager>/pm-import.sh --new <project> --harness all
```

콤마 선택은 순서·중복과 무관한 집합이며, `all`은 현재 등록된 하네스 전체에서 자동 파생된다.
`--harness` 를 생략하면 이 PC 의 PATH 에 실행 파일이 있는 하네스만 넣는다(하나도 없으면 멈춘다).
`--into` 는 고른 하네스와 상관없이 그 프로젝트에 깔린 하네스(설치 기록 `.project_manager/install.json`)를 engine.manifest 에서 빼지 않는다(이번에 다시 깔지 않은 하네스의 어댑터는 다음 `pm-update` 가 갱신한다). 하네스를 걷어내려면 `install.json` 의 `harnesses` 에서 뺀 뒤 남길 하네스를 `--harness` 로 주고 `--into` 를 다시 실행한다(`--harness` 를 생략하면 PATH 에 실행 파일이 있는 하네스를 다시 깐다).

에이전트에게 채택 자체를 맡기려면 [`ADOPT.md`](ADOPT.md), 손으로 밟으려면
[`docs/manual-import.md`](docs/manual-import.md)를 사용한다. 기존 프로젝트에는 `--into`로 넣는다.

`--into` 와 `pm-config add-harness` 가 이미 있는 파일을 덮는 것은 engine.manifest 가 소유한 파일(`pm-update` 가 덮는 것)뿐이다. 이미 있는 `CLAUDE.md`·`AGENTS.md`·`.gitignore`·하네스 설정·wiki 상태 문서·`pm-config`·`pm-update` 실행 파일은 그대로 두고 계획에 `[keep] <경로>` 로 보인다. 그 가운데 이 홈의 PM 설치가 쓴 적 없고 출하본과 다른 파일(처음 설치하는 코드 저장소의 `CLAUDE.md` 등)은 출력의 마지막 ⚠️ 줄이 이름과 함께 알린다(루트 `.gitignore` 는 출하본에 PM 규칙이 없는 시작 파일이라 세지 않는다). 출하본 내용이 필요하면 `<manager>/templates/<판>/` 의 같은 경로에서 손으로 옮긴다. 하네스 설정 파일은 `./pm-config.sh sync-adapter-config --accept <경로>` 로 통째로 출하본으로 바꿀 수 있다(원래 파일은 백업).

이미 도입된 프로젝트에 다른 하네스를 붙일 때는 변경 계획을 먼저 확인한다:

```bash
./pm-config.sh add-harness opencode --dry-run
./pm-config.sh add-harness opencode
./pm-config.sh add-harness codex --dry-run
./pm-config.sh add-harness codex
```

엔진 갱신은 채택자 루트에서 받는다. 갱신기는 먼저 엔진 코드(`.project_manager/tools/`)만 옮기고, 옮겨 받은 갱신기를 같은 인자로 새 Python 프로세스에서 실행해 렌더·진입 문서 이관·훅·어댑터 설정·기준 rev 기록을 끝낸다. 한 번의 실행으로 갱신이 끝나며 두 번째 실행은 변경 0 이다. 최신 관리자의 갱신 [적용]도 두 번 실행한다(첫 실행은 번들 갱신기, 아래 문단). 미리보기는 한 번만 실행하며, 실패 뒤 세 번째 실행을 자동으로 추가하지 않는다.

관리자 앱의 [적용]은 번들 갱신기로 사본을 갱신하므로 사본의 판과 관계없이 최신판까지 올린다. 명령줄에서 옛 사본을 올릴 때도 최신판 checkout 의 갱신기를 `python3 <checkout>/.project_manager/tools/pm_update.py --into <PM 홈>` 으로 부르면 된다.

```bash
./pm-update.sh --dry-run
./pm-update.sh          # 엔진 배달과 완료 단계
./pm-update.sh          # 변경 0 확인
```

엔진 코드가 바뀌는 갱신의 `--dry-run` 은 받을 엔진 코드만 보여 준다. 렌더·훅·어댑터 설정 미리보기는 엔진 코드를 받은 뒤 다시 실행하면 나온다. 실패하면 실패 단계와 잔존 키를 보고하며 baseline 이 자동으로 되돌아간다고 안내하지 않는다.

`pm-update` 는 manifest 에 등록된 엔진 파일과 기본 하네스 어댑터만 갱신한다. 프로젝트의 board,
wiki, ticket, log 같은 인스턴스 상태는 덮어쓰지 않는다. 나중에 `add-harness` 로 붙인 추가 하네스
어댑터도 인스턴스 `engine.manifest` 의 전용 구획(마커로 감싼 목록)에 등재돼 관리를 받는다 —
opencode 를 codex 프로젝트에 붙일 때 opencode 가 소비하는 `.claude/skills` 처럼 어댑터
네임스페이스 밖 의존물도 그 구획에 함께 등재된다. `pm-update` 는 갱신마다 이 구획을 그 하네스의 상류 manifest 에서 다시 만들며(구획에 손으로 넣은 행은
관리에서 빠지고 파일은 남는다), 구획 안 두 종류를 **같은 update 채널**로 전파하되 방식이 갈린다: `@render` 행
(어댑터 렌더물)은 채택자 `local.conf` 값으로 **다시 렌더**하고, 비-`@render` 엔진 행(`@source=`
매핑·추가 하네스의 드라이버/훅 등)은 byte-copy 로 갱신한다. 렌더물이므로 추가 하네스 어댑터 카드의
손편집(예 agent 카드의 `model`)은 다음 `pm-update` 가 `local.conf` 값으로 되돌린다 — 값을 바꾸는
자리는 카드가 아니라 `local.conf` 의 `delegate.<role>[.<tier>].{model,reasoning}` 이다.
구획은 갱신마다 상류 manifest 에서 다시 만들어지므로, 상류가 어댑터 파일을 더하거나 지워도
`add-harness <harness>` 를 다시 실행할 필요가 없다. 옛 버전에서 얹은 구획도 다음 `pm-update` 가 같은 방식으로
다시 만든다.

엔진 버전 관리는 별도 `engine.version` 파일이 아니라 git 으로 한다. 릴리즈는 git tag 와
CHANGELOG 로 식별하고, 채택자는 `local.conf` 의 `upstream.rev` baseline 으로 "어디까지 받았는지"를
추적한다. 그래서 갱신 전에는 `pm-update --dry-run` 으로 받을 변경을 보고, 갱신 후에는 test/lint 로
현재 프로젝트에서 실제 동작을 확인한다.

#### frozen 다중 하네스 진단과 마이그레이션

예전 고정 `both` 채택본에서 한쪽 어댑터가 manifest 선언 밖에 남으면 그 트리는 `pm-update` 갱신을 받지
못한 채 오래된 상태로 동결될 수 있다. 채택자 루트에서 `./pm-update.sh --dry-run`
(`pm_update --dry-run`)을 실행해 `미등재 하네스별 판 파일 관측` 경고와 관측 구성을 확인한다. 갱신은
manifest 가 선언한 하네스(자기 자신 행의 `@source`, 행의 `@source=templates/<판>/`, 판 고유 경로)의 출하
manifest 만 쓰고 파일 존재로 하네스를 더하지 않는다. 사용자 stray 파일이면 경고를 무시할 수 있다.

`pm-update`는 manifest 가 선언한 하네스별 판만 갱신한다. 고정
쌍의 누락된 하네스별 판은 사용자 stray 파일과 구별할 수 없어 자동으로 더하지 않는다. `add-harness`도 그
하네스 어댑터만 등재하므로 완전 마이그레이션이 아니다. frozen Claude+opencode 채택본을 완전히
전환하려면 아래 순서를 그대로 실행한다. `--into`는 engine.manifest 가 소유한 파일을 덮고(git 이 추적하고 바뀌지 않은 파일은 git 으로 되돌릴 수 있어 백업하지 않고, 그 밖의 충돌 파일은 `.pm_import_backups/<날짜>/`에 백업한다) 현재 두 하네스별 판의 manifest 합집합을 설치한다.

```bash
<manager>/pm-import.sh --into <project> --harness claude,opencode --dry-run
<manager>/pm-import.sh --into <project> --harness claude,opencode
cd <project> && ./pm-update.sh
```

재-import는 이미 있는 `CLAUDE.md`/`AGENTS.md`를 덮지 않는다(계획에 `[keep] CLAUDE.md`). 새 출하본 내용은 `<manager>/templates/<판>/` 의 같은 파일에서 손으로 옮긴다.

이 절차 뒤 manifest에는 두 하네스별 판의 `@source` provenance가 들어가므로, 이후 `pm-update`는
`@render`뿐 아니라 `lib`/`plugins`를 포함한 두 하네스별 판 전체를 갱신한다.

**위임 설정** `delegate.<role>[.<tier>].{harness,model,reasoning}`은 native와 cross 위임이 함께
읽는 라우팅 단일 진실이다. target harness가 현재 PM 하네스와 같으면 각 하네스의 native agent
transport를 쓰고, 다르면 `pm_delegate.py` cross transport를 쓴다. `delegate.enabled`는 위임
전체의 마스터 스위치이고 **기본은 허용**이다(채널 무관). 끄려면 `delegate.enabled=false`를
명시하며, 그때 막히는 것은 `pm_delegate` 실행(rc=3)·`ticket prepare`(rc=3)·훅이 깔린 하네스의
역할 spawn(deny)이다 — 훅 등록은 채택자 소유 파일이라 훅을 깔지 않은 구성의 ad-hoc native
spawn까지 막지는 못한다. 역할 설정이 일부만 있거나(`harness`·`model` 중 하나만 있음) 하네스 이름이
지원 목록에 없으면 훅이 깔린 하네스의 그 역할 spawn 을 `pm_delegate` 와 같은 오류 문구로 거부한다.
그 역할의 설정이 아예 없으면 카드에 모델 줄을 그리지 않아 하네스가 모델을 정한다(Codex 는 위임한 세션의 모델을 쓴다. codex-cli 실측). Claude native agent 카드의 `model:`이 설정과
어긋나거나 카드가 지금 설정으로 렌더되지 않았으면 가드가 비차단 경고를 내고, 카드를 읽지 못하면(파일 없음·
형식 오류·훅 실행기에 PyYAML 없음) 그 위임을 막는다. 설정이나 카드를 자동으로 고치지 않는다.

역할·티어 카드는 세 하네스가 **같은 규칙**을 쓴다 — claude `.claude/agents/*.md` · codex
`.codex/agents/*.toml` · opencode `.opencode/agents/*.md` 의 모델과 추론 강도(claude `effort` ·
codex `model_reasoning_effort` · opencode `variant`)는 전부 `local.conf` 의 렌더 파생물이고 다른
출처를 갖지 않는다. 난제 티어 `developer-hard` 도 세 하네스가 모두 카드를 갖는다(평시 프로필을
상속하지 않는 별도 세트). 이 카드들은 git 이 추적하지 않는다(어댑터마다 `agents/.gitignore` 가 그 이름을
적는다). `local.conf` 는 clone 마다 따로라 한 PC 에서 고른 모델이 다른 PC 의 파일을 바꾸지 않게, 카드는
clone 마다 엔진 패키지의 원본 사본으로 그린다 — 새 clone 은 `pm-config init`, 값을 바꿀 때는
`pm-config apply --set …`(upstream 불필요), pull 뒤 없거나 낡은 카드는 다음 부트스트랩이 다시 그린다.

**모델 값에 무엇을 넣는가**는 하네스마다 형식이 다르다(claude=별칭 또는 풀네임 ·
opencode=`provider/model` · codex=사용자 codex config 가 인정하는 문자열). 값 목록을 문서에
박아 두지 않는다 — 모델은 자주 바뀌어 곧 stale 이 된다. 무인자 `pm-config` 콘솔의
`[m] 위임 모델 안내`가 **이 환경에 설치된 하네스만** 대상으로 값 형식과 확인 방법을 보여주고,
조회 수단이 있는 opencode 는 실제 목록을 조회해 보여준다(조회 실패 시 형식 안내로 낮추며 그
사실을 말한다). `delegate.model_alias`를 선언해 뒀다면 그 멤버도 함께 보여준다.

### `local.conf` 설정

`local.conf`에는 **이 clone이 실제로 정한 값만** 둔다(`board.py init`이 만드는 파일도 같다).
키 목록·설명·기본값의 정본은 `local_conf.py` 레지스트리이며
`python3 .project_manager/tools/local_conf.py --keys`로 본다. 표기는 전부 dot notation이고
세그먼트 안 철자는 그 식별자의 정본을 따른다(역할은 `code-reviewer`처럼 하이픈, 속성은
`idle_timeout`처럼 snake_case).

개발 회귀(`board.py regression run`)는 선택한 작업공간의 검증 방법을 따른다. 검증 방법은 `local.conf` 키가 아니라 저장소(`areas.md` 의 `verify` 칸)와 슬롯(대여 기록) 값이고 `pm-config verify` 로 정한다(슬롯 값이 먼저). 기존 하네스 백그라운드 기능을 사용하며 검증 트리의 코드와 HEAD를 고정한다. 실행 중에는 다른 작업 트리의 독립 개발을 계속하고, 해당 후보의 완료·통합 때 결과를 확인한다. 완료된 같은 HEAD·명령·작업공간의 전체 결과는 재사용한다.

`qa.platforms`와 `test.<platform>.cmd`의 추가 플랫폼 전체 검증은 릴리즈 `live-test record`에서 실행한다. 같은 커밋의 core green을 확인한 뒤 선언 순서대로 검사하며, 플랫폼 실패·미실행·수집 또는 HEAD 불일치는 라이브 테스트 전에 거부한다. `live-test check`는 같은 커밋의 플랫폼 전부와 현재 선언·명령·좌표를 재확인한다. Windows 전체 검증은 모든 구현·통합이 끝난 릴리즈 직전에 실행한다. 개발 회귀에서는 wrapper를 호출하지 않는다.

`test.<name>.cmd` wrapper에는 board가 `PM_QA_PLATFORM=<name>`과
`PM_QA_EXPECTED_HEAD=<Git OID>`를 전달한다. wrapper는 stdout에 정확히 한 줄의
`PM_QA_RESULT_V1={"platform":"<name>","head":"<Git OID>","status":"pass","collected":N}`를
출력해야 한다. JSON member는 이 네 개만 허용되고 중복은 거부한다. `platform`과 `head`는 전달받은
두 값과 정확히 같아야 하며, `collected`는 bool이 아닌 양의 정수여야 한다.
명령 rc가 0이 아니거나 marker가 없거나 둘 이상이면 해당 platform은 red다. VM 기동·접속은
wrapper 소유이며 board는 이 프로토콜만 검증한다. wrapper는 자기가 만든 것
(전송 번들·게스트 클론·호스트 임시물)을 **실행 시작에** 치운다 — 정리를 종료 시점에 두면
중단된 실행에서 그 코드가 돌지 않아 남은 것이 계속 쌓인다.

역할 모델을 고를 때는 **generate≠evaluate**가 기준이다. 위임은 매번 새 세션이라 모델이 같아도
전사 공유가 없지만, `delegate.code-reviewer.model`을 developer와 다르게 두면 맹점을 공유하지 않아
검출력이 는다(하네스는 달라도 된다). `.reasoning`은 claude·codex 는 엔진이 정한 허용값 중
하나여야 하고, opencode 는 그 모델의 variant(opencode 모델 목록 `opencode api GET /api/model` 의 variants) 중 하나여야
한다. 아니면 저장과 위임이 멈추고, 갱신은 그 opencode 줄을 지우고 알린다.

**추가 리뷰어**(additional reviewer) 는 developer·architect·code-reviewer 와 같이 **부르면 도는
역할**이다 — 채널을 켜고 끄는 스위치도, 이 역할만의 별도 승인 기준도 없다. 쓰려면 `local.conf` 에
아래 대상 튜플을 적는다(없으면 fail-loud).

```
additional_reviewer.harness=codex
additional_reviewer.model=gpt-5.6-sol
additional_reviewer.reasoning=max
```

무한 반복은 라운드 상한과 세션 호출 예산이 기계로 막는다. 프로필은 세 키를 고쳐 교체한다. 리뷰어 대상은 이
구조화 키로만 지정하며, 옛 `reviewer_cmd` 통짜 커맨드는 더 이상 읽히지 않는다.

`local.conf` 키 표기는 **dot notation 하나로 통일**돼 있다(`additional_reviewer.harness`·
`delegate.timeout`·`ctx.compact_at_pct`·`harness.opencode.pro_model` 형태). 옛 flat 표기
(`external_review_enabled`·`additional_reviewer_enabled`·`reviewer_cmd`·`ctx_window_tokens_opencode`
등)는 **읽히지 않고 조용히 무시되지도 않는다** — 그 conf 를 소비하는 도구가 실행 시점에 멈추고
구키마다 대응 신키(또는 제거됨)를 한 줄씩 찍는다. 엔진은 인스턴스 소유인 `local.conf` 를 대신
고쳐 쓰지 않으므로 안내대로 키 이름을 바꿔 주면 된다. `pm-update` 의 파일 반영 자체는 이 검사에
막히지 않아서, 구키가 남은 상태에서도 엔진 갱신을 받아 안내를 볼 수 있다.

압축 기준은 하네스별 희망 토큰 수 3개와 공통 비율 3개로 설정한다. 입력은
`harness.<name>.ctx_window_tokens`와 `ctx.checkpoint_at_pct`, `ctx.precompact_at_pct`,
`ctx.compact_at_pct`다. 기존 채택자의 기본값은 하네스별 200000토큰과 체크포인트70%·압축 임박
경고80%·압축90%다.

| 용어 | 의미 |
|---|---|
| W | 사용자가 설정한 희망 기준(토큰) |
| C | 적용할 때 도구에서 조회한 모델의 실제 가용 한도(토큰) |
| E | 실제 적용 기준 min(W,C). OpenCode는 대상 모델 전체 C의 최솟값 사용 |
| P | E에 압축 비율을 곱하고 내림한 압축 임계(토큰) |

설정한 희망 기준을 보존하며, 실제 적용 기준은 독립 근거로 확인한 모델의 가용 한도 이하로 제한합니다. C는
적용(`pm-config apply`·설치·하네스 추가·`pm-update`·어댑터 설정 수용·관리자 저장) 때 한 번 조회해 압축
한도 기록(`.project_manager/.local/ctx-budget.json`)에 고정한다. 시간이 지나거나 도구·캐시가 갱신돼도 기록
값은 바뀌지 않으며, 같은 모델의 한도가 바뀌면 다시 적용한다. 체크포인트·압축 임박 경고·압축·relay와
관리자 표시는 이 기록을 사용한다. 검증용 예시에서 W=600000토큰·C=200000토큰·공통 비율 80/90/94%이면
E=200000토큰, 체크포인트160000토큰·압축 임박 경고180000토큰·압축188000토큰이다.

C 조회 방법은 도구마다 다르다. Claude Code는 모델 답변 없이 제어 요청으로 압축 기준을 조회하고, Codex는
앱 서버의 실효 설정과 Codex 모델 목록 캐시의 해당 모델 행을 읽는다. OpenCode는 opencode 모델 목록
(`opencode api GET /api/model --standalone`)이 낸 그 모델의 창과 출력 상한으로 계산한다. 이 PC 의 PATH 에 실행 파일이 없는 도구는 C를 조회하지 않고
건너뛴다. 적용이 그 도구 설정 파일에 한도 값을 쓰지 않고 기록에도 넣지 않으며, 건너뛴 도구를 표준 오류 한 줄로
알린다. 실행 파일을 설치한 뒤 다시 적용하면 반영된다. 실행 파일이 있는 도구의 C를 조회하지 못하거나
계산한 설정값을 도구가 받지 않으면 적용 전체를 거부하고 local.conf·설정 파일·기록을 바꾸지 않는다.
컨텍스트 항목을 포함한 저장 요청도 같은 규칙으로 전체를 거부한다. 관리자 저장은 키와 무관하게
`pm-config apply` 한 번이고, 반영 전 검사를 통과하지 못하면 아무것도 쓰지 않는다. 렌더 산출물은 저장이
바로 다시 그린다.

적용값은 Claude Code의 `autoCompactWindow`(P + 압축 예약), Codex의 `model_auto_compact_token_limit`(P),
OpenCode의 모델별 `limit.input`(E) 및 `compaction.reserved`(E − P)에 쓴다. PC 마다 다른 값이라 Claude Code는
`.claude/settings.local.json`, OpenCode는 `.opencode/opencode.json` 에 쓰고(엔진이 놓는 `.claude/.gitignore`·`.opencode/.gitignore` 가
git 에서 뺀다), 추적 설정 파일
(`.claude/settings.json`·`.opencode/opencode.jsonc`)에 남은 같은 키는 같은 반영 단계에서 지운다. Codex는 PC 전용
설정 파일이 없어 추적 파일 `.codex/config.toml` 에 쓴다. OpenCode 원본 모델 목록과
전역 설정 파일은 읽기 전용이다. 훅·상태줄·relay는 기록만 읽는다. 실행 중인 세션 모델이 기록 모델과
다르면 경고하고 기록 값을 그대로 쓴다. 기록이 없거나 손상됐거나 이전 형식이거나 local.conf 입력이
기록과 다르면 오류로 알리고 `pm-config apply` 재실행을 안내한다. 엔진 갱신에서 완료된 파일 배달과
압축 설정 미적용은 구분해 보고한다.

레지스트리와 옛 flat 표기 어느 쪽에도 없는 키(오타·폐기 키)는 조용히 무시되지 않는다 —
`board.py lint`(그리고 `board.py init` 병합 경로)가 `local-conf-unknown-key` advisory 1줄로
드러낸다. 필수 키(`runtime.py`)가 없으면 같은 자리에서 `local-conf-missing-required`
1줄이 뜬다. 둘 다 push 를 막지는 않지만(`lint --blocking` 종료코드 비기여) 무인자 `board.py lint` 는
그 줄을 보인다. 값을 자동으로 고치지 않으므로 오탈자면 직접 바로잡는다.

### 티켓의 수명

티켓은 디렉토리 사이를 이동하며 상태가 바뀐다. 디렉토리가 곧 상태라서 별도 DB 없이 `mv` 가
atomic lock 역할을 한다.

```mermaid
flowchart LR
    D[".drafts/<br/>발행 직후 · 본문 작성 중"] --> O["open/<br/>착수 가능"]
    O --> C["claimed/<br/>한 세션이 잡음"]
    C --> X["done/<br/>완료"]
    O -. 선행 대기 등 .-> B["blocked/"]
    B -.-> O
```

- **발행** — 티켓은 draft 로 시작한다. 목표와 완료 조건이 채워지기 전에는 공유 보드에
  올라가지 않는다. 코드 트리 없는 draft 작성은 가능하며, 본문을 채운 뒤 기존 `board.py cluster new`로 실제 제품의 branch/base_branch와 멤버를 연결하고 promote한다. 연결되지 않은 상태의 승격·실행·종결은 첫 부작용 전에 거부한다. PM 홈과 제품의 동명 main은 연결 근거가 아니며 옛 branch 없는 묶음 기록은 같은 명령으로 다시 연결한다.
- **claim** — 세션이 티켓을 잡으면 그 세션 명의로 귀속된다. 이미 잡힌 티켓은 다른 세션이
  잡을 수 없다 (병렬 충돌 방지). `depends_on` 으로 선후를 걸어 두면 선행이 끝나기 전에는
  잡지 않는다.
- **완료** — 구현과 검토가 끝나면 done 으로 옮긴다. 테스트 통과가 완료 조건이고, 완료
  시각과 세션이 티켓에 남아 나중에 "언제 누가 무엇을 했나"를 board 에서 되짚을 수 있다.

### Spike 와 ADR

굳혀야 할 설계 결정은 두 단계로 남긴다.

**Spike** 는 설계 과정의 기록이다. 세션이 혼자 결정하지 않고, 실측한 현황과 옵션을 사용자와
한 절씩 합의하며 문서로 다듬는다. 합의가 끝나면 확정해서(`sealed`) 불변 기록이 되고, 이후
개정은 새 파일로 쌓인다.

**ADR**(Architecture Decision Record) 은 spike 에서 굳힌 결정의 요약이다. 무엇을 왜 그렇게
정했고 어떤 대안을 기각했는지가 번호로 남는다. 현재 구조의 단일 진실은 architecture.md 가
갖고, ADR 은 "왜 이렇게 만들었나"의 역사를 맡는다. 시간이 지나 맥락을 잃은 세션도 결정의
근거를 문서에서 복원할 수 있다. compaction 으로 잃기 쉬운 것이 바로 이 결정의 맥락이다.

진행은 대화다. 주제를 열면:

```text
멀티 세션 정체성 문제를 설계 spike 로 다뤄줘.
```

세션이 코드와 데이터를 실측해 현황을 보고하고 scope 를 확정한 뒤, 옵션 A/B 를 장단점과
권고와 함께 제시한다. 사람은 한 절씩 결정해 간다:

```text
A안으로 가자. 훅은 권고안대로.
```

모든 절이 합의되면 사인오프로 확정(`sealed`)하고, 굳힌 결정을 ADR 과 구현 티켓으로 발행시킨다:

```text
사인오프. ADR 발행하고 구현 티켓으로 쪼개서 진행해줘.
```

### Domain 지식

작업하며 알게 된 도메인 지식은 위키의 domain 페이지로 쌓는다. 페이지는 `covers:` 로 코드
글롭에 연결돼 있어서, 그 코드를 고치면 관련 페이지를 불러오고, 코드가 페이지보다 새로워지면
stale 표시가 붙는다. 배운 것은 `domain capture` 로 페이지에 적는다. 지식이 정적 문서로
죽지 않고 코드를 따라 산다.

```text
이번에 파악한 결제 취소 흐름을 domain 페이지로 채록해줘.
```

### 에이전트 구성

PM 이 메인 세션이고, 일은 네 역할의 서브에이전트에 나눠 준다. 만든 주체가 검토하지 않는다는
분리가 핵심이다.

| 에이전트 | 하는 일 | 하지 않는 일 |
|---|---|---|
| PM (메인 세션) | 사용자 지시의 ticket 발행·claim 전 자족성 분할·위임·승인, 보드와 일지 기록. 결정과 종합은 여기서만 한다. | 직접 구현 (위임이 원칙) |
| researcher | 여러 파일과 레퍼런스를 훑어 사실만 수집해 온다 (read-only). | 코드·문서 수정 |
| architect | 구현 경계와 developer 필수 테스트 계약을 확정한다. | 결정·발행 (승인은 PM) |
| developer | 최초 구현과 마지막 fix에서 단계별 테스트를 실행한다. | 보드 조작, 일지 갱신 |
| code-reviewer | 변경을 독립 검토하고 severity와 무관하게 모든 finding에 수정·추가 회귀 계약을 낸다. | 코드 수정 |

모델과 권한은 어댑터 정의에서 정한다. Claude Code 는 `.claude/agents/<역할>.md`,
opencode 는 `.opencode/agents/<역할>.md`, codex 는 `.codex/agents/<역할>.toml` 쪽 정의를 쓴다.
역할별 모델이나 권한을 바꾸고 싶으면 해당 하네스 어댑터만 조정하면 된다.

### 디렉토리 구조

엔진(`.project_manager/`)은 모든 타깃이 공유하고, 어댑터층만 하니스마다 다르다:

```
<프로젝트 루트>/
├── (진입 문서)                 # claude_code: CLAUDE.md · opencode/codex: AGENTS.md
├── .project_manager/           # 공유 엔진 (숨김 — ls -a)
│   ├── tools/                  #   board.py · domain.py · ticket_finish.py · pm_*.py
│   └── wiki/                   # 문서 위키
│       ├── architecture.md     #   현재 아키텍처의 단일 진실
│       ├── status.md           #   활성 모듈 매트릭스
│       ├── domain/             #   살아있는 지식 레이어 (covers 로 코드 추적)
│       ├── decisions/          #   ADR — 결정과 근거
│       ├── pm_role.md · pm_state.md · pm_playbook.md   # PM 운영 매뉴얼과 인계 상태
│       ├── log/                #   작업 일지 — current.md + archive/
│       ├── tickets/            #   open/ claimed/ blocked/ done/ + _template
│       └── specs/ · ideas/ · raw/                       # 사양 · 아이디어 · 상태 기록
└── (어댑터층)                  # claude_code: .claude/ · opencode: .opencode/ · codex: .codex/ + 진입 문서
```

어댑터층은 그 하니스의 에이전트와 skill 정의, 진입 문서다. 세부는
[`templates/claude_code/README.md`](templates/claude_code/README.md),
[`templates/opencode/README.md`](templates/opencode/README.md),
[`templates/codex/README.md`](templates/codex/README.md) 를 본다.

### 문서

| 필요한 것 | 위치 |
|---|---|
| 수동 도입 절차 | [`docs/manual-import.md`](docs/manual-import.md) |
| placeholder 채우기 | [`docs/placeholders.md`](docs/placeholders.md) |
| 이식성 등급 | [`docs/portability.md`](docs/portability.md) |
| multi-repo 운용 | [`docs/multi-repo.md`](docs/multi-repo.md) |
| 에이전트용 채택 가이드 | [`ADOPT.md`](ADOPT.md) |
| 에이전트 진입점 | [`CLAUDE.md`](CLAUDE.md) · `AGENTS.md` |
| PM 운영 매뉴얼 | `.project_manager/wiki/pm_role.md` · `pm_state.md` · `pm_playbook.md` |
| 하니스별 어댑터 세부 | [`templates/claude_code/`](templates/claude_code/README.md) · [`templates/opencode/`](templates/opencode/README.md) · [`templates/codex/`](templates/codex/README.md) |

---

## 크레딧

- Ticket 보드 — 디렉토리가 곧 상태고 `mv` 가 곧 lock 이다. 의도된 단순함.
- 문서 위키 — Andrej Karpathy 의 LLM Wiki 패턴을 계승하되, 정적 지식 베이스가 아니라
  ticket 을 따라 자라는 운영 계층으로 바꿨다.
- 역할 분리 — 만든 주체가 검토하지 않는다(generate ≠ evaluate).
- PM 스킬 — Junu Jeon 의 "How to Ride Your Horse" SDLC skill chain 에서 영감을 받았다.
  자동화 장치가 아니라 각 단계를 명시적으로 밟게 하는 장치다.

실전 멀티-에이전트 프로젝트에서 검증하며 발전시키는 운영 프레임워크다. 팀과 프로젝트마다 필요한
자동화 수준은 다르지만, 되돌리기 어려운 결정(자본, 안전 한도, 비가역 행위 같은 것)은 자동화하지
않고 사용자 승인으로 남긴다.

## 라이선스

[MIT](LICENSE)
