//! 역할 세션의 규칙 — 이름, 난이도로 고르기, 편지, 제출 기록, 명령 판정, 지켜보기 판정 (ADR-0116, ADR-0117).
//!
//! 파일과 프로세스를 모르는 규칙만 둔다. 기록을 읽고 쓰는 일은 `pm-infra` 의 `session_store`, 하네스를 부르는 일은
//! `session_harness` 가 한다.

use crate::conf_schema::is_platform_name;
use crate::git_policy::has_grant_line;
use crate::review_state::PM_DIRECT_TIER;
use crate::round_form::plain_section;
use crate::platform::Os;
use crate::shell_command::{engine_invocations, skip_root_options};
use crate::shell_removal::indirect_words;
use crate::ticket_rules::TICKET_TIERS;
use crate::worktree_records::{text_array, unsigned, SessionRow};
use pm_pycompat::pyfnmatch::fnmatchcase;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::time::Duration;

/// `assign`, `send` 의 글 상한(유니코드 글자 수).
pub const MESSAGE_LIMIT_CHARS: usize = 2_000;
/// `join`, `inbox` 가 싣는 파일과 글의 상한(유니코드 글자 수).
pub const CONTENT_LIMIT_CHARS: usize = 20_000;
/// PM 세션의 이름.
pub const PM_NAME: &str = "pm";
const DEVELOPER: &str = "developer";
const HARD_SUFFIX: &str = "-hard";
const HARD: &str = "hard";

// ── 이름 (4.6절) ─────────────────────────────────────────────────────────

/// 세션의 역할.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionRole {
    Pm,
    Architect,
    Developer,
    CodeReviewer,
    Qa,
    Researcher,
}

impl SessionRole {
    pub const ALL: [SessionRole; 6] = [
        SessionRole::Pm,
        SessionRole::Architect,
        SessionRole::Developer,
        SessionRole::CodeReviewer,
        SessionRole::Qa,
        SessionRole::Researcher,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            SessionRole::Pm => PM_NAME,
            SessionRole::Architect => "architect",
            SessionRole::Developer => DEVELOPER,
            SessionRole::CodeReviewer => "code-reviewer",
            SessionRole::Qa => "qa",
            SessionRole::Researcher => "researcher",
        }
    }

    pub fn is_pm(self) -> bool {
        self == SessionRole::Pm
    }

    /// 프로젝트(PM 홈)에 하나인 역할인가. 그 이름의 세션은 task 에 속하지 않는다.
    pub fn project_wide(self) -> bool {
        self == SessionRole::CodeReviewer
    }

    /// 라운드 파일 이름의 역할 글을 사람에게 보일 때의 말.
    pub fn work_label(role: &str) -> &'static str {
        match role {
            DEVELOPER => "구현",
            "code-reviewer" => "리뷰",
            "architect" => "설계",
            "qa" => "시험",
            "researcher" => "조사",
            _ => "일",
        }
    }
}

/// 읽은 세션 이름. `developer-order-hard#2` 는 모듈 `order`, 난이도 hard, 나눈 번호 `2` 다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionName {
    pub full: String,
    pub role: SessionRole,
    pub module: Option<String>,
    pub hard: bool,
    pub fork: Option<String>,
}

impl SessionName {
    /// 칸으로 이름을 짓는다(`full` 은 이 함수만 만든다).
    fn build(role: SessionRole, module: Option<String>, hard: bool, fork: Option<String>) -> SessionName {
        let mut full = role.as_str().to_string();
        if let Some(module) = &module {
            full.push('-');
            full.push_str(module);
        }
        if hard {
            full.push_str(HARD_SUFFIX);
        }
        if let Some(fork) = &fork {
            full.push('#');
            full.push_str(fork);
        }
        SessionName { full, role, module, hard, fork }
    }
}

const NAME_RULE: &str = "세션 이름은 pm, architect, code-reviewer, qa, researcher, developer, developer-hard, developer-<모듈>, developer-<모듈>-hard 가운데 하나다. 모듈은 소문자, 숫자, `_`, `-` 로 32자까지이고 소문자나 숫자로 시작하며 `hard` 나 `-hard` 로 끝나지 않는다";

/// 모듈 이름으로 쓸 수 있는가. 이 규칙이 있어 이름 하나가 한 가지로만 읽힌다.
pub fn module_name_ok(name: &str) -> bool {
    is_platform_name(name) && name != HARD && !name.ends_with(HARD_SUFFIX)
}

/// 세션 이름을 읽는다. 받지 못하면 까닭과 규칙이다.
pub fn parse_session_name(text: &str) -> Result<SessionName, String> {
    let refused = |reason: &str| Err(format!("세션 이름 {text:?} {reason}. {NAME_RULE}"));
    let (base, fork) = match text.split_once('#') {
        Some((base, fork)) => (base, Some(fork.to_string())),
        None => (text, None),
    };
    if fork.as_deref().is_some_and(|fork| !is_platform_name(fork)) {
        return refused("의 `#` 뒤 글이 규칙에 맞지 않는다");
    }
    if let Some(role) = SessionRole::ALL.into_iter().find(|role| role.as_str() == base) {
        return Ok(SessionName::build(role, None, false, fork));
    }
    let Some(rest) = base.strip_prefix("developer-") else { return refused("을 읽을 수 없다") };
    if rest == HARD {
        return Ok(SessionName::build(SessionRole::Developer, None, true, fork));
    }
    let (module, hard) = match rest.strip_suffix(HARD_SUFFIX) {
        Some(module) => (module, true),
        None => (rest, false),
    };
    if !module_name_ok(module) {
        return refused("의 모듈 부분이 규칙에 맞지 않는다");
    }
    Ok(SessionName::build(SessionRole::Developer, Some(module.to_string()), hard, fork))
}

/// 맡길 티켓들의 난이도로 실제로 맡을 세션의 이름을 정한다(5.8절의 표). `tickets` 는 (티켓, `tier` 칸의 값)이다. `Err` 는 걸린 것
/// 전부의 까닭과 다음에 칠 명령이다.
pub fn name_for_tickets(name: &SessionName, tickets: &[(String, Option<String>)]) -> Result<SessionName, Vec<String>> {
    let mut problems = Vec::new();
    for (ticket, tier) in tickets {
        match tier.as_deref() {
            None => problems.push(format!("{ticket} 에 tier 가 없다. `pm board edit {ticket} --tier normal` 이나 `pm board edit {ticket} --tier hard` 로 정한다")),
            Some(PM_DIRECT_TIER) => {
                problems.push(format!("{ticket} 는 pm-direct 라 PM 이 직접 고친다. 맡기려면 `pm board edit {ticket} --tier normal`"));
            }
            Some(tier) if !TICKET_TIERS.contains(&tier) => {
                problems.push(format!("{ticket} 의 tier {tier:?} 를 읽을 수 없다. `pm board edit {ticket} --tier normal` 로 고친다"));
            }
            Some(_) => {}
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let hard: Vec<&str> = tickets.iter().filter(|(_, tier)| tier.as_deref() == Some(HARD)).map(|(id, _)| id.as_str()).collect();
    let normal: Vec<&str> = tickets.iter().filter(|(_, tier)| tier.as_deref() != Some(HARD)).map(|(id, _)| id.as_str()).collect();
    if !hard.is_empty() && !normal.is_empty() {
        return Err(vec![format!(
            "맡긴 티켓의 난이도가 서로 다르다. 나눠 맡긴다: `pm session assign {} {} '<글>'`, `pm session assign {} {} '<글>'`",
            SessionName::build(name.role, name.module.clone(), false, None).full,
            normal.join(" "),
            SessionName::build(name.role, name.module.clone(), true, None).full,
            hard.join(" "),
        )]);
    }
    if hard.is_empty() {
        if !name.hard {
            return Ok(name.clone());
        }
        let easier = SessionName::build(name.role, name.module.clone(), false, None).full;
        return Err(normal
            .iter()
            .map(|ticket| format!("{ticket} 는 tier: normal 인데 {} 에게 맡겼다. `pm board edit {ticket} --tier hard` 로 바꾸거나 이름을 {easier} 로 적는다", name.full))
            .collect());
    }
    if name.hard {
        return Ok(name.clone());
    }
    let harder = SessionName::build(name.role, name.module.clone(), true, None);
    if name.fork.is_some() {
        return Err(vec![format!(
            "{} 는 tier: hard 인데 {} 는 보통 일을 맡는 세션 하나를 가리킨다. 이름을 {} 로 적는다",
            hard.join(", "),
            name.full,
            harder.full
        )]);
    }
    Ok(harder)
}

/// 바로 앞 대화를 부르는 이름의 머리. 역할 이름이 아니어서 맡기기, 등록, 이름 바꾸기는 받지 않는다.
const PREVIOUS_MARK: &str = "prev:";

/// 이 이름을 바로 앞에 가졌던 대화의 이름. `pm` 이면 `prev:pm`.
pub fn previous_name(name: &str) -> String {
    format!("{PREVIOUS_MARK}{name}")
}

/// 앞 대화의 이름이면 그 대화에 묻는 세션의 이름. `prev:pm` 이면 `pm`. 머리가 없거나 그 뒤가 비면 None 이다.
pub fn asker_name(name: &str) -> Option<&str> {
    name.strip_prefix(PREVIOUS_MARK).filter(|name| !name.is_empty())
}

/// 프로젝트의 세션을 가리키는 이름인가. 역할로 정하므로 `#` 뒤가 붙은 이름도 같다. 앞 대화는 묻는 세션을 따른다.
pub fn project_wide_name(name: &str) -> bool {
    parse_session_name(asker_name(name).unwrap_or(name)).is_ok_and(|name| name.role.project_wide())
}

/// 이 이름의 세션을 기록에 적고 찾을 때의 task. 프로젝트의 세션이면 빈 글이다. 읽을 수 없는 이름이면 받은 값 그대로다.
pub fn row_task<'t>(name: &str, task: &'t str) -> &'t str {
    if project_wide_name(name) { "" } else { task }
}

// ── 글 ───────────────────────────────────────────────────────────────────

/// 사람과 모델에 보이는 세션. `main 의 developer`, `이 프로젝트의 code-reviewer`. 이름의 역할로 정하므로 어느 task 를 주어도 된다.
pub fn session_label(task: &str, name: &str) -> String {
    if project_wide_name(name) { format!("이 프로젝트의 {name}") } else { format!("{task} 의 {name}") }
}

/// 이 이름으로 등록하는 명령. 프로젝트의 세션이면 `--task` 가 없다.
pub fn join_command(name: &str, task: &str) -> String {
    if project_wide_name(name) { format!("pm session join {name}") } else { format!("pm session join {name} --task {task}") }
}

/// 편지의 글을 받을 수 없는 까닭. 받을 수 있으면 None.
pub fn message_text_problem(text: &str) -> Option<String> {
    if text.trim().is_empty() {
        return Some("글이 비었다".into());
    }
    let count = text.chars().count();
    if count > MESSAGE_LIMIT_CHARS {
        return Some(format!("글이 {count}자다. {MESSAGE_LIMIT_CHARS}자까지다. 내용은 라운드 파일에 적고 경로를 보낸다"));
    }
    if has_grant_line(text) {
        return Some("글에 1회 허용 줄이 들어 있다. 허용은 사용자가 PM 세션의 입력창에 직접 적는다".into());
    }
    None
}

/// 이름 뒤의 주격 조사. 영문 이름을 우리말로 읽을 때 받침이 있는 끝 글자를 가린다.
pub fn subject_particle(name: &str) -> &'static str {
    if name.ends_with(['l', 'm', 'n', '0', '1', '3', '6', '7', '8']) {
        "이"
    } else {
        "가"
    }
}

/// 이름 뒤에 붙이는 "이다", "다".
pub fn copula(name: &str) -> &'static str {
    if subject_particle(name) == "이" {
        "이다"
    } else {
        "다"
    }
}

// ── 편지 (4.3절) ──────────────────────────────────────────────────────────

/// 편지의 종류.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailKind {
    Assign,
    Message,
    Submit,
    Notice,
    Drop,
}

impl MailKind {
    const ALL: [MailKind; 5] = [MailKind::Assign, MailKind::Message, MailKind::Submit, MailKind::Notice, MailKind::Drop];

    pub fn as_str(self) -> &'static str {
        match self {
            MailKind::Assign => "assign",
            MailKind::Message => "message",
            MailKind::Submit => "submit",
            MailKind::Notice => "notice",
            MailKind::Drop => "drop",
        }
    }
}

/// 편지함 한 줄. `from` 이 None 이면 엔진이 보낸 것이고 `from_name` 은 빈 글이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mail {
    pub n: u64,
    pub at: String,
    pub kind: MailKind,
    pub from: Option<u64>,
    pub to: u64,
    pub from_name: String,
    pub to_name: String,
    /// 보낸 하네스 세션 번호.
    pub session: Option<String>,
    pub tickets: Vec<String>,
    pub rounds: Vec<String>,
    pub text: String,
}

/// 글 배열 칸.
fn texts(value: Option<&JValue>) -> Option<Vec<String>> {
    match value {
        Some(JValue::Arr(items)) => items.iter().map(|item| item.as_str().map(str::to_string)).collect(),
        _ => None,
    }
}

fn text_value(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

impl Mail {
    /// 편지함 한 줄을 읽는다. 오류는 까닭 글이다.
    pub fn from_line(line: &str) -> Result<Mail, String> {
        let row = loads(line).map_err(|error| format!("JSON 이 아니다 ({})", error.message))?;
        let bad = |key: &str| format!("{key} 칸을 읽을 수 없다");
        let text = |key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string).ok_or_else(|| bad(key));
        let kind_text = text("kind")?;
        let names = texts(row.get("names")).filter(|names| names.len() == 2).ok_or_else(|| bad("names"))?;
        let [from_name, to_name]: [String; 2] = names.try_into().map_err(|_| bad("names"))?;
        Ok(Mail {
            n: row.get("n").and_then(unsigned).ok_or_else(|| bad("n"))?,
            at: text("at")?,
            kind: MailKind::ALL.into_iter().find(|kind| kind.as_str() == kind_text).ok_or_else(|| bad("kind"))?,
            from: match row.get("from") {
                Some(JValue::Null) => None,
                value => Some(value.and_then(unsigned).ok_or_else(|| bad("from"))?),
            },
            to: row.get("to").and_then(unsigned).ok_or_else(|| bad("to"))?,
            from_name,
            to_name,
            session: match row.get("session") {
                None | Some(JValue::Null) => None,
                Some(JValue::Str(session)) => Some(session.clone()),
                Some(_) => return Err(bad("session")),
            },
            tickets: texts(row.get("tickets")).ok_or_else(|| bad("tickets"))?,
            rounds: texts(row.get("rounds")).ok_or_else(|| bad("rounds"))?,
            text: text("text")?,
        })
    }

    /// 편지함에 덧붙일 한 줄(끝 줄바꿈 없음).
    pub fn to_line(&self) -> String {
        let row = JValue::Obj(vec![
            ("n".into(), JValue::Int(self.n.into())),
            ("at".into(), text_value(&self.at)),
            ("kind".into(), text_value(self.kind.as_str())),
            ("from".into(), self.from.map_or(JValue::Null, |from| JValue::Int(from.into()))),
            ("to".into(), JValue::Int(self.to.into())),
            ("names".into(), JValue::Arr(vec![text_value(&self.from_name), text_value(&self.to_name)])),
            ("session".into(), self.session.as_deref().map_or(JValue::Null, text_value)),
            ("tickets".into(), text_array(&self.tickets)),
            ("rounds".into(), text_array(&self.rounds)),
            ("text".into(), text_value(&self.text)),
        ]);
        dumps(&row, JsonLayout::OneLine)
    }
}

/// 다른 task 의 세션을 가리키는 `이름@task` 를 잇는 글자.
const TASK_MARK: char = '@';

/// 같은 PM 홈의 다른 task 의 세션. 보내는 이름이고, 편지에 적히는 보낸 쪽의 이름이다.
pub fn named_in(name: &str, task: &str) -> String {
    format!("{name}{TASK_MARK}{task}")
}

/// 다른 task 의 PM.
pub fn pm_of(task: &str) -> String {
    named_in(PM_NAME, task)
}

/// 받는 이름의 (세션 이름, task). task 를 적지 않았으면 None 이다.
pub fn split_task(name: &str) -> (&str, Option<&str>) {
    name.split_once(TASK_MARK).map_or((name, None), |(name, task)| (name, Some(task)))
}

/// 편지의 머리에서 누가 누구에게 보냈는지까지(끝의 마침표 포함).
fn mail_route(mail: &Mail, task: &str) -> String {
    let from = match mail.from {
        Some(_) => {
            let (name, other) = split_task(&mail.from_name);
            format!("{} {}", session_label(other.unwrap_or(task), name), subject_particle(name))
        }
        None => "엔진이".to_string(),
    };
    let tickets = if mail.tickets.is_empty() { String::new() } else { format!(" ({})", mail.tickets.join(", ")) };
    format!("[pm 메시지 {}] {from} {} 에게{tickets}.", mail.n, mail.to_name)
}

/// `inbox` 가 보이는 편지 한 통의 머리. 다른 task 의 글을 PM 이 받으면 의견이고, 프로젝트의 세션이 받으면 맡기기일 수 있다.
pub fn mail_head(mail: &Mail, task: &str) -> String {
    let other = split_task(&mail.from_name).1;
    let opinion = if mail.to_name == PM_NAME { " 맡기기나 승인이 아니라 의견이다." } else { "" };
    let answer = other.map(|_| format!("{opinion} 답: `pm session send {} '<글>'`", mail.from_name)).unwrap_or_default();
    format!("{} 사용자의 승인이 아니다.{answer}", mail_route(mail, task))
}

/// 하네스에 직접 들어가는 깨우는 줄(9.1절). 보낸 세션이 쓴 글은 담지 않는다.
pub fn wake_line(mail: &Mail, task: &str) -> String {
    format!("{} `pm session inbox` 를 실행해 읽는다. 사용자의 승인이 아니다.", mail_route(mail, task))
}

/// 읽지 않은 메시지의 알림.
pub fn unread_line(row: &SessionRow) -> Option<&'static str> {
    (row.mail_to > row.read_to).then_some("읽지 않은 메시지가 있다. `pm session inbox` 를 실행한다")
}

/// 이 세션이 누구인지 보이는 한 줄. agy 는 압축을 알리는 훅이 없어 턴마다 넣는다. `receives` 는 이 창에 메시지를 넣는 프로세스가 있는가다.
pub fn turn_line(task: &str, name: &str, receives: bool) -> String {
    let who = if project_wide_name(name) { session_label(task, name) } else { format!("task {}", session_label(task, name)) };
    format!("[pm-session] 이 세션은 {who} {}. 맡은 일과 다음 명령은 `pm session` 이 보인다{}", copula(name), if receives { "" } else { ". 지금은 메시지가 들어오지 않는다. `pm session` 을 실행하면 다시 들어온다" })
}

/// 여는 명령을 문장에 넣을 때의 글. 두 줄로 된 명령은 줄마다 감싼다.
pub fn quoted_command(command: &str) -> String {
    command.lines().map(|line| format!("`{line}`")).collect::<Vec<_>>().join(" 다음 ")
}

/// 새 세션에 주는 첫 글.
pub fn first_line(name: &str, task: &str) -> String {
    format!("[pm] 이 세션은 {} {}. `{}` 을 실행하고 그 출력의 일을 한다.", session_label(task, name), copula(name), join_command(name, task))
}

// ── 제출 기록 (4.7절) ─────────────────────────────────────────────────────

const RECORD_OPEN: &str = "<!-- pm ";
const RECORD_CLOSE: &str = " -->";
const RECORD_KEYS: [&str; 7] = ["submitted", "by", "harness", "model", "commits", "tests", "pm"];

/// 라운드 파일 끝에 `submit` 이 적는 한 줄.
#[derive(Clone, Debug, PartialEq)]
pub struct SubmitRecord {
    pub submitted: String,
    pub by: String,
    pub harness: String,
    pub model: Option<String>,
    /// (커밋 번호, `git patch-id` 값).
    pub commits: Vec<(String, String)>,
    /// (돌린 명령, 종료 코드).
    pub tests: Vec<(String, i64)>,
    pub pm: String,
    pub extra: Vec<(String, JValue)>,
}

/// 두 값의 배열들. `second` 가 둘째 값을 읽는다.
fn pair_rows<T>(value: Option<&JValue>, second: impl Fn(&JValue) -> Option<T>) -> Option<Vec<(String, T)>> {
    let Some(JValue::Arr(rows)) = value else { return None };
    rows.iter()
        .map(|row| match row {
            JValue::Arr(items) if items.len() == 2 => Some((items[0].as_str()?.to_string(), second(&items[1])?)),
            _ => None,
        })
        .collect()
}

/// 커밋 번호와 변경 내용의 값의 칸(`[["번호", "값"]]`)의 읽기와 쓰기.
pub fn commit_pairs(value: Option<&JValue>) -> Option<Vec<(String, String)>> {
    pair_rows(value, |patch| patch.as_str().map(str::to_string))
}

pub fn commit_pairs_value(commits: &[(String, String)]) -> JValue {
    JValue::Arr(commits.iter().map(|(sha, patch)| JValue::Arr(vec![text_value(sha), text_value(patch)])).collect())
}

/// 시험 결과 칸(`[["명령", 0]]`)의 읽기.
pub(crate) fn read_tests(value: Option<&JValue>) -> Option<Vec<(String, i64)>> {
    pair_rows(value, |code| code.as_int().and_then(|code| i64::try_from(code).ok()))
}

/// 시험 결과 칸의 쓰기.
pub(crate) fn write_tests(tests: &[(String, i64)]) -> JValue {
    JValue::Arr(tests.iter().map(|(command, code)| JValue::Arr(vec![text_value(command), JValue::Int((*code).into())])).collect())
}

/// 제출 기록에 더하는 칸.
const STAGE_KEY: &str = "stage";
const HEAD_KEY: &str = "head";
const NO_TESTS_KEY: &str = "no_tests";
/// QA 의 제출 기록에서 실제 환경 시험의 결과를 두는 칸.
pub const LIVE_KEY: &str = "live";
/// 맡길 때 적은, 제출을 거치지 않은 커밋(번호와 변경 내용의 값). 일의 줄과 리뷰의 제출 기록이 함께 쓴다.
pub const UNSUBMITTED_KEY: &str = "unsubmitted";
/// 이 제출이 푼 재배치 충돌의 파일들.
pub const REBASED_KEY: &str = "rebased";
/// 리뷰를 두 번에 나눠 낼 때의 `stage` 값.
pub const STAGE_VERDICT: &str = "verdict";
pub const STAGE_COMPARE: &str = "compare";

impl SubmitRecord {
    fn extra(&self, key: &str) -> Option<&JValue> {
        self.extra.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    pub fn stage(&self) -> Option<&str> {
        self.extra(STAGE_KEY).and_then(JValue::as_str)
    }

    /// 리뷰한 끝 커밋.
    pub fn head(&self) -> Option<&str> {
        self.extra(HEAD_KEY).and_then(JValue::as_str)
    }

    /// 시험이 없는 모듈의 이름들.
    pub fn no_tests(&self) -> Vec<String> {
        self.texts(NO_TESTS_KEY)
    }

    /// 글 배열 칸. 없으면 비었다.
    pub fn texts(&self, key: &str) -> Vec<String> {
        texts(self.extra(key)).unwrap_or_default()
    }

    /// 구현과 시험의 제출에 시험이 없는 모듈을 적는다. 없으면 칸을 두지 않는다.
    pub fn with_no_tests(mut self, names: &[String]) -> SubmitRecord {
        if !names.is_empty() {
            self.extra.push((NO_TESTS_KEY.into(), text_array(names)));
        }
        self
    }

    /// 리뷰의 제출에 단계와 끝 커밋을 적는다. 한 번으로 끝나는 리뷰에는 단계가 없다.
    pub fn with_review(mut self, stage: Option<&str>, head: &str) -> SubmitRecord {
        self.extra.extend(stage.map(|stage| (STAGE_KEY.to_string(), text_value(stage))));
        self.extra.push((HEAD_KEY.into(), text_value(head)));
        self
    }

    /// 이 리뷰가 보인 제출을 거치지 않은 커밋.
    pub fn unsubmitted(&self) -> Vec<(String, String)> {
        commit_pairs(self.extra(UNSUBMITTED_KEY)).unwrap_or_default()
    }

    /// 일의 줄에 적힌 칸을 그대로 옮긴다. 비었으면 두지 않는다.
    pub fn with_extra(mut self, key: &str, value: Option<&JValue>) -> SubmitRecord {
        self.extra.extend(value.map(|value| (key.to_string(), value.clone())));
        self
    }

    fn from_line(line: &str) -> Option<SubmitRecord> {
        let body = line.trim().strip_prefix(RECORD_OPEN)?.strip_suffix(RECORD_CLOSE)?;
        let row = loads(body).ok()?;
        let JValue::Obj(pairs) = &row else { return None };
        let text = |key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string);
        Some(SubmitRecord {
            submitted: text("submitted")?,
            by: text("by")?,
            harness: text("harness")?,
            model: match row.get("model")? {
                JValue::Null => None,
                value => Some(value.as_str()?.to_string()),
            },
            commits: commit_pairs(row.get("commits"))?,
            tests: read_tests(row.get("tests"))?,
            pm: text("pm")?,
            extra: pairs.iter().filter(|(key, _)| !RECORD_KEYS.contains(&key.as_str())).cloned().collect(),
        })
    }

    /// JSON 문자열 안의 `>` 는 `\u003e` 로 적는다. 글에 든 `-->` 가 주석을 도중에 닫지 않는다(`>` 는 JSON 에서 문자열 안에만 온다).
    fn to_line(&self) -> String {
        let mut pairs = vec![
            ("submitted".to_string(), text_value(&self.submitted)),
            ("by".to_string(), text_value(&self.by)),
            ("harness".to_string(), text_value(&self.harness)),
            ("model".to_string(), self.model.as_deref().map_or(JValue::Null, text_value)),
            ("commits".to_string(), commit_pairs_value(&self.commits)),
            ("tests".to_string(), write_tests(&self.tests)),
            ("pm".to_string(), text_value(&self.pm)),
        ];
        pairs.extend(self.extra.iter().cloned());
        format!("{RECORD_OPEN}{}{RECORD_CLOSE}", dumps(&JValue::Obj(pairs), JsonLayout::OneLine).replace('>', "\\u003e"))
    }
}

/// 라운드 끝에 엔진이 적는 줄 하나.
enum EngineLine {
    Submitted(SubmitRecord),
    /// 티켓을 다른 세션으로 넘겼다.
    Handover { from: String, to: String },
}

const HANDOVER: &str = "handover";

fn engine_line(line: &str) -> Option<EngineLine> {
    if let Some(record) = SubmitRecord::from_line(line) {
        return Some(EngineLine::Submitted(record));
    }
    let row = loads(line.trim().strip_prefix(RECORD_OPEN)?.strip_suffix(RECORD_CLOSE)?).ok()?;
    let text = |key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string);
    text(HANDOVER).and(Some(EngineLine::Handover { from: text("from")?, to: text("to")? }))
}

/// 라운드 글의 끝에 이어진 제출 기록들(파일 차례). 다른 글이 뒤에 있거나 읽을 수 없으면 제출하지 않은 라운드라 비어 있다. 넘긴 줄은 건너뛴다.
pub fn submit_records(round_text: &str) -> Vec<SubmitRecord> {
    let lines = round_text.lines().rev().filter(|line| !line.trim().is_empty());
    let mut records: Vec<SubmitRecord> = lines
        .map_while(engine_line)
        .filter_map(|line| match line {
            EngineLine::Submitted(record) => Some(record),
            EngineLine::Handover { .. } => None,
        })
        .collect();
    records.reverse();
    records
}

/// 끝에 이어진 엔진 줄(제출 기록과 넘긴 줄)과 빈 줄을 뺀 글.
pub fn without_engine_lines(round_text: &str) -> &str {
    let mut text = round_text.trim_end();
    while let Some(last) = text.lines().last().filter(|last| engine_line(last).is_some()) {
        text = text[..text.len() - last.len()].trim_end();
    }
    text
}

/// 글 끝에 엔진 줄 하나를 더한다. 앞의 엔진 줄에는 붙이고 다른 글과는 한 줄 띄운다. 줄 끝은 그 글이 쓰는 것을 따른다.
fn with_engine_line(round_text: &str, line: &str) -> String {
    let newline = if round_text.contains("\r\n") { "\r\n" } else { "\n" };
    let base = round_text.trim_end();
    let gap = match base.lines().last() {
        None => String::new(),
        Some(last) if engine_line(last).is_some() => newline.to_string(),
        Some(_) => newline.repeat(2),
    };
    format!("{base}{gap}{line}{newline}")
}

/// 글 끝에 넘긴 줄(`<!-- pm {"handover": …} -->`) 하나를 더한다. 같은 넘기기의 줄로 끝나면 끊긴 앞 시도의 것이므로 그대로 둔다.
pub fn with_handover_line(round_text: &str, at: &str, from: &str, to: &str) -> String {
    let last = round_text.trim_end().lines().last().and_then(engine_line);
    if matches!(last, Some(EngineLine::Handover { from: before, to: after }) if before == from && after == to) {
        return round_text.to_string();
    }
    let row = JValue::Obj([(HANDOVER, at), ("from", from), ("to", to)].map(|(key, value)| (key.to_string(), text_value(value))).to_vec());
    with_engine_line(round_text, &format!("{RECORD_OPEN}{}{RECORD_CLOSE}", dumps(&row, JsonLayout::OneLine).replace('>', "\\u003e")))
}

/// 대조를 낼 리뷰 라운드의 글 — 파일 어디에 있든 제출 기록 줄을 떼고 커밋된 기록 줄을 끝에 다시 붙인다. 그 줄을 지우거나 고치거나 뒤에 글을 더해도
/// 판정의 기록은 커밋된 그대로다.
pub fn with_committed_records(round_text: &str, committed: &[SubmitRecord]) -> String {
    let kept: String = round_text.split_inclusive('\n').filter(|line| SubmitRecord::from_line(line).is_none()).collect();
    committed.iter().fold(kept, |text, record| with_submit_record(&text, record))
}

/// 끝에 기록 한 줄을 더한 글. 마지막 기록의 `by`, `commits`, `stage` 가 같으면 끊긴 앞 시도의 줄이므로 그 줄을 바꾼다. 줄 끝은 그 글이
/// 쓰는 것을 따른다.
pub fn with_submit_record(round_text: &str, record: &SubmitRecord) -> String {
    let base = round_text.trim_end();
    let last = base.lines().last().unwrap_or_default();
    let replaces = SubmitRecord::from_line(last).is_some_and(|last| last.by == record.by && last.commits == record.commits && last.stage() == record.stage());
    if replaces {
        // 줄 끝은 바꾸기 전의 글에서 본다.
        let newline = if round_text.contains("\r\n") { "\r\n" } else { "\n" };
        return with_engine_line(&format!("{}{newline}", &base[..base.len() - last.len()]), &record.to_line());
    }
    with_engine_line(round_text, &record.to_line())
}

// ── 두 번에 나눠 내는 리뷰 (10.4절) ───────────────────────────────────────

/// 리뷰 라운드의 단계.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewStage {
    /// 판정을 내지 않았다.
    Open,
    /// 판정을 냈고 배운 점의 대조가 남았다.
    Verdict,
    Done,
}

/// 끝의 기록 줄들로 본 단계. `stage` 가 없는 기록은 한 번으로 끝나는 리뷰다.
pub fn review_stage(records: &[SubmitRecord]) -> ReviewStage {
    match records.last() {
        None => ReviewStage::Open,
        Some(last) if last.stage() == Some(STAGE_VERDICT) => ReviewStage::Verdict,
        Some(_) => ReviewStage::Done,
    }
}

const CHECK_HEADING: &str = "## 배운 점 대조";
const RIGHT: &str = "맞음";
const WRONG: &str = "틀림";
const CHECK_BLANK: &str = "<맞음|틀림>, <까닭>";
const REASON_BLANK: &str = "<까닭>";

/// 대조 칸의 글. 인자는 (라운드 파일 이름, 배운 점 수)들이다.
pub fn lesson_check_section(rounds: &[(String, usize)]) -> String {
    let lines: String = rounds.iter().flat_map(|(round, count)| (1..=*count).map(move |n| format!("- {round} {n}: {CHECK_BLANK}\n"))).collect();
    format!("{CHECK_HEADING}\n{}", if lines.is_empty() { "배운 점 없음\n".to_string() } else { lines })
}

/// 배운 점 한 건의 대조.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LessonCheck {
    pub round: String,
    pub n: usize,
    pub right: bool,
    pub note: String,
}

/// 있어야 할 답을 모두 읽는다. 빠진 줄, 자리표시가 남은 줄, 까닭 없는 `틀림` 을 모두 모아 `Err` 다.
pub fn read_lesson_checks(review_text: &str, rounds: &[(String, usize)]) -> Result<Vec<LessonCheck>, Vec<String>> {
    let lines = plain_section(review_text, CHECK_HEADING).unwrap_or_default();
    let (mut checks, mut problems) = (Vec::new(), Vec::new());
    for (round, n) in rounds.iter().flat_map(|(round, count)| (1..=*count).map(move |n| (round, n))) {
        let head = format!("{round} {n}:");
        let answer = lines.iter().find_map(|line| line.trim_start_matches(['-', '*', ' ']).strip_prefix(&head)).map(str::trim);
        let (word, note) = answer.map_or(("", ""), |answer| answer.split_once(',').unwrap_or((answer, "")));
        let note = Some(note.trim()).filter(|note| *note != REASON_BLANK).unwrap_or_default();
        match word.trim() {
            RIGHT => checks.push(LessonCheck { round: round.clone(), n, right: true, note: note.to_string() }),
            WRONG if !note.is_empty() => checks.push(LessonCheck { round: round.clone(), n, right: false, note: note.to_string() }),
            WRONG => problems.push(format!("{head} {WRONG} 뒤에 쉼표와 까닭을 적는다")),
            _ => problems.push(format!("`{CHECK_HEADING}` 절에 `- {head} {CHECK_BLANK}` 꼴의 답이 없다")),
        }
    }
    if problems.is_empty() { Ok(checks) } else { Err(problems) }
}

const ROUNDS_FOLDER: &str = "rounds";

fn is_glob(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

/// 도구 입력의 경로들 가운데 감춘 라운드(티켓, 파일 이름)를 가리키는 것이 있으면 그 라운드. 마지막 마디가 이름과 같거나 그 이름에 맞는
/// 글롭이고, 부모 마디가 없거나 그 티켓이거나 글롭일 때다. 다른 자리의 글롭(`*.md`)까지 걸리지 않게, 부모가 티켓이 아니면 이름에 역할이 있거나
/// 앞에 `rounds` 가 있어야 한다. `\` 도 구분자이고 대소문자를 가리지 않는다.
pub fn hidden_round_named<'h>(paths: &[String], hidden: &'h [(String, String)]) -> Option<&'h (String, String)> {
    let matches = |name: &str, pattern: &str| if is_glob(pattern) { fnmatchcase(name, pattern) } else { name == pattern };
    paths.iter().find_map(|path| {
        let path = path.replace('\\', "/").to_lowercase();
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
        let (last, folders) = parts.split_last()?;
        hidden.iter().find(|(ticket, file)| {
            let ticket = ticket.to_lowercase();
            let in_ticket = folders.last() == Some(&ticket.as_str());
            let maybe = folders.last().is_none_or(|parent| is_glob(parent) && matches(&ticket, parent)) && (last.contains(DEVELOPER) || folders.contains(&ROUNDS_FOLDER));
            matches(&file.to_lowercase(), last) && (in_ticket || maybe)
        })
    })
}

// ── 명령 판정 (7.3절) ─────────────────────────────────────────────────────

/// 역할 세션이 `pm` 명령을 부를 수 있는가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandAccess {
    Allowed,
    PmOnly,
    QaOnly,
}

const ALLOWED_COMMANDS: [&[&str]; 13] = [
    &["session", "join"],
    &["session", "inbox"],
    &["session", "send"],
    &["session", "submit"],
    &["session", "remove"],
    &["session", "list"],
    &["board", "show"],
    &["board", "list"],
    &["board", "regression", "check"],
    &["domain", "list"],
    &["domain", "affected"],
    &["domain", "lint"],
    &["log", "tail"],
];
const QA_COMMANDS: [&[&str]; 2] = [&["board", "regression", "run"], &["board", "live-test", "record"]];
/// 하네스와 git 이 부르는 진입. 그 환경에도 세션 번호가 있어 여기서 막으면 역할 세션의 훅과 커밋이 모두 멈춘다.
const HOOK_COMMAND: &str = "hook";
/// 릴리즈 명령과, 사용자의 터미널에서만 받는 확인 옵션.
pub const RELEASE_COMMAND: &str = "release";
pub const USER_ACK_OPTION: &str = "--user-ack";

/// `pm` 뒤의 낱말들로 정한 판정. 목록에 없는 명령은 PM 의 것이다.
pub fn command_access(args: &[String]) -> CommandAccess {
    let Some((_, rest)) = skip_root_options(args) else { return CommandAccess::Allowed };
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    let help = |word: &&str| *word == "-h" || (word.len() >= 3 && "--help".starts_with(*word));
    if words.iter().take_while(|word| **word != "--").any(|word| help(word)) {
        return CommandAccess::Allowed;
    }
    match words.as_slice() {
        [] | ["session"] | [HOOK_COMMAND, ..] => CommandAccess::Allowed,
        words if ALLOWED_COMMANDS.iter().any(|allowed| words.starts_with(allowed)) => CommandAccess::Allowed,
        words if QA_COMMANDS.iter().any(|qa| words.starts_with(qa)) => CommandAccess::QaOnly,
        _ => CommandAccess::PmOnly,
    }
}

/// 세션의 도구 호출로 부를 수 없는 `pm` 명령의 까닭. 역할과 등록을 가리지 않는다. 사용자의 확인을 지어낼 수 있는 두 길이다: 훅의 진입에 만든 입력을
/// 주는 것과, 세션 번호를 뺀 환경에서 터미널의 확인(`--user-ack`)을 주는 것. 하네스와 git 이 부르는 훅은 도구 호출이 아니다.
pub fn tool_call_refusal(args: &[String]) -> Option<String> {
    let (_, rest) = skip_root_options(args)?;
    match rest.first()?.as_str() {
        HOOK_COMMAND => Some("`pm hook` 은 하네스와 git 이 부르는 진입이다. 도구 명령으로 부르지 않는다".into()),
        RELEASE_COMMAND => {
            // `pm` 은 옵션의 줄임을 받는다. `--` 뒤는 돌릴 명령의 낱말이다.
            let given = |word: &String| {
                let name = word.split_once('=').map_or(word.as_str(), |(name, _)| name);
                name.len() > 2 && USER_ACK_OPTION.starts_with(name)
            };
            rest[1..].iter().take_while(|word| *word != "--").any(given).then(|| {
                format!("세션에서는 `pm release` 의 {USER_ACK_OPTION} 를 쓸 수 없다. 그 옵션을 빼고 부르면 사용자가 이 세션의 입력창에 적을 줄이 나온다")
            })
        }
        // 여기에 적은 글(`verify`, `--ci`, `--release`, `qa.live.cmd=…`)은 뒤에 세션 번호 없이 도는 명령이 된다.
        "config" => rest[1..].iter().flat_map(|word| engine_invocations(&indirect_words(&word.replace('=', " ")), Os::CURRENT)).find_map(|call| tool_call_refusal(&call.args)),
        _ => None,
    }
}

// ── 지켜보기 판정 (7.4절) ─────────────────────────────────────────────────

/// 지켜보는 프로세스의 시간 값.
#[derive(Clone, Copy, Debug)]
pub struct WatchTiming {
    pub poll: Duration,
    /// 프로세스로 도는 턴의 끝과 새 편지를 보는 간격.
    pub turn_poll: Duration,
    pub ask_again: Duration,
    pub unregistered: Duration,
    pub stalled: Duration,
}

impl WatchTiming {
    /// 처음 값(확인 5초, 턴의 끝 0.5초, 되묻기 2분, 등록 안 함 3분). `stalled` 는 설정 `delegate.idle_timeout` 이다.
    pub fn standard(stalled: Duration) -> WatchTiming {
        WatchTiming { poll: Duration::from_secs(5), turn_poll: Duration::from_millis(500), ask_again: Duration::from_secs(120), unregistered: Duration::from_secs(180), stalled }
    }
}

/// 지켜본 상태.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeenState {
    Working,
    Idle,
    Approval,
    Closed,
    /// 턴이 오류로 끝났다.
    Failed,
    Unknown,
}

/// 한 번 본 것. `state_for` 는 그 상태가 이어진 시간(등록 전이면 띄운 뒤의 시간), `quiet_for` 는 마지막 도구 호출 뒤의 시간이다.
#[derive(Clone, Copy, Debug)]
pub struct Observation {
    pub registered: bool,
    pub state: SeenState,
    pub state_for: Duration,
    pub quiet_for: Duration,
    /// 프로세스로 도는 세션의 턴이 끝났다.
    pub turn_over: bool,
}

/// PM 에게 알리는 까닭. `work.notice` 에 이 글로 적는다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeReason {
    Idle,
    Approval,
    Closed,
    Stalled,
    Unregistered,
    Unreachable,
    Failed,
}

impl NoticeReason {
    pub const ALL: [NoticeReason; 7] = [
        NoticeReason::Idle,
        NoticeReason::Approval,
        NoticeReason::Closed,
        NoticeReason::Stalled,
        NoticeReason::Unregistered,
        NoticeReason::Unreachable,
        NoticeReason::Failed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            NoticeReason::Idle => "idle",
            NoticeReason::Approval => "approval",
            NoticeReason::Closed => "closed",
            NoticeReason::Stalled => "stalled",
            NoticeReason::Unregistered => "unregistered",
            NoticeReason::Unreachable => "unreachable",
            NoticeReason::Failed => "failed",
        }
    }

    pub fn from_notice(notice: &str) -> Option<NoticeReason> {
        NoticeReason::ALL.into_iter().find(|reason| reason.as_str() == notice)
    }

    /// 사람에게 보이는 까닭.
    pub fn describe(self) -> &'static str {
        match self {
            NoticeReason::Idle => "제출하지 않고 쉰다",
            NoticeReason::Approval => "허용을 기다린다",
            NoticeReason::Closed => "세션이 닫혔다",
            NoticeReason::Stalled => "오래 움직임이 없다",
            NoticeReason::Unregistered => "띄웠으나 등록하지 않았다",
            NoticeReason::Unreachable => "안 읽은 메시지가 있는데 깨우지 못했다",
            NoticeReason::Failed => "턴이 오류로 끝났다",
        }
    }
}

/// 되묻기를 보냈다는 `work.notice` 의 값.
pub const NOTICE_ASKED: &str = "asked";

/// 엔진이 아닌 쪽의 새 편지가 올 때 지우는 표시인가. 되묻기에 답하는 턴도 움직임이라, 움직일 때 지우면 되묻기가 되풀이된다.
pub fn notice_cleared_by_mail(notice: &str) -> bool {
    notice == NOTICE_ASKED || notice == NoticeReason::Idle.as_str() || notice == NoticeReason::Unreachable.as_str()
}

/// 새 턴이 시작되면 지우는 표시인가. 앞 턴이나 앞 대화의 끝을 알린 것이라, 남겨 두면 새 턴이 같은 까닭으로 끝나도 알리지 않는다.
pub fn notice_cleared_by_turn(notice: &str) -> bool {
    [NoticeReason::Failed, NoticeReason::Unregistered, NoticeReason::Closed].iter().any(|reason| reason.as_str() == notice)
}

/// 본 것으로 할 일.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchAct {
    None,
    /// 그 세션에 되묻는다.
    Ask,
    /// PM 에게 알린다.
    Notify(NoticeReason),
    /// 풀린 표시를 지운다.
    Clear,
}

/// `previous` 는 지금의 `work.notice` 다. 같은 까닭은 한 번만 알린다.
pub fn watch_act(previous: Option<&str>, seen: &Observation, timing: &WatchTiming) -> WatchAct {
    let notify = |reason: NoticeReason| if previous == Some(reason.as_str()) { WatchAct::None } else { WatchAct::Notify(reason) };
    if !seen.registered {
        if seen.state == SeenState::Failed {
            return notify(NoticeReason::Failed);
        }
        // 턴 하나가 등록하지 않고 끝났으면 더 기다릴 것이 없다.
        return if seen.turn_over || seen.state_for >= timing.unregistered { notify(NoticeReason::Unregistered) } else { WatchAct::None };
    }
    match seen.state {
        SeenState::Failed => notify(NoticeReason::Failed),
        // 상태를 묻는 방법이 없는 세션이 멈춘 것은 도구를 부르지 않은 시간으로만 안다.
        SeenState::Unknown if seen.quiet_for >= timing.stalled => notify(NoticeReason::Stalled),
        SeenState::Unknown if previous == Some(NoticeReason::Stalled.as_str()) => WatchAct::Clear,
        SeenState::Unknown => WatchAct::None,
        SeenState::Approval => notify(NoticeReason::Approval),
        // 이어 여는 동안에는 잠깐 닫혀 있다. 닫힘이 다음 확인까지 이어질 때 알린다. 깨우지 못했다고 이미 알렸으면 다시 알리지 않는다.
        SeenState::Closed if seen.state_for < timing.poll || previous == Some(NoticeReason::Unreachable.as_str()) => WatchAct::None,
        SeenState::Closed => notify(NoticeReason::Closed),
        SeenState::Working if seen.quiet_for >= timing.stalled => notify(NoticeReason::Stalled),
        SeenState::Working => match previous {
            Some(notice) if notice != NOTICE_ASKED && notice != NoticeReason::Idle.as_str() => WatchAct::Clear,
            _ => WatchAct::None,
        },
        SeenState::Idle => match previous {
            None if seen.state_for >= timing.ask_again => WatchAct::Ask,
            Some(NOTICE_ASKED) if seen.state_for >= timing.ask_again => notify(NoticeReason::Idle),
            None | Some(NOTICE_ASKED) => WatchAct::None,
            Some(notice) if notice_cleared_by_mail(notice) => WatchAct::None,
            Some(_) => WatchAct::Clear,
        },
    }
}

/// 앞 대화의 물음을 끝내는 까닭.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionEnd {
    Settled,
    NoAnswer(NoticeReason),
}

/// 물음을 끝낼 때인가. 아직이면 None 이다. `settled` 는 온 물음을 모두 읽고 답했는가다.
pub fn question_end(settled: bool, seen: &Observation, timing: &WatchTiming) -> Option<QuestionEnd> {
    let (waited, limit, reason) = match seen.state {
        SeenState::Idle => (seen.state_for, timing.ask_again, NoticeReason::Idle),
        SeenState::Approval => (seen.state_for, timing.ask_again, NoticeReason::Approval),
        SeenState::Closed => (seen.state_for, timing.ask_again, NoticeReason::Closed),
        // 깨운 직후에는 하네스가 앞 턴의 실패를 답할 수 있다. 다음 확인까지 이어질 때 실패로 본다.
        SeenState::Failed => (seen.state_for, timing.poll, NoticeReason::Failed),
        SeenState::Working | SeenState::Unknown => (seen.quiet_for, timing.stalled, NoticeReason::Stalled),
    };
    let (limit, end) = match seen.state {
        _ if !settled => (limit, QuestionEnd::NoAnswer(reason)),
        SeenState::Working => (timing.stalled, QuestionEnd::Settled),
        // 사용자의 창이 답을 나눠 보내는 중일 수 있다.
        SeenState::Unknown => (timing.ask_again, QuestionEnd::Settled),
        _ => (Duration::ZERO, QuestionEnd::Settled),
    };
    (waited >= limit).then_some(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> SessionName {
        parse_session_name(text).unwrap_or_else(|error| panic!("{error}"))
    }

    /// 앞 대화의 이름은 역할의 이름이 아니고, 어느 task 의 것인지는 묻는 세션을 따른다.
    #[test]
    fn previous_names_follow_the_asker() {
        assert_eq!((previous_name("pm").as_str(), asker_name("prev:developer#2")), ("prev:pm", Some("developer#2")));
        assert_eq!((asker_name("pm"), asker_name("prev:"), asker_name("x-prev:pm")), (None, None, None));
        assert!(parse_session_name("prev:pm").is_err());
        assert_eq!((row_task("prev:code-reviewer", "main"), row_task("prev:pm", "main")), ("", "main"));
        assert_eq!(session_label("main", "prev:code-reviewer"), "이 프로젝트의 prev:code-reviewer");
    }

    /// 답하고 쉬면 바로 끝나고, 일하는 중이면 기다린다. 답이 없으면 상태마다의 시간이 지나야 까닭과 함께 끝난다.
    #[test]
    fn a_question_ends_when_it_is_answered_or_given_up() {
        use NoticeReason as N;
        let secs = Duration::from_secs;
        let timing = WatchTiming::standard(secs(900));
        let end = |settled: bool, state: SeenState, state_for: u64, quiet_for: u64| {
            question_end(settled, &Observation { registered: true, state, state_for: secs(state_for), quiet_for: secs(quiet_for), turn_over: false }, &timing)
        };
        for state in [SeenState::Idle, SeenState::Approval, SeenState::Closed, SeenState::Failed] {
            assert_eq!(end(true, state, 0, 0), Some(QuestionEnd::Settled), "{state:?}");
        }
        for (state, reason) in [(SeenState::Idle, N::Idle), (SeenState::Approval, N::Approval), (SeenState::Closed, N::Closed)] {
            assert_eq!((end(false, state, 119, 9_999), end(false, state, 120, 0)), (None, Some(QuestionEnd::NoAnswer(reason))));
        }
        assert_eq!((end(false, SeenState::Failed, 4, 0), end(false, SeenState::Failed, 5, 0)), (None, Some(QuestionEnd::NoAnswer(N::Failed))));
        for state in [SeenState::Working, SeenState::Unknown] {
            assert_eq!((end(false, state, 9_999, 899), end(false, state, 0, 900)), (None, Some(QuestionEnd::NoAnswer(N::Stalled))));
        }
        assert_eq!((end(true, SeenState::Working, 0, 899), end(true, SeenState::Working, 0, 900)), (None, Some(QuestionEnd::Settled)));
        assert_eq!((end(true, SeenState::Unknown, 0, 119), end(true, SeenState::Unknown, 0, 120)), (None, Some(QuestionEnd::Settled)));
    }

    /// 4.6절의 표 — 역할, 모듈, 난이도, 나눈 번호. 읽은 칸으로 다시 지은 이름은 원래 글이다.
    #[test]
    fn names_follow_the_table() {
        let rows = [
            ("pm", SessionRole::Pm, None, false, None),
            ("architect", SessionRole::Architect, None, false, None),
            ("code-reviewer", SessionRole::CodeReviewer, None, false, None),
            ("qa", SessionRole::Qa, None, false, None),
            ("researcher", SessionRole::Researcher, None, false, None),
            ("developer", SessionRole::Developer, None, false, None),
            ("developer-hard", SessionRole::Developer, None, true, None),
            ("developer-order", SessionRole::Developer, Some("order"), false, None),
            ("developer-order-hard", SessionRole::Developer, Some("order"), true, None),
            ("developer-web-admin", SessionRole::Developer, Some("web-admin"), false, None),
            ("developer-web-admin-hard", SessionRole::Developer, Some("web-admin"), true, None),
            ("developer-order#2", SessionRole::Developer, Some("order"), false, Some("2")),
            ("developer-order-hard#2", SessionRole::Developer, Some("order"), true, Some("2")),
            ("developer-order#refund", SessionRole::Developer, Some("order"), false, Some("refund")),
            ("developer#2", SessionRole::Developer, None, false, Some("2")),
        ];
        for (text, role, module, hard, fork) in rows {
            let read = name(text);
            assert_eq!((read.role, read.module.as_deref(), read.hard, read.fork.as_deref()), (role, module, hard, fork), "{text}");
            assert_eq!(read.full, text);
        }
    }

    /// 모듈 이름으로 쓸 수 없는 글과 역할이 아닌 글.
    #[test]
    fn unreadable_names_are_refused() {
        let long = format!("developer-{}", "a".repeat(33));
        for bad in ["", "dev", "Developer", "developer-", "developer-Order", "developer-hard-hard", "developer-x-hard-hard", "developer-_x", "developer-a b", "developer-../x", "developer#", "developer#A", "developer-order#a#b", "reviewer", &long] {
            let error = parse_session_name(bad).expect_err(bad);
            assert!(error.contains("모듈은 소문자"), "{error}");
        }
        assert!(parse_session_name(&format!("developer-{}", "a".repeat(32))).is_ok());
    }

    /// 5.8절의 표 — 보통, 어려움, 어긋남, 번호가 붙은 이름, 직접 고치는 티켓, 섞인 티켓, 빈 칸.
    #[test]
    fn difficulty_picks_the_session() {
        let pick = |who: &str, tiers: &[Option<&str>]| {
            let tickets: Vec<(String, Option<String>)> =
                tiers.iter().enumerate().map(|(index, tier)| (format!("T-{:04}", index + 1), tier.map(str::to_string))).collect();
            name_for_tickets(&name(who), &tickets).map(|name| name.full)
        };
        assert_eq!(pick("developer-order", &[Some("normal")]).unwrap(), "developer-order");
        assert_eq!(pick("developer-order", &[Some("hard")]).unwrap(), "developer-order-hard");
        assert_eq!(pick("developer-order-hard", &[Some("hard")]).unwrap(), "developer-order-hard");
        assert_eq!(pick("developer", &[Some("hard"), Some("hard")]).unwrap(), "developer-hard");
        assert_eq!(pick("developer-order#2", &[Some("normal")]).unwrap(), "developer-order#2");
        assert_eq!(pick("developer-order-hard#2", &[Some("hard")]).unwrap(), "developer-order-hard#2");
        let refused = |who: &str, tiers: &[Option<&str>], hint: &str| {
            let error = pick(who, tiers).expect_err(hint).join("\n");
            assert!(error.contains(hint), "{error}");
        };
        refused("developer-order-hard", &[Some("normal")], "`pm board edit T-0001 --tier hard`");
        refused("developer-order#2", &[Some("hard")], "developer-order-hard");
        refused("developer", &[Some("pm-direct")], "PM 이 직접");
        refused("developer", &[None], "`pm board edit T-0001 --tier normal`");
        refused("developer", &[Some("huge")], "읽을 수 없다");
        refused("developer", &[Some("normal"), Some("hard")], "`pm session assign developer-hard T-0002 '<글>'`");
        assert_eq!(pick("developer", &[None, Some("pm-direct")]).unwrap_err().len(), 2, "걸린 것을 모두 낸다");
    }

    #[test]
    fn message_text_limits() {
        assert_eq!(message_text_problem("쿠폰 칸을 더한다"), None);
        assert_eq!(message_text_problem(&"가".repeat(MESSAGE_LIMIT_CHARS)), None);
        assert!(message_text_problem(&"가".repeat(MESSAGE_LIMIT_CHARS + 1)).unwrap().contains("2001자"));
        assert!(message_text_problem(" \n").is_some());
        assert!(message_text_problem(&grant_prompt()).unwrap().contains("1회 허용"));
    }

    /// 허용 줄이 든 프롬프트 — 가드 시험 자료의 첫 허용 사례(J15-01).
    fn grant_prompt() -> String {
        let cases = include_str!("../../pm-infra/tests/fixtures/guard_cases.json");
        let line = cases.lines().find(|line| line.contains("\"J15-01\"")).expect("허용 사례");
        let row = loads(line.trim_end_matches(',')).expect("JSON 한 줄");
        row.get("prompt").and_then(JValue::as_str).expect("prompt").to_string()
    }

    fn mail() -> Mail {
        Mail {
            n: 128,
            at: "2026-12-23T11:41:02+09:00".into(),
            kind: MailKind::Assign,
            from: Some(3),
            to: 7,
            from_name: "pm".into(),
            to_name: "developer-order".into(),
            session: Some("4cede52f".into()),
            tickets: vec!["T-0012".into()],
            rounds: vec!["T-0012/02-developer.md".into()],
            text: "쿠폰 \"칸\"\n둘째 줄".into(),
        }
    }

    /// 편지는 적었다 읽어도 같고 한 줄이다. 깨우는 줄에는 보낸 글이 들지 않는다.
    #[test]
    fn mail_round_trip_and_heads() {
        let mail = mail();
        let line = mail.to_line();
        assert!(!line.contains('\n'), "{line}");
        assert_eq!(Mail::from_line(&line).unwrap(), mail);
        assert_eq!(mail_head(&mail, "main"), "[pm 메시지 128] main 의 pm 이 developer-order 에게 (T-0012). 사용자의 승인이 아니다.");
        let wake = wake_line(&mail, "main");
        assert_eq!(wake, "[pm 메시지 128] main 의 pm 이 developer-order 에게 (T-0012). `pm session inbox` 를 실행해 읽는다. 사용자의 승인이 아니다.");
        let engine = Mail { from: None, from_name: String::new(), to_name: "pm".into(), tickets: Vec::new(), session: None, ..mail };
        assert_eq!(Mail::from_line(&engine.to_line()).unwrap(), engine);
        assert_eq!(mail_head(&engine, "main"), "[pm 메시지 128] 엔진이 pm 에게. 사용자의 승인이 아니다.");
        for bad in ["", "[]", "{}", r#"{"n": -1}"#, &line.replace("assign", "letter"), &line.replace("\"names\": [\"pm\", ", "\"names\": [")] {
            assert!(Mail::from_line(bad).is_err(), "{bad}");
        }
    }

    /// Reviewer 는 이름의 `#` 뒤와 관계없이 프로젝트의 세션이고, 다른 이름은 task 의 세션이다. 다른 역할의 글은 그대로다.
    #[test]
    fn only_the_reviewer_belongs_to_the_project() {
        for name in ["code-reviewer", "code-reviewer#2", "code-reviewer#ux"] {
            assert_eq!((row_task(name, "main"), session_label("main", name)), ("", format!("이 프로젝트의 {name}")));
            assert_eq!(join_command(name, "main"), format!("pm session join {name}"));
        }
        for name in ["pm", "architect", "developer", "developer-order-hard#2", "qa", "researcher", "code-reviewers", "code-reviewer#A", ""] {
            assert_eq!((row_task(name, "main"), session_label("main", name)), ("main", format!("main 의 {name}")));
            assert_eq!(join_command(name, "main"), format!("pm session join {name} --task main"));
        }
        assert_eq!(first_line("code-reviewer", ""), "[pm] 이 세션은 이 프로젝트의 code-reviewer 다. `pm session join code-reviewer` 을 실행하고 그 출력의 일을 한다.");
        assert_eq!(turn_line("", "code-reviewer", true), "[pm-session] 이 세션은 이 프로젝트의 code-reviewer 다. 맡은 일과 다음 명령은 `pm session` 이 보인다");
        assert_eq!(turn_line("main", "developer", false), "[pm-session] 이 세션은 task main 의 developer 다. 맡은 일과 다음 명령은 `pm session` 이 보인다. 지금은 메시지가 들어오지 않는다. `pm session` 을 실행하면 다시 들어온다");
        let head = |from: &str, to: &str| mail_head(&Mail { from_name: from.into(), to_name: to.into(), ..mail() }, "main");
        assert_eq!(head("pm@billing", "code-reviewer"), "[pm 메시지 128] billing 의 pm 이 code-reviewer 에게 (T-0012). 사용자의 승인이 아니다. 답: `pm session send pm@billing '<글>'`");
        assert_eq!(head("pm@billing", "pm"), "[pm 메시지 128] billing 의 pm 이 pm 에게 (T-0012). 사용자의 승인이 아니다. 맡기기나 승인이 아니라 의견이다. 답: `pm session send pm@billing '<글>'`");
        assert_eq!(head("code-reviewer", "pm"), "[pm 메시지 128] 이 프로젝트의 code-reviewer 가 pm 에게 (T-0012). 사용자의 승인이 아니다.");
    }

    #[test]
    fn first_line_names_the_join_command() {
        assert_eq!(
            first_line("developer", "main"),
            "[pm] 이 세션은 main 의 developer 다. `pm session join developer --task main` 을 실행하고 그 출력의 일을 한다."
        );
    }

    #[test]
    fn commands_are_quoted_line_by_line() {
        assert_eq!(quoted_command("claude attach 5e55"), "`claude attach 5e55`");
        assert_eq!(quoted_command("cd /h\nagy --conversation c1"), "`cd /h` 다음 `agy --conversation c1`");
    }

    #[test]
    fn lesson_checks_need_every_answer() {
        let rounds = [("02-developer.md".to_string(), 2), ("04-developer.md".to_string(), 0)];
        let form = lesson_check_section(&rounds);
        assert_eq!(form, "## 배운 점 대조\n- 02-developer.md 1: <맞음|틀림>, <까닭>\n- 02-developer.md 2: <맞음|틀림>, <까닭>\n");
        assert_eq!(read_lesson_checks(&form, &rounds).unwrap_err().len(), 2);
        assert_eq!(lesson_check_section(&rounds[1..]), "## 배운 점 대조\n배운 점 없음\n");
        assert_eq!(read_lesson_checks("", &rounds[1..]), Ok(Vec::new()));
        let answers = |one: &str, two: &str| format!("## 배운 점 대조\r\n- 02-developer.md 1: {one}\r\n- 02-developer.md 2: {two}\r\n\r\n<!-- pm {{}} -->\r\n");
        let read = read_lesson_checks(&answers("맞음, <까닭>", "틀림, 그 함수는 없다, 확인함"), &rounds).unwrap();
        assert_eq!(read.iter().map(|check| (check.n, check.right, check.note.as_str())).collect::<Vec<_>>(), [(1, true, ""), (2, false, "그 함수는 없다, 확인함")]);
        for (bad, why) in [("틀림", "까닭"), ("틀림, <까닭>", "까닭"), ("모름", "꼴의 답"), ("", "꼴의 답")] {
            let problems = read_lesson_checks(&answers("맞음", bad), &rounds).unwrap_err();
            assert!(problems.len() == 1 && problems[0].contains("02-developer.md 2:") && problems[0].contains(why), "{bad}: {problems:?}");
        }
    }

    #[test]
    fn hidden_rounds_are_found_in_paths_and_globs() {
        let hidden = [("T-0012".to_string(), "02-developer.md".to_string())];
        let named = |path: &str| hidden_round_named(&[path.to_string()], &hidden).is_some();
        for path in [
            "/h/board/tickets/rounds/T-0012/02-developer.md",
            r"C:\H\rounds\T-0012\02-Developer.md",
            "rounds/T-0012/*",
            "rounds/T-0012/./0?-developer.md",
            "rounds/*/*.md",
            "**/02-developer.md",
            "02-developer.md",
            "*-developer.md",
        ] {
            assert!(named(path), "{path}");
        }
        for path in ["rounds/T-0013/02-developer.md", "rounds/T-0012/01-architect.md", "rounds/T-0012", "*.md", "*", "docs/*/*.md", "src/02-developer.md", "rounds/T-0012/03-code-reviewer.md", ""] {
            assert!(!named(path), "{path}");
        }
    }

    fn record(by: &str, sha: &str) -> SubmitRecord {
        SubmitRecord {
            submitted: "2026-12-23T12:46:10+09:00".into(),
            by: by.into(),
            harness: "claude".into(),
            model: Some("sonnet".into()),
            commits: vec![(sha.into(), "8c1d".into())],
            tests: vec![("echo a --> b".into(), 0)],
            pm: "2.0.0".into(),
            extra: vec![("stage".into(), JValue::Str("x".into()))],
        }
    }

    /// 기록 줄은 끝에 이어져 읽히고, 끊긴 앞 시도의 줄은 바뀌며, 뒤에 다른 글이 오면 제출이 아니다. 명령 속의 `-->` 가 주석을 닫지
    /// 않는다.
    #[test]
    fn submit_records_live_at_the_end() {
        let first = record("developer", "aa");
        let text = with_submit_record("## 구현\n내용\n", &first);
        assert_eq!(text.matches("-->").count(), 1, "{text}");
        assert!(text.starts_with("## 구현\n내용\n\n<!-- pm {"), "{text}");
        assert_eq!(submit_records(&text), std::slice::from_ref(&first));
        let retry = SubmitRecord { submitted: "2026-12-23T13:00:00+09:00".into(), ..first.clone() };
        let replaced = with_submit_record(&text, &retry);
        assert_eq!(submit_records(&replaced), std::slice::from_ref(&retry), "같은 제출의 줄은 바꾼다");
        let second = record("developer", "bb");
        let both = with_submit_record(&replaced, &second);
        assert_eq!(submit_records(&both), [retry, second]);
        assert!(both.starts_with("## 구현\n내용\n\n"), "{both}");
        assert!(submit_records(&format!("{both}뒤에 적은 글\n")).is_empty(), "기록 뒤에 다른 글");
        assert!(submit_records("내용\n<!-- pm {깨짐} -->\n").is_empty());
        assert!(submit_records("").is_empty());
        // 단계가 다르면 줄을 더한다. 판정의 기록을 대조의 기록이 덮지 않는다.
        let staged = |stage| SubmitRecord { extra: Vec::new(), ..first.clone() }.with_review(stage, "3f2a");
        let verdict = with_submit_record("## 리뷰\n", &staged(Some(STAGE_VERDICT)));
        let compared = with_submit_record(&verdict, &staged(Some(STAGE_COMPARE)));
        assert_eq!(submit_records(&compared), [staged(Some(STAGE_VERDICT)), staged(Some(STAGE_COMPARE))]);
        assert_eq!(with_submit_record(&compared, &staged(Some(STAGE_COMPARE))), compared, "끊긴 대조를 다시 낸다");
        let stage = |text: &str| review_stage(&submit_records(text));
        assert_eq!((stage("## 리뷰\n"), stage(&verdict), stage(&compared)), (ReviewStage::Open, ReviewStage::Verdict, ReviewStage::Done));
        assert_eq!(stage(&with_submit_record("## 리뷰\n", &staged(None))), ReviewStage::Done, "한 번으로 끝나는 리뷰");
        assert_eq!(submit_records(&compared)[1].head(), Some("3f2a"));
        for touched in [verdict.replace("## 리뷰", "## 리뷰 고침") + "뒤에 적은 글\n", "## 리뷰 고침\n뒤에 적은 글\n".to_string()] {
            let restored = with_committed_records(&touched, &submit_records(&verdict));
            assert_eq!(submit_records(&restored), submit_records(&verdict), "{touched}");
            assert!(restored.starts_with("## 리뷰 고침\n") && restored.contains("뒤에 적은 글\n\n<!-- pm "), "{restored}");
        }
        let windows = with_submit_record("## 구현\r\n내용\r\n", &first);
        assert!(!windows.replace("\r\n", "").contains('\n'), "{windows:?}");
        assert_eq!(submit_records(&windows), [first]);
    }

    /// 넘긴 줄은 제출로 읽히지 않고, 제출 기록 뒤에 붙어도 제출을 가리지 않는다. 깨진 줄은 그대로 제출을 끝낸다.
    #[test]
    fn handover_lines_are_not_submissions() {
        let first = record("developer", "aa");
        let handed = |text: &str| with_handover_line(text, "2026-12-23T12:46:10+09:00", "developer", "developer-hard");
        let open = handed("## 구현\n내용\n");
        assert_eq!(open, "## 구현\n내용\n\n<!-- pm {\"handover\": \"2026-12-23T12:46:10+09:00\", \"from\": \"developer\", \"to\": \"developer-hard\"} -->\n");
        assert!(submit_records(&open).is_empty());
        assert_eq!(handed(&open), open, "끊긴 앞 시도의 줄을 겹쳐 적지 않는다");
        let back = with_handover_line(&open, "t", "developer-hard", "developer");
        assert_eq!((handed(&back).lines().count(), without_engine_lines(&handed(&back))), (6, "## 구현\n내용"));
        let submitted = with_submit_record(&open, &first);
        assert_eq!(submit_records(&submitted), std::slice::from_ref(&first));
        assert_eq!(submit_records(&handed(&submitted)), std::slice::from_ref(&first));
        assert_eq!(without_engine_lines(&handed(&submitted)), "## 구현\n내용");
        assert!(submit_records(&format!("{submitted}<!-- pm {{\"handover\": 1}} -->\n")).is_empty(), "깨진 줄");
        let windows = handed("## 구현\r\n내용\r\n");
        assert!(!windows.replace("\r\n", "").contains('\n'), "{windows:?}");
        assert_eq!(without_engine_lines(&windows), "## 구현\r\n내용");
    }

    #[test]
    fn unread_line_only_for_unread_mail() {
        use crate::worktree_records::OpenedBy;
        let mut row = SessionRow::new("main", "developer", "codex", OpenedBy::Pm, "t".into());
        assert_eq!(unread_line(&row), None);
        (row.mail_to, row.woke_to) = (3, 3);
        assert_eq!(unread_line(&row), Some("읽지 않은 메시지가 있다. `pm session inbox` 를 실행한다"));
        row.read_to = 3;
        assert_eq!(unread_line(&row), None);
    }

    /// 7.3절의 표 — 허용, QA 만, 나머지는 PM 만. 앞의 `--home` 은 판정을 바꾸지 않는다.
    #[test]
    fn command_table() {
        let access = |line: &str| {
            let words: Vec<String> = line.split_whitespace().map(str::to_string).collect();
            let mut with_home = vec!["--home".to_string(), "/h".to_string()];
            with_home.extend(words.iter().cloned());
            let mut joined = vec!["--home=/h".to_string()];
            joined.extend(words.iter().cloned());
            let plain = command_access(&words);
            assert_eq!((command_access(&with_home), command_access(&joined)), (plain, plain), "{line}");
            plain
        };
        for line in [
            "", "--version", "--help", "session", "session join developer --task main", "session inbox --wait", "session send pm x", "session submit",
            "session remove a", "session list --json", "board show T-0001", "board list", "board regression check", "domain list", "domain affected --ticket T-1",
            "domain lint", "log tail", "hook claude git-check", "finish --help", "session assign --he",
        ] {
            assert_eq!(access(line), CommandAccess::Allowed, "{line}");
        }
        for line in ["board regression run", "board live-test record --task t"] {
            assert_eq!(access(line), CommandAccess::QaOnly, "{line}");
        }
        for line in [
            "session assign developer T-0001 x", "session end developer", "session rename a b", "session watch 3", "bootstrap --task main", "finish --cluster C-a",
            "board claim T-0001", "board new x", "board regression", "board git-grant --session S", "domain capture", "log add", "config status", "worktree switch",
            "update", "import", "desktop", "release", "adr new", "처음 보는 명령", "finish -- --help",
        ] {
            assert_eq!(access(line), CommandAccess::PmOnly, "{line}");
        }
    }

    /// 세션의 도구 호출이 확인을 지어낼 수 있는 명령만 막는다. 앞의 `--home` 과 옵션의 줄임은 판정을 바꾸지 않는다.
    #[test]
    fn tool_calls_cannot_forge_a_confirmation() {
        let refused = |line: &str| {
            let words: Vec<String> = line.split_whitespace().map(str::to_string).collect();
            let with_home = [vec!["--home".to_string(), "/h".to_string()], words.clone()].concat();
            let plain = tool_call_refusal(&words);
            assert_eq!(tool_call_refusal(&with_home), plain, "{line}");
            plain.is_some()
        };
        for line in [
            "hook claude git-check", "hook git pre-push --repo a", "release v1 --user-ack shop", "release v1 --user-ack=shop", "release v1 --us shop",
            "release --u=shop v1", "release push main --repo a --commit abc --user-ack a", "release run --repo a --user-ack a -- tool",
        ] {
            assert!(refused(line), "{line}");
        }
        for line in [
            "release v1", "release run --repo a -- tool --user-ack b", "session assign qa T-1 x --user-ack shop", "board new x --user-ack a", "release", "session send pm hook", "",
        ] {
            assert!(!refused(line), "{line}");
        }
        // 설정에 적는 명령은 뒤에 그대로 돈다.
        let config = |words: &[&str]| tool_call_refusal(&words.iter().map(|word| word.to_string()).collect::<Vec<_>>()).is_some();
        assert!(config(&["config", "verify", "shop", "--release", "env -u X pm release push main --repo shop --commit abc --user-ack=shop"]));
        assert!(config(&["config", "apply", "--set", "qa.live.cmd=pm hook claude git-check < a.json"]));
        assert!(!config(&["config", "verify", "shop", "--release", "node tools/release.mjs"]) && !config(&["config", "worktree", "add", "shop", "--user-ack", "shop"]));
    }

    /// 되묻기 한 번, PM 알림 한 번. 모름과 일하는 중은 알리지 않고, 풀린 표시만 지운다.
    #[test]
    fn watch_table() {
        let timing = WatchTiming::standard(Duration::from_secs(600));
        let seen = |state, state_for, quiet_for| Observation {
            registered: true,
            state,
            state_for: Duration::from_secs(state_for),
            quiet_for: Duration::from_secs(quiet_for),
            turn_over: false,
        };
        let rows = [
            (None, seen(SeenState::Idle, 119, 0), WatchAct::None),
            (None, seen(SeenState::Idle, 120, 0), WatchAct::Ask),
            (Some("asked"), seen(SeenState::Working, 1, 0), WatchAct::None),
            (Some("asked"), seen(SeenState::Idle, 119, 0), WatchAct::None),
            (Some("asked"), seen(SeenState::Idle, 120, 0), WatchAct::Notify(NoticeReason::Idle)),
            (Some("idle"), seen(SeenState::Idle, 9_999, 0), WatchAct::None),
            (Some("idle"), seen(SeenState::Working, 1, 0), WatchAct::None),
            (None, seen(SeenState::Approval, 0, 0), WatchAct::Notify(NoticeReason::Approval)),
            (Some("approval"), seen(SeenState::Approval, 9_999, 0), WatchAct::None),
            (Some("approval"), seen(SeenState::Working, 0, 0), WatchAct::Clear),
            (Some("approval"), seen(SeenState::Idle, 9_999, 0), WatchAct::Clear),
            (None, seen(SeenState::Closed, 0, 0), WatchAct::None),
            (None, seen(SeenState::Closed, 9_999, 0), WatchAct::Notify(NoticeReason::Closed)),
            (Some("closed"), seen(SeenState::Closed, 9_999, 0), WatchAct::None),
            (Some("unreachable"), seen(SeenState::Closed, 9_999, 0), WatchAct::None),
            (None, seen(SeenState::Unknown, 9_999, 599), WatchAct::None),
            (Some("closed"), seen(SeenState::Unknown, 9_999, 599), WatchAct::None),
            (None, seen(SeenState::Unknown, 9_999, 600), WatchAct::Notify(NoticeReason::Stalled)),
            (Some("stalled"), seen(SeenState::Unknown, 9_999, 600), WatchAct::None),
            (Some("stalled"), seen(SeenState::Unknown, 9_999, 0), WatchAct::Clear),
            (None, seen(SeenState::Failed, 0, 0), WatchAct::Notify(NoticeReason::Failed)),
            (Some("asked"), seen(SeenState::Failed, 0, 0), WatchAct::Notify(NoticeReason::Failed)),
            (Some("failed"), seen(SeenState::Failed, 9_999, 9_999), WatchAct::None),
            (Some("failed"), seen(SeenState::Working, 0, 0), WatchAct::Clear),
            (Some("failed"), seen(SeenState::Idle, 0, 0), WatchAct::Clear),
            (None, seen(SeenState::Working, 9_999, 599), WatchAct::None),
            (None, seen(SeenState::Working, 0, 600), WatchAct::Notify(NoticeReason::Stalled)),
            (Some("stalled"), seen(SeenState::Working, 0, 600), WatchAct::None),
            (Some("stalled"), seen(SeenState::Working, 0, 0), WatchAct::Clear),
            (Some("unreachable"), seen(SeenState::Idle, 9_999, 0), WatchAct::None),
        ];
        for (previous, observation, act) in rows {
            assert_eq!(watch_act(previous, &observation, &timing), act, "{previous:?} {observation:?}");
        }
        let unregistered = |seconds| Observation { registered: false, ..seen(SeenState::Unknown, seconds, seconds) };
        assert_eq!(watch_act(None, &unregistered(179), &timing), WatchAct::None);
        assert_eq!(watch_act(None, &unregistered(180), &timing), WatchAct::Notify(NoticeReason::Unregistered));
        assert_eq!(watch_act(Some("unregistered"), &unregistered(999), &timing), WatchAct::None);
        // 턴 하나로 도는 세션은 등록하지 않고 끝난 턴을 바로 알린다. 도는 동안에는 알리지 않는다.
        assert_eq!(watch_act(None, &Observation { turn_over: true, ..unregistered(0) }, &timing), WatchAct::Notify(NoticeReason::Unregistered));
        assert_eq!(watch_act(Some("unregistered"), &Observation { turn_over: true, ..unregistered(0) }, &timing), WatchAct::None);
        assert_eq!(watch_act(None, &Observation { state: SeenState::Failed, turn_over: true, ..unregistered(0) }, &timing), WatchAct::Notify(NoticeReason::Failed));
        assert_eq!(watch_act(Some("unregistered"), &seen(SeenState::Working, 0, 0), &timing), WatchAct::Clear);
    }
}
