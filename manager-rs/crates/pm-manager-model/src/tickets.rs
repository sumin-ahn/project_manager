//! 현황 탭의 티켓: `pm board list --json`, `pm board show --json` 의 자료형, 거르기와 task 마다의 묶음, 칸으로 만드는 명령.
//!
//! 할 수 있는지는 여기서 판정하지 않는다. 명령의 미리보기에서 엔진이 말한다.

use crate::app::trim_input;
use serde::Deserialize;

/// 티켓 한 장. 없는 값은 빈 글이다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TicketRow {
    pub id: String,
    pub title: String,
    pub status: String,
    pub task: String,
    pub user: String,
    pub cluster: String,
    pub depends_on: Vec<String>,
    pub touches: Vec<String>,
    pub tags: Vec<String>,
    pub tier: String,
    pub design: String,
    pub estimate: String,
    pub created: String,
    pub formerly: Vec<String>,
    /// 버린 티켓의 까닭.
    pub ended: String,
}

/// 티켓 목록 (`pm board list --json`, schema 1).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TicketsDocument {
    pub tickets: Vec<TicketRow>,
}

/// 관계에 나오는 티켓. 없는 티켓이면 `status` 가 빈 글이다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TicketLink {
    pub id: String,
    pub title: String,
    pub status: String,
}

/// 티켓을 적은 파일 하나. `ticket` 은 그 파일이 어느 티켓의 것인가다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Mention {
    pub path: String,
    pub line: usize,
    pub text: String,
    pub count: usize,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ticket: Option<String>,
}

/// 티켓 하나 (`pm board show --json`, schema 1). `links_to`, `links_from` 은 `--links` 로 읽었을 때만 있다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TicketDocument {
    #[serde(flatten)]
    pub row: TicketRow,
    pub path: String,
    pub body: String,
    pub waits_for: Vec<TicketLink>,
    pub waited_by: Vec<TicketLink>,
    pub taken_by: Vec<TicketLink>,
    pub cluster_members: Vec<String>,
    pub links_to: Option<Vec<TicketLink>>,
    pub links_from: Option<Vec<Mention>>,
}

const ENDED: [&str; 2] = ["done", "discarded"];

/// 상태 거름. `Live`(끝나지 않은 것)가 처음 값이다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StateFilter {
    #[default]
    Live,
    All,
    Only(&'static str),
}

impl StateFilter {
    /// 고르는 칸의 차례.
    pub const CHOICES: [StateFilter; 8] = [
        StateFilter::Live, StateFilter::All, StateFilter::Only("draft"), StateFilter::Only("open"), StateFilter::Only("claimed"),
        StateFilter::Only("blocked"), StateFilter::Only("done"), StateFilter::Only("discarded"),
    ];

    /// 고르는 칸의 글이자 값. 상태의 말은 보드 줄과 같다.
    pub fn label(self) -> &'static str {
        match self {
            StateFilter::Live => "끝나지 않은 것",
            StateFilter::All => "모두",
            StateFilter::Only(status) => status,
        }
    }

    pub fn from_label(label: &str) -> Option<StateFilter> {
        StateFilter::CHOICES.into_iter().find(|choice| choice.label() == label)
    }

    /// 끝난 티켓까지 읽어야 하는가.
    pub fn reads_ended(self) -> bool {
        match self {
            StateFilter::Live => false,
            StateFilter::All => true,
            StateFilter::Only(status) => ENDED.contains(&status),
        }
    }

    fn shows(self, status: &str) -> bool {
        match self {
            StateFilter::Live => !ENDED.contains(&status),
            StateFilter::All => true,
            StateFilter::Only(only) => only == status,
        }
    }
}

/// 거른 줄. 글은 빈칸으로 나눠 모두 든 것만 남긴다. 번호, 제목, 태그, 묶음, 지난 번호를 대소문자 없이 본다.
pub fn shown_tickets(rows: &[TicketRow], state: StateFilter, text: &str) -> Vec<TicketRow> {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    let has_all = |row: &TicketRow| {
        let places = [&row.id, &row.title, &row.cluster].into_iter().chain(&row.tags).chain(&row.formerly);
        let places: Vec<String> = places.map(|place| place.to_lowercase()).collect();
        words.iter().all(|word| places.iter().any(|place| place.contains(word)))
    };
    rows.iter().filter(|row| state.shows(&row.status) && has_all(row)).cloned().collect()
}

/// task 마다의 묶음. 이 PC 의 task 가 그 차례대로 앞이고 나머지는 이름 차례다. 사용자가 둘 이상이면 이름 앞에 `사용자/` 를 붙인다.
pub fn ticket_groups(rows: &[TicketRow], tasks: &[String]) -> Vec<(String, Vec<TicketRow>)> {
    let users: std::collections::BTreeSet<&str> = rows.iter().map(|row| row.user.as_str()).filter(|user| !user.is_empty()).collect();
    let name = |row: &TicketRow| {
        let task = if row.task.is_empty() { "task 없음" } else { &row.task };
        if users.len() > 1 && !row.user.is_empty() { format!("{}/{task}", row.user) } else { task.to_string() }
    };
    let mut groups: Vec<(usize, String, Vec<TicketRow>)> = Vec::new();
    for row in rows {
        let name = name(row);
        match groups.iter_mut().find(|(_, known, _)| *known == name) {
            Some((.., rows)) => rows.push(row.clone()),
            None => groups.push((tasks.iter().position(|task| *task == row.task).unwrap_or(tasks.len()), name, vec![row.clone()])),
        }
    }
    groups.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    groups.into_iter().map(|(_, name, rows)| (name, rows)).collect()
}

// ── 명령 ────────────────────────────────────────────────────────────────────

/// 쉼표로 나눠 앞뒤 빈칸을 떼고 빈 조각과 겹침을 뺀 글.
fn words(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in text.split(',').map(trim_input).filter(|word| !word.is_empty()) {
        if !found.iter().any(|known| known == word) {
            found.push(word.to_string());
        }
    }
    found
}

/// 프리픽스를 떼는 낱말.
const NO_PREFIX: &str = "none";

/// 여럿에 하는 일 하나.
#[derive(Clone, Debug, PartialEq)]
pub enum BulkFix {
    Move { task: String },
    /// `into` 는 일을 이어받은 티켓이다. 쉼표로 나눠 여럿을 적는다. 비어도 된다.
    Discard { reason: String, into: String },
    Reopen { reason: String },
    /// 빈 글이면 뗀다.
    Prefix { prefix: String },
}

/// 그 티켓들에 그 일을 하는 명령. 고른 것이 없거나 꼭 적을 칸이 비었으면 None. 사람이 친 글은 `--이름=값` 한 낱말이거나 `--` 뒤라 옵션으로 읽히지 않는다.
pub fn bulk_argv(ids: &[String], fix: &BulkFix) -> Option<Vec<String>> {
    let filled = |text: &str| Some(trim_input(text).to_string()).filter(|text| !text.is_empty());
    if ids.is_empty() {
        return None;
    }
    let (command, options) = match fix {
        BulkFix::Prefix { prefix } => {
            let prefix = filled(prefix).unwrap_or_else(|| NO_PREFIX.to_string());
            // 위치 인자라 `--` 뒤에 둔다.
            return Some(["board", "prefix", "set", "--"].map(str::to_string).into_iter().chain([prefix]).chain(ids.iter().cloned()).collect());
        }
        BulkFix::Move { task } => ("edit", vec![format!("--move-to={}", filled(task)?)]),
        BulkFix::Discard { reason, into } => {
            let into = words(into);
            let into = (!into.is_empty()).then(|| format!("--into={}", into.join(",")));
            ("discard", into.into_iter().chain([format!("--reason={}", filled(reason)?)]).collect())
        }
        BulkFix::Reopen { reason } => ("reopen", vec![format!("--reason={}", filled(reason)?)]),
    };
    let head = ["board", command].map(str::to_string);
    Some(head.into_iter().chain(ids.iter().cloned()).chain(options).collect())
}

/// 상세에서 고치는 다섯 칸. 목록은 쉼표로 이은 글이다.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TicketForm {
    pub title: String,
    pub task: String,
    pub depends: String,
    pub touches: String,
    pub tags: String,
}

/// 고칠 파일이 없다는 엔진의 표시. 화면에서는 빈 칸이다.
const NO_FILES: &str = "none";

fn touched(row: &TicketRow) -> Vec<String> {
    row.touches.iter().filter(|path| *path != NO_FILES).cloned().collect()
}

pub fn ticket_form(row: &TicketRow) -> TicketForm {
    TicketForm {
        title: row.title.clone(),
        task: row.task.clone(),
        depends: row.depends_on.join(", "),
        touches: touched(row).join(", "),
        tags: row.tags.join(", "),
    }
}

/// 더하고 뺀 것(`+a,-b`). 같으면 None. 그 사이 다른 세션이 더한 것을 지우지 않는다.
fn list_change(now: &[String], text: &str) -> Option<String> {
    let new = words(text);
    let added = new.iter().filter(|word| !now.contains(word)).map(|word| format!("+{word}"));
    let gone = now.iter().filter(|word| !new.contains(word)).map(|word| format!("-{word}"));
    let parts: Vec<String> = added.chain(gone).collect();
    (!parts.is_empty()).then(|| parts.join(","))
}

/// 바뀐 칸만의 명령. 바뀐 것이 없거나 제목이 비었으면 None.
pub fn edit_argv(row: &TicketRow, form: &TicketForm) -> Option<Vec<String>> {
    let (title, task) = (trim_input(&form.title), trim_input(&form.task));
    if title.is_empty() {
        return None;
    }
    let changed = [
        ("title", (title != row.title).then(|| title.to_string())),
        ("move-to", (task != row.task && !task.is_empty()).then(|| task.to_string())),
        ("depends", list_change(&row.depends_on, &form.depends)),
        ("touches", list_change(&touched(row), &form.touches)),
        ("tag", list_change(&row.tags, &form.tags)),
    ];
    let options: Vec<String> = changed.into_iter().filter_map(|(name, value)| Some(format!("--{name}={}", value?))).collect();
    (!options.is_empty()).then(|| ["board", "edit", &row.id].map(str::to_string).into_iter().chain(options).collect())
}
