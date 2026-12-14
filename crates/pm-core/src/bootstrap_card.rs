//! 부트스트랩 명령 카드와 환경 줄 (Python `cli/bootstrap_card.py` 의 task 모드 카드·codex 절·`_render_environment_line`).
//!
//! 카드의 명령 표기는 `pm <명령>` 이다(5단계 P4). Python 판의 `python3 .project_manager/tools/<도구>.py` 와 글 속 `<도구>.py` 는
//! 아래 `ToolName` 의 명령 이름으로 바뀐다. 해석기 고르기와 환경 줄의 `python=` 칸은 옮기지 않는다(C2).

/// 카드 명령 줄의 앞부분(실행 파일 이름).
const PM_PROGRAM: &str = "pm";
/// 카드 머리 줄(Python 과 같은 글).
pub const CARD_HEADER: &str = "### 이 세션 커맨드 카드 (task 모드·정체성 채움·--help 불요·단일 진실)";
/// 카드가 가리키는 pm_role 절(`## 스킬 우선 운영 규율`).
pub const CARD_POINTER: &str = "pm_role §스킬 우선 운영 규율";
/// `policy_basis` 칸의 값.
pub const POLICY_BASIS: &str = "os-safe-rendering-not-shell-detection";

/// 카드가 부르는 엔진 명령(Python 도구 파일 → `pm` 하위 명령).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolName {
    Board,
    Config,
    Worktree,
    Finish,
    AdditionalReviewer,
    Handoff,
    Log,
}

impl ToolName {
    /// `pm` 뒤의 하위 명령 이름.
    pub fn command(self) -> &'static str {
        match self {
            ToolName::Board => "board",
            ToolName::Config => "config",
            ToolName::Worktree => "worktree",
            ToolName::Finish => "finish",
            ToolName::AdditionalReviewer => "additional-reviewer",
            ToolName::Handoff => "handoff",
            ToolName::Log => "log",
        }
    }
}

/// Python `_CardCmd` — 도구, 그리는 글, 하위 명령 길, 플래그.
#[derive(Clone, Copy, Debug)]
pub struct CardCommand {
    pub tool: ToolName,
    pub render: &'static str,
    pub subpath: &'static [&'static str],
    pub flags: &'static [&'static str],
}

const fn card(tool: ToolName, render: &'static str, subpath: &'static [&'static str], flags: &'static [&'static str]) -> CardCommand {
    CardCommand { tool, render, subpath, flags }
}

const BOARD_LIST_MINE: CardCommand = card(ToolName::Board, "list --mine", &["list"], &["--mine"]);
const BOARD_LIST: CardCommand = card(ToolName::Board, "list", &["list"], &[]);
const BOARD_NEW: CardCommand = card(ToolName::Board, "new \"<제목>\"", &["new"], &[]);
const BOARD_PROMOTE: CardCommand = card(ToolName::Board, "promote T-NNNN", &["promote"], &[]);
const BOARD_SHOW: CardCommand = card(ToolName::Board, "show T-NNNN", &["show"], &[]);
const BOARD_LINT: CardCommand = card(ToolName::Board, "lint --blocking", &["lint"], &["--blocking"]);
const BOARD_CLAIM: CardCommand = card(ToolName::Board, "claim T-NNNN", &["claim"], &[]);
const BOARD_CLUSTER_NEW: CardCommand =
    card(ToolName::Board, "cluster new <ticket-group> --tickets T-NNNN", &["cluster", "new"], &["--tickets"]);
const BOARD_TIER: CardCommand = card(ToolName::Board, "tier T-NNNN pm-direct", &["tier"], &[]);
const WORKTREE_SWITCH: CardCommand = card(ToolName::Worktree, "switch <slot> task/<ticket-group>", &["switch"], &[]);
const BOARD_REGRESSION: CardCommand = card(ToolName::Board, "regression run", &["regression"], &[]);
const TICKET_FINISH: CardCommand = card(ToolName::Finish, "<T-NNNN>", &[], &[]);
const ADDITIONAL_REVIEWER: CardCommand =
    card(ToolName::AdditionalReviewer, "--ticket T-NNNN --adr ADR-NNNN", &[], &["--ticket", "--adr"]);
const HANDOFF_TASK: CardCommand = card(ToolName::Handoff, "", &[], &[]);
const LOG_TAIL: CardCommand = card(ToolName::Log, "tail", &["tail"], &[]);
const CONFIG_ALLOC: CardCommand = card(ToolName::Config, "alloc <repo>", &["alloc"], &[]);
const CONFIG_TASK_BRANCH: CardCommand =
    card(ToolName::Config, "task branch <task> <slot> <branch> --from <base>", &["task", "branch"], &[]);
const CONFIG_RELEASE: CardCommand = card(ToolName::Config, "release <slot>", &["release"], &[]);
const CONFIG_TASK_END: CardCommand = card(ToolName::Config, "task end <task>", &["task", "end"], &[]);
const CONFIG_TASK_REOPEN: CardCommand = card(ToolName::Config, "task reopen <task> [--archive <basename>]", &["task", "reopen"], &[]);
const CONFIG_TASK_PREFIX: CardCommand = card(ToolName::Config, "task prefix <task> <p|none>", &["task", "prefix"], &[]);

/// Python `_CARD_TASK_CLI` — task 카드가 싣는 명령 정의 전부(정의서 대조 시험이 읽는다).
pub const CARD_TASK_COMMANDS: [CardCommand; 21] = [
    BOARD_LIST,
    BOARD_LIST_MINE,
    CONFIG_ALLOC,
    CONFIG_TASK_BRANCH,
    CONFIG_RELEASE,
    CONFIG_TASK_PREFIX,
    CONFIG_TASK_END,
    CONFIG_TASK_REOPEN,
    BOARD_NEW,
    BOARD_PROMOTE,
    BOARD_TIER,
    BOARD_CLUSTER_NEW,
    BOARD_CLAIM,
    BOARD_SHOW,
    BOARD_LINT,
    WORKTREE_SWITCH,
    BOARD_REGRESSION,
    ADDITIONAL_REVIEWER,
    TICKET_FINISH,
    HANDOFF_TASK,
    LOG_TAIL,
];

/// Python `_CODEX_CARD_SECTION`(명령 표기만 `pm`).
const CODEX_CARD_SECTION: &str = "# codex 하네스 (실행모델·위임 — 정적 진입 doc 없음)\n\
- **위임** — 설계·구현·리뷰·조사는 target 하네스 == PM 하네스면 native, 다르면 `pm delegate` cross 다. codex 의 native 위임은 `.codex/agents/{architect,code-reviewer,developer,researcher}` 를 codex 가 이 세션 안에서 스폰한다(부모 sandbox 상속·`codex exec --agent` 플래그 부재).\n\
- **trust 2단계** — 대화형 `codex` 1회 열어 프로젝트 trust 수락 `/hooks` 로 hook trust 승인.\n\
- **방법론 소재** — 공통 코어 `AGENTS.md`(codex 자동 로드) + 이 카드 + `.agents/skills`(`$<스킬명>` 멘션(예 `$pm-bootstrap`)·auto-trigger). `CLAUDE.md` 는 codex 미로드.";

/// 이 실행 파일이 빌드된 OS 의 표기(Python `_command_os_label`).
pub fn os_label() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "other"
    }
}

/// 명령 잇기 정책 — linux·macos 는 `and-if`, 그 밖은 `separate-lines`(실제 셸을 보지 않는다).
pub fn chain_policy(os_label: &str) -> &'static str {
    if matches!(os_label, "linux" | "macos") {
        "and-if"
    } else {
        "separate-lines"
    }
}

/// Python `_render_environment_line` 에서 `python=` 칸을 뺀 줄.
pub fn environment_line(os_label: &str) -> String {
    format!("현재 환경: {os_label} · chain_policy={} (OS-safe 표기 정책·실제 셸 감지 아님)", chain_policy(os_label))
}

/// `pm <명령> <앞><글><뒤>`(끝 공백을 뗀다)과 주석.
fn command_line(record: &CardCommand, comment: &str, suffix: &str, prefix: &str) -> String {
    let line = format!("{PM_PROGRAM} {} {prefix}{}{suffix}", record.tool.command(), record.render);
    let line = line.trim_end();
    if comment.is_empty() {
        line.to_string()
    } else {
        format!("{line}  # {comment}")
    }
}

/// 스킬 진입 줄(일상 운영의 첫 줄). `skill` 은 앞 `/`·`$` 없는 이름과 인자다.
fn skill_line(skill_prefix: &str, skill: &str, comment: &str) -> String {
    format!("{skill_prefix}{skill}  # {comment}")
}

/// 스킬이 부르는 엔진 줄(두 칸 들여쓰기와 `↳ <주석>`).
fn engine_line(record: &CardCommand, note: &str, suffix: &str, prefix: &str) -> String {
    format!("  {}", command_line(record, &format!("↳ {note}"), suffix, prefix))
}

const ENGINE_NOTE: &str = "스킬이 부르는 내부 엔진·직접 금지";

/// Python `_card_navigation_lines` — 찾아가기 절.
fn navigation_lines(task: &str) -> Vec<String> {
    vec![
        "# 찾아가기 (부트스트랩에 없는 것 — 평시 안 읽음·필요할 때만)".to_string(),
        format!("- 내 티켓 상세: `{PM_PROGRAM} board show T-NNNN`"),
        format!("- 내 과거 세션: `wiki/log/current.md` 에서 자기 태그 `(task:{task})` 검색(핸드오프 entry)"),
        "- 타 PM 현황: 부트스트랩 대시보드(상세는 그 슬롯 태그 log entry)".to_string(),
        "- 현재-아키텍처: `wiki/architecture.md`(충돌 시 단일 진실)".to_string(),
        "- 결정 히스토리: `wiki/decisions/README.md` 색인(ADR 상한)".to_string(),
        "- 방법론·규율: `wiki/pm_role.md`".to_string(),
    ]
}

/// Python `_build_command_card_markdown` — task 모드 카드. `skill_prefix` 는 하네스의 스킬 표기(`/` 또는 `$`), `codex` 면 codex
/// 절을 빈 줄 하나 뒤에 붙인다.
pub fn command_card_markdown(task: &str, skill_prefix: &str, codex: bool) -> String {
    let ti = format!(" --task {task}");
    let mut lines: Vec<String> = vec![
        CARD_HEADER.to_string(),
        format!(
            "정체성: task=`{task}` 단일 기준 — 보유 슬롯은 슬롯 대여 기록에서 자동 수령·log/pm_state 는 task 별로 둔다. 보드/대여 조작은 `--task {task}` 명시(정체성=에이전트 맥락·도구엔 명시 전달)."
        ),
        format!("> 묶음 운영은 스킬로 invoke·backbone 직접호출 금지 → {CARD_POINTER}"),
        String::new(),
        "# 내 작업 보기 (read-only 조회·직접 — 자기 공간 우선)".to_string(),
        command_line(&BOARD_LIST, "이 task 스코프(내 open + 이 task 명의 claim)·task 작업 조회·조회 전용", &ti, ""),
        command_line(&BOARD_LIST_MINE, "내 것 전 슬롯·전 task(user-wide·직교 렌즈)·기본 user 조회", "", ""),
        String::new(),
        "# task 작업공간 (task 명의 슬롯 대여/반납)".to_string(),
        command_line(&CONFIG_ALLOC, "idle 최소번호 슬롯 대여(자동 생성 안 함·풀 소진 시 add 요청)", &ti, ""),
        command_line(
            &CONFIG_TASK_BRANCH,
            "새 폴더는 브랜치 없이 만들어진다 · new·claim·cluster new 가 지목할 폴더에 먼저 작업 브랜치를 만든다(있는 브랜치면 pm worktree switch)",
            "",
            "",
        ),
        command_line(&CONFIG_RELEASE, "작업완료 반납(소유검사 이 task 명의 슬롯만)", &ti, ""),
        "  ⚠ 코드를 고치는 티켓은 cluster new 전에 같은 저장소의 작업 폴더 2개를 빌려 둔다: 통합 폴더(base_branch 를 계속 든다)와 작업 폴더(묶음 브랜치로 switch 해 고친다). 그 저장소 폴더가 1개뿐이면 그 저장소로 alloc 을 한 번 더 한다(풀이 비면 alloc 이 사용자 승인 명령을 알려 준다).".to_string(),
        String::new(),
        "# task 정체성 (prefix·종료)".to_string(),
        command_line(&CONFIG_TASK_PREFIX, "ticket prefix 지정/변경/해제(`none`=해제·중간 변경 자유)", "", ""),
        command_line(&CONFIG_TASK_END, "task 종료 — 일괄 idle 반납 + 서술 폴더 _ended 아카이브(worktree 미삭제)", "", ""),
        command_line(&CONFIG_TASK_REOPEN, "종료 archive를 같은 task identity로 복원(bootstrap 별도 재진입)", "", ""),
        "  ⚠ task end 는 claimed 소진 + 전 슬롯 clean 전제 — 미완 claim/dirty 있으면 거부.".to_string(),
        String::new(),
        "# 티켓 발행 (직접 CLI — 래핑 스킬 없음)".to_string(),
        command_line(
            &BOARD_NEW,
            "새 티켓 발행(prefix 는 이 task 것) · task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가",
            &ti,
            "",
        ),
        String::new(),
        "# 묶음 운영 (스킬로 invoke — backbone CLI 엔진은 직접 금지)".to_string(),
        skill_line(skill_prefix, "pm-cluster-claim T-NNNN", "묶음 선언 + ticket claim + 작업 폴더 전환 · DoD 자족 검증"),
        engine_line(&BOARD_CLUSTER_NEW, ENGINE_NOTE, &ti, ""),
        "  ⚠ <ticket-group> 은 새로 짓는 묶음 이름이다(영숫자·`.`·`_`·`-`, 예: `login-fix`). 티켓 ID 모양(`T-NNNN`)은 발행이 만든 크기 1 묶음 기록(`C-T-NNNN`)의 자리라 거부되고, 그 묶음 기록은 새 묶음에 합쳐진다.".to_string(),
        "  ⚠ cluster new 는 지목한 폴더의 현재 브랜치를 base_branch(머지 대상)로 적고 묶음 브랜치 task/<ticket-group> 을 만든다: task 의 폴더가 1개면 그 폴더(`--task` 만), 2개 이상이면 `--repo <repo> --slot <N>` 으로 그 저장소의 통합 폴더를 지목한다.".to_string(),
        command_line(&BOARD_PROMOTE, "본문 채운 뒤·cluster new 뒤 승격 · draft 는 open 으로 옮기고 이미 open 이면 그대로 둔다", "", ""),
        command_line(
            &BOARD_TIER,
            "promote 뒤 · 리뷰 없이 종결할 티켓 표시(open/claimed · touches 2개 이하 · 코드 변경엔 테스트 동반)",
            "",
            "",
        ),
        engine_line(&BOARD_SHOW, ENGINE_NOTE, "", ""),
        engine_line(&BOARD_LINT, "스킬이 부르는 내부 엔진·직접 금지 · 차단 항목만 rc 1", "", ""),
        engine_line(
            &BOARD_CLAIM,
            "스킬이 부르는 내부 엔진·직접 금지 · task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가",
            &ti,
            "",
        ),
        "  ⚠ claim 은 draft 티켓을 거부한다 — 위 promote 를 먼저 실행한다.".to_string(),
        engine_line(
            &WORKTREE_SWITCH,
            &format!(
                "{skill_prefix}pm-cluster-claim 6단계 · 코드 변경이 없어도 실행한다 · claim 뒤, 파일 수정·종결 전 · 작업 폴더(<slot>=work/<repo>_<N>)를 묶음 브랜치로 전환(같은 저장소의 폴더 1개면 그 폴더, 2개면 cluster new 에 지목하지 않은 폴더)"
            ),
            "",
            "",
        ),
        "  ⚠ 파일은 switch 뒤 그 폴더에서 고친다. switch 전에 고치면 switch 가 거부하고, switch 전에 커밋한 변경은 묶음 브랜치에 없어 종결이 rc 0 이어도 머지되지 않는다.".to_string(),
        skill_line(skill_prefix, "pm-regression", "비차단 백그라운드 회귀 pre-warm + 완료 알림"),
        engine_line(
            &BOARD_REGRESSION,
            "스킬이 부르는 내부 엔진·직접 금지 · task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가",
            &ti,
            "",
        ),
        skill_line(skill_prefix, "pm-cluster-finish T-NNNN", "ticket 완료 기록 — 회귀+log+board+stage"),
        engine_line(
            &TICKET_FINISH,
            "스킬이 부르는 내부 엔진·직접 금지 · switch 뒤에 실행(switch 전이면 작업 트리 해소에서 rc 1) · 내부서 pm board complete 수행",
            &ti,
            "",
        ),
        "  ⚠ 종결 선검사: 완료 조건(DoD) 체크박스 전부 `- [x]` · 바뀐 파일은 티켓 `touches` 에 선언 · 돌려받은 리뷰 라운드 또는 tier pm-direct.".to_string(),
        skill_line(
            skill_prefix,
            "pm-handoff",
            &format!("task 세션 종료 7단계 자동화 — 무인자(스킬은 인자를 안 받음 · PM 이 --task {task} 을 채워 backbone 호출)"),
        ),
        engine_line(&HANDOFF_TASK, ENGINE_NOTE, "", &format!("--task {task}")),
        command_line(&ADDITIONAL_REVIEWER, "추가 리뷰어 교차검증 — 직접(래핑 스킬 없음)·reviewer 병행", "", ""),
        String::new(),
        "# 정체성 불요 (read-only 조회·직접 — cwd/conf/env 자동 해소)".to_string(),
        command_line(&LOG_TAIL, "", "", ""),
        String::new(),
    ];
    lines.extend(navigation_lines(task));
    let mut card = lines.join("\n");
    if codex {
        card.push_str("\n\n");
        card.push_str(CODEX_CARD_SECTION);
    }
    card
}

#[cfg(test)]
mod tests {
    //! Python `test_command_card_usability.py`·`test_pm_bootstrap_card_parity.py`·`test_pm_ops_skill_discipline.py`·
    //! `test_additional_reviewer_onboarding.py` 의 카드 글 몫(설계 18.2절).
    use super::*;
    use crate::cluster_rules::{is_auto_cluster_id, validate_cluster_name};
    use regex::Regex;

    fn plain() -> String {
        command_card_markdown("t1", "/", false)
    }

    fn command_parts(card: &str) -> String {
        card.lines().map(|line| line.split('#').next().unwrap_or("")).collect::<Vec<_>>().join("\n")
    }

    /// `test_render_command_card_has_lifecycle_commands` — 실행 줄에 발행·승격·claim·tier·묶음·switch·종결·핸드오프가 있고 direct
    /// complete 줄은 없다(주석 속 글은 세지 않는다).
    #[test]
    fn render_command_card_has_lifecycle_commands() {
        let card = plain();
        let parts = command_parts(&card);
        for token in [
            "pm board new",
            "pm board promote",
            "pm board claim",
            "pm board tier",
            "pm board cluster new",
            "pm worktree switch",
            "pm finish",
            "pm handoff",
        ] {
            assert!(parts.contains(token), "{token}");
        }
        assert!(!parts.contains("pm board complete"));
        assert!(card.contains("정체성:") && !card.contains("--session <session>"));
    }

    /// `test_t0956_flow_card_rule_scopes_task_name` 의 카드 몫 — 두 렌더의 규칙 줄은 `<ticket-group>` 자리를 말하고 예시 `login-fix`
    /// 와 거부 모양 `T-NNNN` 을 싣는다. task 이름 자리는 `--task <실값>` 이다.
    #[test]
    fn t0956_flow_card_rule_scopes_task_name() {
        let rule = Regex::new(r"<ticket-group> 은 새로 짓는 묶음 이름이다\(.*예: `(?P<example>[^`]+)`\)\. 티켓 ID 모양\(`(?P<reserved>[^`]+)`\)").unwrap();
        for card in [plain(), command_card_markdown("t1", "$", true)] {
            let caps = rule.captures(&card).expect("규칙 줄");
            assert_eq!((&caps["example"], &caps["reserved"]), ("login-fix", "T-NNNN"));
            assert!(card.contains("pm board cluster new <ticket-group> --tickets T-NNNN --task t1"));
            assert!(!card.contains("<이름>") && !card.contains("<C-이름>"));
        }
    }

    /// `test_t0956_card_cluster_name_rule_matches_engine`(바꿔 옮김) — 예시 이름은 엔진이 받고 숫자로 채운 티켓 ID 모양은 거부한다.
    /// `<slot>` 정의는 `work/<repo>_<N>` 이다.
    #[test]
    fn t0956_card_cluster_name_rule_matches_engine() {
        let card = plain();
        assert!(card.contains("작업 폴더(<slot>=work/<repo>_<N>)"));
        assert_eq!(validate_cluster_name("login-fix"), None);
        let instance = "T-NNNN".replace('N', "1");
        assert!(validate_cluster_name(&instance).is_some());
        assert_eq!(is_auto_cluster_id(&instance), Some(instance.as_str()));
    }

    /// `test_t1065_card_alloc_then_task_branch_then_new`(바꿔 옮김, 줄 차례만) — alloc 줄 바로 뒤가 task branch 줄이다.
    #[test]
    fn t1065_card_alloc_then_task_branch_then_new() {
        let card = plain();
        let body: Vec<&str> = card.lines().map(|line| line.split("  #").next().unwrap_or("").trim()).collect();
        let alloc = body.iter().position(|line| line.contains("pm config alloc <repo>")).unwrap();
        assert!(body[alloc + 1].contains("pm config task branch <task> <slot> <branch> --from <base>"), "{}", body[alloc + 1]);
        let new = body.iter().position(|line| line.contains("pm board new")).unwrap();
        assert!(alloc < new);
    }

    /// `test_task_mode_covers_new_task_commands` — 정의서가 task 관리 명령(alloc·release·end·reopen·prefix)을 싣는다.
    #[test]
    fn task_mode_covers_new_task_commands() {
        for subpath in [&["alloc"][..], &["release"], &["task", "end"], &["task", "reopen"], &["task", "prefix"]] {
            assert!(
                CARD_TASK_COMMANDS.iter().any(|record| record.tool == ToolName::Config && record.subpath == subpath),
                "{subpath:?}"
            );
        }
    }

    /// `test_card_skill_precedes_backbone_representative` — 대표 명령(claim·handoff)에서 스킬 줄이 엔진 줄보다 먼저다.
    #[test]
    fn card_skill_precedes_backbone_representative() {
        let card = plain();
        let index = |needle: &str| card.lines().position(|line| line.contains(needle)).unwrap();
        assert!(index("/pm-cluster-claim") < index("pm board claim T-NNNN"));
        assert!(index("/pm-handoff") < index("pm handoff --task t1"));
    }

    /// `test_bootstrap_first_turn_card_names_the_additional_reviewer` — 추가 리뷰어 줄은 하나이고 역할을 '추가 리뷰어' 로 부른다.
    #[test]
    fn bootstrap_first_turn_card_names_the_additional_reviewer() {
        let card = command_card_markdown("demo-task", "/", false);
        let lines: Vec<&str> = card.lines().filter(|line| line.contains("pm additional-reviewer")).collect();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("추가 리뷰어"));
    }

    /// 카드 글 검사 하나(`help_invocation_scan_is_card_safe` 를 합침): `--help` 호출 줄과 Python 도구 표기가 없고, codex 표지면
    /// 스킬 표기가 `$` 이고 codex 절이 빈 줄 뒤에 붙는다.
    #[test]
    fn card_lines_have_no_help_invocation() {
        for (card, codex) in [(plain(), false), (command_card_markdown("t1", "$", true), true)] {
            for line in card.lines() {
                let command = line.split("  #").next().unwrap_or("").trim();
                if command.starts_with("pm ") {
                    assert!(!command.split_whitespace().any(|token| token == "--help" || token == "-h"), "{line}");
                }
            }
            assert!(!card.contains("python3 .project_manager/tools"));
            assert!(!card.contains(".py "));
            assert_eq!(card.contains("# codex 하네스"), codex);
            assert_eq!(card.contains("$pm-cluster-claim T-NNNN  #"), codex);
            assert_eq!(card.contains("\n/pm-regression  #"), !codex);
        }
        assert!(command_card_markdown("t1", "$", true).ends_with(CODEX_CARD_SECTION));
        assert!(plain().ends_with("- 방법론·규율: `wiki/pm_role.md`"));
        assert_eq!(environment_line("linux"), "현재 환경: linux · chain_policy=and-if (OS-safe 표기 정책·실제 셸 감지 아님)");
        assert_eq!(chain_policy("windows"), "separate-lines");
    }
}
