//! 슬롯·task 기록 읽기·쓰기와 대여 기록 잠금 (Python `infra/pool_store.py` 의 기록 층).
//!
//! 대여 기록의 모든 읽기·고치기·쓰기는 대여 기록 잠금(`.local/worktree-leases.lock`) 한 구간 안에서 일어난다. 이 잠금은
//! 가장 안쪽이고 다시 들어가지 않는다(같은 프로세스가 겹쳐 잡으면 멈춘다. 겹쳐 잡지 않는 것은 부르는 쪽 규칙이다).
//! `read_*`·`write_*` 는 잠금 보유 전제이고, 조회 여섯은 스스로 잠금을 잡는다(Python 과 같다).
//!
//! 없는 파일만 빈 기록이고 읽기 실패·형식 실패는 오류다. Python 판은 관대한 읽기(`_read_records`·`_read_tasks`)에서
//! 그것을 빈 목록으로 접고 객체가 아니거나 이름 없는 task 행을 조용히 뺀다(설계 "Python 판과 다른 동작" 1·2).

use crate::fs::{exclusive_file_lock, write_atomic, FsError, DEFAULT_LOCK_MODE};
use crate::lease_store::{load_lease_record, load_lease_rows, LeaseReadError};
use crate::paths::{display, leases_file, leases_lock, normalize_slot, resolve_lenient, slot_path, SlotValueError};
use crate::rename::{finish_left, left};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::identity_args::slot_path_name;
use pm_core::session_rules::{row_task, PM_NAME};
use pm_core::worktree_records::{Lease, SessionRow, Task, Work, LEASE_ROLE_READONLY, LEASE_ROLE_WORK, LEASE_STATE_LEASED};
use pm_pycompat::pyfmt::py_repr_str;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::path::Path;

const LEASES_KEY: &str = "leases";
const TASKS_KEY: &str = "tasks";

/// `_lease_lock(home)` — 대여 기록 잠금(`fs::DEFAULT_LOCK_MODE`)을 잡은 동안 `body` 를 돌린다. 정해진 이름 바꾸기가 이 PC 의 기록을 쓰다
/// 끊겼으면 먼저 마저 쓴다.
pub fn with_lease_lock<T>(home: &Home, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
    exclusive_file_lock(&leases_lock(home), DEFAULT_LOCK_MODE, || {
        finish_left(home)?;
        body()
    })
}

/// `_read_records_raw_strict(home)` — 최상위 객체의 키·값(순서 그대로). 파일이 없으면 빈 목록. 잠금 보유 전제.
pub fn read_records_raw(home: &Home) -> Result<Vec<(String, JValue)>, LeaseReadError> {
    Ok(load_lease_record(&leases_file(home))?.unwrap_or_default())
}

/// `_write_records_raw(home, data)` — 부모 폴더를 만들고 `json.dumps(indent=2, ensure_ascii=False) + "\n"` 을 원자 교체로
/// 쓴다. 잠금 보유 전제.
pub fn write_records_raw(home: &Home, top: &[(String, JValue)]) -> Result<(), EngineError> {
    let path = leases_file(home);
    let parent = path.parent().expect("대여 기록은 .local 아래에 있다");
    std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    Ok(write_atomic(&path, records_text(top).as_bytes())?)
}

/// 대여 기록 파일의 글.
pub(crate) fn records_text(top: &[(String, JValue)]) -> String {
    dumps(&JValue::Obj(top.to_vec()), JsonLayout::Indent2) + "\n"
}

/// 행 하나의 형식 실패를 그 기록 파일의 형식 오류로.
fn row_format(home: &Home) -> impl Fn(String) -> LeaseReadError + '_ {
    move |detail| LeaseReadError::Format { path: display(&leases_file(home)), detail }
}

/// `_read_records_strict(home)` — `leases` 의 행. 파일이나 키가 없으면 빈 목록. 잠금 보유 전제.
pub fn read_leases(home: &Home) -> Result<Vec<Lease>, LeaseReadError> {
    let rows = load_lease_rows(&leases_file(home))?.unwrap_or_default();
    rows.iter().enumerate().map(|(index, row)| Lease::from_row(index, row).map_err(row_format(home))).collect()
}

/// `_read_tasks_strict(home)` — `tasks` 의 행. 파일이나 키가 없으면 빈 목록. 잠금 보유 전제.
pub fn read_tasks(home: &Home) -> Result<Vec<Task>, LeaseReadError> {
    let top = read_records_raw(home)?;
    let rows = match top.iter().find(|(key, _)| key == TASKS_KEY).map(|(_, value)| value) {
        None => return Ok(Vec::new()),
        Some(JValue::Arr(rows)) => rows,
        Some(_) => return Err(row_format(home)("tasks 가 배열이 아니다".into())),
    };
    rows.iter().enumerate().map(|(index, row)| Task::from_row(index, row).map_err(row_format(home))).collect()
}

/// `_write_records(home, leases)` — 다시 읽은 최상위에서 `leases` 만 바꿔 쓴다(그 자리 그대로, 없으면 끝에 더한다. 다른 키는 그대로).
/// 잠금 보유 전제.
pub fn write_leases(home: &Home, leases: &[Lease]) -> Result<(), EngineError> {
    let rows = JValue::Arr(leases.iter().map(Lease::to_row).collect());
    let mut top = read_records_raw(home)?;
    match top.iter_mut().find(|(existing, _)| existing == LEASES_KEY) {
        Some((_, value)) => *value = rows,
        None => top.push((LEASES_KEY.to_string(), rows)),
    }
    write_records_raw(home, &top)
}

// ── 세 배열을 함께 고치는 자리 ────────────────────────────────────────────

const SESSIONS_KEY: &str = "sessions";
const LAST_SESSION_ID_KEY: &str = "last_session_id";
const HOME_EDITING_KEY: &str = "home_editing";
const NUMBERS_KEY: &str = "numbers";

/// 대여 기록의 세 배열. 슬롯, task, 세션을 한 번 읽어 한 번에 고친다.
#[derive(Clone, Debug, PartialEq)]
pub struct Records {
    pub leases: Vec<Lease>,
    pub tasks: Vec<Task>,
    pub sessions: Vec<SessionRow>,
    /// 지금까지 준 가장 큰 등록 번호. 행을 지워도 번호를 다시 쓰지 않게 한다.
    pub last_session_id: u64,
    /// 고치는 중인 PM 홈 문서(홈 기준 상대 경로, `/` 구분)와 그 세션의 등록 번호.
    pub home_editing: Vec<(String, u64)>,
    /// 밀거나 맞바꾼 번호가 이 PC 의 기록에서 어느 티켓인가(번호, 만든 때와 파일 이름의 뒤). 다른 PC 가 바꾼 것을 이 PC 가 이미 따라갔는지
    /// 안다.
    pub numbers: Vec<(String, String)>,
    /// 읽은 최상위 칸(모르는 칸 포함).
    top: Vec<(String, JValue)>,
}

/// 대여 기록을 잠금 없이 읽는다. 쓰기가 이름 바꾸기라 반쯤 쓴 글은 없다. 끊긴 이름 바꾸기가 남긴 파일이 있으면 잠금을 한 번 쥐어 마저 쓴
/// 뒤에 읽는다.
pub fn read_records(home: &Home) -> Result<Records, LeaseReadError> {
    let unfinished = |error: PmError| match error {
        PmError::Reject(detail) => LeaseReadError::Format { path: display(&leases_file(home)), detail },
        PmError::Engine(error) => LeaseReadError::Format { path: display(&leases_file(home)), detail: error.lines().join(" / ") },
    };
    if left(home).map_err(unfinished)? {
        with_lease_lock(home, || Ok(())).map_err(unfinished)?;
    }
    records_from(home, read_records_raw(home)?)
}

/// 읽은 최상위 칸을 세 배열로.
pub(crate) fn records_from(home: &Home, top: Vec<(String, JValue)>) -> Result<Records, LeaseReadError> {
    let bad = row_format(home);
    let rows = |key: &str| match top.iter().find(|(name, _)| name == key) {
        None => Ok(&[][..]),
        Some((_, JValue::Arr(rows))) => Ok(rows.as_slice()),
        Some(_) => Err(bad(format!("{key} 가 배열이 아니다"))),
    };
    fn read_rows<T>(rows: &[JValue], read: fn(usize, &JValue) -> Result<T, String>) -> Result<Vec<T>, String> {
        rows.iter().enumerate().map(|(index, row)| read(index, row)).collect()
    }
    let leases = read_rows(rows(LEASES_KEY)?, Lease::from_row).map_err(&bad)?;
    let tasks = read_rows(rows(TASKS_KEY)?, Task::from_row).map_err(&bad)?;
    let sessions = read_rows(rows(SESSIONS_KEY)?, SessionRow::from_row).map_err(&bad)?;
    let last_session_id = match top.iter().find(|(name, _)| name == LAST_SESSION_ID_KEY) {
        None => 0,
        Some((_, value)) => value
            .as_int()
            .and_then(|number| u64::try_from(number).ok())
            .ok_or_else(|| bad(format!("{LAST_SESSION_ID_KEY} 가 0 이상의 정수가 아니다")))?,
    };
    let home_editing = match top.iter().find(|(name, _)| name == HOME_EDITING_KEY) {
        None => Vec::new(),
        Some((_, value)) => match value {
            JValue::Obj(pairs) => pairs.iter().map(|(path, id)| id.as_int().and_then(|id| u64::try_from(id).ok()).map(|id| (path.clone(), id))).collect(),
            _ => None,
        }
        .ok_or_else(|| bad(format!("{HOME_EDITING_KEY} 가 파일마다 등록 번호를 적은 객체가 아니다")))?,
    };
    let numbers = match top.iter().find(|(name, _)| name == NUMBERS_KEY) {
        None => Vec::new(),
        Some((_, value)) => match value {
            JValue::Obj(pairs) => pairs.iter().map(|(id, ticket)| Some((id.clone(), ticket.as_str()?.to_string()))).collect(),
            _ => None,
        }
        .ok_or_else(|| bad(format!("{NUMBERS_KEY} 가 번호마다 티켓을 적은 객체가 아니다")))?,
    };
    let highest = sessions.iter().map(|row| row.id).max().unwrap_or(0);
    Ok(Records { leases, tasks, sessions, last_session_id: last_session_id.max(highest), home_editing, numbers, top })
}

/// 잠금 한 번 안에서 읽고, 고치고, 한 번 쓴다. `change` 가 `Err` 면 쓰지 않는다. 몸통에서 git, 하네스, board 잠금, 같은 잠금을 잡는
/// 함수를 부르지 않는다.
pub fn edit_records<T>(home: &Home, change: impl FnOnce(&mut Records) -> Result<T, PmError>) -> Result<T, PmError> {
    with_lease_lock(home, || {
        let before = read_records(home).map_err(EngineError::from)?;
        let mut records = before.clone();
        let value = change(&mut records)?;
        records.write_changes(home, &before)?;
        Ok(value)
    })
}

impl Records {
    /// 바뀐 배열만 다시 적는다. 나머지는 읽은 그대로다. 바뀐 것이 없으면 쓰지 않는다. 잠금 보유 전제.
    pub(crate) fn write_changes(&self, home: &Home, before: &Records) -> Result<(), EngineError> {
        if self == before { Ok(()) } else { write_records_raw(home, &self.changed_top(before)) }
    }

    /// `before` 와 다른 배열만 바꾼 최상위 칸.
    pub(crate) fn changed_top(&self, before: &Records) -> Vec<(String, JValue)> {
        let mut top = self.top.clone();
        let mut set = |key: &str, value: JValue| match top.iter_mut().find(|(name, _)| name == key) {
            Some((_, slot)) => *slot = value,
            None => top.push((key.to_string(), value)),
        };
        // 작업 폴더가 없는 홈의 첫 기록에도 빈 목록을 적는다. 검사 훅은 `leases` 가 없는 기록을 깨진 것으로 본다.
        if self.leases != before.leases || !self.top.iter().any(|(name, _)| name == LEASES_KEY) {
            set(LEASES_KEY, JValue::Arr(self.leases.iter().map(Lease::to_row).collect()));
        }
        if self.tasks != before.tasks {
            set(TASKS_KEY, JValue::Arr(self.tasks.iter().map(Task::to_row).collect()));
        }
        if self.sessions != before.sessions {
            set(SESSIONS_KEY, JValue::Arr(self.sessions.iter().map(SessionRow::to_row).collect()));
        }
        if self.last_session_id != before.last_session_id {
            set(LAST_SESSION_ID_KEY, JValue::Int(self.last_session_id.into()));
        }
        if self.home_editing != before.home_editing {
            set(HOME_EDITING_KEY, JValue::Obj(self.home_editing.iter().map(|(path, id)| (path.clone(), JValue::Int((*id).into()))).collect()));
        }
        if self.numbers != before.numbers {
            set(NUMBERS_KEY, JValue::Obj(self.numbers.iter().map(|(id, ticket)| (id.clone(), JValue::Str(ticket.clone()))).collect()));
        }
        for (key, empty) in [(HOME_EDITING_KEY, self.home_editing.is_empty()), (NUMBERS_KEY, self.numbers.is_empty())] {
            top.retain(|(name, _)| name != key || !empty);
        }
        top
    }

    /// 이 세션이 고치는 중이던 PM 홈 문서의 표시를 지운다. 슬롯의 표시와 따로 지운다. 문서를 올리지 못한 제출이 다시 돌 때 자기 문서를 안다.
    pub fn clear_home_marks(&mut self, id: u64) {
        self.home_editing.retain(|(_, holder)| *holder != id);
    }

    /// 슬롯 이름(`work/code_1`)의 대여 줄.
    pub fn lease(&self, slot: &str) -> Option<&Lease> {
        self.leases.iter().find(|lease| lease.slot == slot)
    }

    /// 작업 트리 `tree` 를 든 대여 줄. 링크를 푼 자리로 견준다.
    pub fn lease_at(&self, home: &Home, tree: &Path) -> Result<Option<&Lease>, EngineError> {
        let tree = resolve_lenient(tree)?;
        for lease in &self.leases {
            if resolve_lenient(&slot_path(home, &lease.slot))? == tree {
                return Ok(Some(lease));
            }
        }
        Ok(None)
    }

    /// 지금 이 이름의 task 가 없고 어느 task 의 지난 이름이면 그 task 의 지금 이름, 아니면 받은 이름.
    pub fn task_now<'a>(&'a self, name: &'a str) -> &'a str {
        if self.tasks.iter().any(|task| task.name == name) {
            return name;
        }
        self.task_formerly(name).map_or(name, |task| &task.name)
    }

    /// 이 이름을 지난 이름으로 가진 task.
    pub fn task_formerly(&self, name: &str) -> Option<&Task> {
        self.tasks.iter().find(|task| task.formerly.iter().any(|old| old == name))
    }

    /// 이 task 의 지금 이름과 지난 이름들.
    pub fn task_names(&self, task: &str) -> Vec<String> {
        let former = self.tasks.iter().find(|row| row.name == task).map(|row| row.formerly.clone()).unwrap_or_default();
        std::iter::once(task.to_string()).chain(former).collect()
    }

    /// 이 task 에서 부르는 이름의 세션. 프로젝트의 세션은 어느 task 에서 불러도 같은 행이다.
    pub fn named(&self, task: &str, name: &str) -> Option<&SessionRow> {
        let task = row_task(name, task);
        self.sessions.iter().find(|row| row.task == task && row.name == name)
    }

    pub fn named_mut(&mut self, task: &str, name: &str) -> Option<&mut SessionRow> {
        let task = row_task(name, task);
        self.sessions.iter_mut().find(|row| row.task == task && row.name == name)
    }

    /// 이 task 에서 쓰는 세션. 그 task 의 것과 프로젝트의 것이다.
    pub fn sessions_of<'r>(&'r self, task: &'r str) -> impl Iterator<Item = &'r SessionRow> {
        self.sessions.iter().filter(move |row| row.task == task || row.project_wide())
    }

    /// 이 일을 맡긴 task. 프로젝트의 세션이면 그 일의 슬롯을 빌린 task 이고, 그 슬롯을 돌려주었으면 None 이다.
    pub fn work_task<'r>(&'r self, row: &'r SessionRow, work: &Work) -> Option<&'r str> {
        if !row.project_wide() {
            return Some(&row.task);
        }
        let lease = self.lease(work.slot.as_deref()?)?;
        (lease.state == LEASE_STATE_LEASED && !lease.session.is_empty()).then_some(&lease.session)
    }

    /// 이 세션에 일을 맡긴 PM 마다의 등록 번호와, 그 PM 이 맡긴 일만 남긴 행. 맡긴 차례다. task 의 세션이면 그 task 의 PM 과 행 그대로다. PM 을
    /// 찾지 못한 일은 빠진다.
    pub fn by_pm(&self, row: &SessionRow) -> Vec<(u64, SessionRow)> {
        let pm = |task: &str| self.named(task, PM_NAME).map(|pm| pm.id);
        if !row.project_wide() {
            return pm(&row.task).map(|pm| (pm, row.clone())).into_iter().collect();
        }
        let mut found: Vec<(u64, SessionRow)> = Vec::new();
        for work in &row.work {
            let Some(pm) = self.work_task(row, work).and_then(pm) else { continue };
            match found.iter_mut().find(|(id, _)| *id == pm) {
                Some((_, own)) => own.work.push(work.clone()),
                None => found.push((pm, SessionRow { work: vec![work.clone()], ..row.clone() })),
            }
        }
        found
    }

    pub fn by_id(&self, id: u64) -> Option<&SessionRow> {
        self.sessions.iter().find(|row| row.id == id)
    }

    pub fn by_id_mut(&mut self, id: u64) -> Option<&mut SessionRow> {
        self.sessions.iter_mut().find(|row| row.id == id)
    }

    /// 하네스 세션 번호로 찾은 행. 빈 번호는 아무 행도 아니다.
    pub fn by_session(&self, session: &str) -> Option<&SessionRow> {
        self.sessions.iter().find(|row| !session.is_empty() && row.session == session)
    }

    /// 하네스가 새로 준 번호를 적는다. 그 대화를 앞 대화로 기억하는 행의 번호도 함께 바꾼다.
    pub fn renew_session(&mut self, id: u64, session: &str) {
        let Some(row) = self.by_id_mut(id) else { return };
        let old = std::mem::replace(&mut row.session, session.to_string());
        for previous in self.sessions.iter_mut().filter_map(|row| row.previous.as_mut()).filter(|previous| previous.session == old) {
            previous.session = session.to_string();
        }
    }

    /// 행을 더하고 새 등록 번호를 준다.
    pub fn add_session(&mut self, row: SessionRow) -> u64 {
        self.last_session_id += 1;
        self.sessions.push(SessionRow { id: self.last_session_id, ..row });
        self.last_session_id
    }

    /// task 가 열려 있는가 — `pm` 행에 하네스 세션 번호가 있다.
    pub fn task_open(&self, task: &str) -> bool {
        self.named(task, PM_NAME).is_some_and(|row| !row.session.is_empty())
    }
}

/// 잠금 안에서 대여 행을 읽는다.
fn locked_leases(home: &Home) -> Result<Vec<Lease>, PmError> {
    with_lease_lock(home, || Ok(read_leases(home).map_err(EngineError::from)?))
}

/// 잠금 안에서 task 행을 읽는다.
fn locked_tasks(home: &Home) -> Result<Vec<Task>, PmError> {
    with_lease_lock(home, || Ok(read_tasks(home).map_err(EngineError::from)?))
}

/// `list_leases(home)` — 대여 기록 전체.
pub fn list_leases(home: &Home) -> Result<Vec<Lease>, PmError> {
    locked_leases(home)
}

/// `read_lease(home, slot)`·`read_lease_strict` — `slot` 이 같은 첫 행.
pub fn read_lease(home: &Home, slot: &str) -> Result<Option<Lease>, PmError> {
    Ok(locked_leases(home)?.into_iter().find(|lease| lease.slot == slot))
}

/// `slots_for_task(home, name)` — state 가 "leased" 이고 session 이 `name` 인 행, 파일 순서.
pub fn slots_for_task(home: &Home, name: &str) -> Result<Vec<Lease>, PmError> {
    Ok(locked_leases(home)?.into_iter().filter(|lease| lease.state == LEASE_STATE_LEASED && lease.session == name).collect())
}

/// `_slot_role(home, slot)` — 그 행의 role, 행이 없으면 "work".
pub fn slot_role(home: &Home, slot: &str) -> Result<String, PmError> {
    Ok(read_lease(home, slot)?.map_or_else(|| LEASE_ROLE_WORK.to_string(), |lease| lease.role))
}

/// `list_tasks(home)` — task 행 전체.
pub fn list_tasks(home: &Home) -> Result<Vec<Task>, PmError> {
    locked_tasks(home)
}

/// `find_task(home, name)` — `name` 이 같은 첫 행.
pub fn find_task(home: &Home, name: &str) -> Result<Option<Task>, PmError> {
    Ok(locked_tasks(home)?.into_iter().find(|task| task.name == name))
}

/// `lease_owned_by_task_strict(home, slot, task)` — 그 슬롯의 첫 행이 지금도 `task` 의 leased 행인가(잠금 안 엄격 읽기).
pub fn lease_owned_by_task(home: &Home, slot: &str, task: &str) -> Result<bool, PmError> {
    Ok(read_lease(home, slot)?.is_some_and(|lease| lease.state == LEASE_STATE_LEASED && lease.session == task))
}

/// `slots_for_task_strict(home, name)` — `slots_for_task` 에 더해 각 행의 slot 이 정규화(`normalize_slot`)를 지나고, 슬롯 이름이
/// 주장하는 저장소(`<repo>_<숫자>`)가 행의 repo 와 같아야 한다. 어긋나면 `ValueError` 엔진 오류(값이 git 작업 폴더로 이어지기
/// 전의 경계).
pub fn slots_for_task_strict(home: &Home, name: &str) -> Result<Vec<Lease>, PmError> {
    let leases = slots_for_task(home, name)?;
    let task = py_repr_str(name);
    let value_error = |detail: String| PmError::Engine(EngineError::new("값 오류", detail));
    for lease in &leases {
        let slot = py_repr_str(&lease.slot);
        match normalize_slot(home, &lease.slot) {
            Ok(_) => {}
            Err(SlotValueError::Refused(refused)) => {
                return Err(value_error(format!("task {task} 보유 슬롯 식별자 {slot} 형식 오류 — {refused}")));
            }
            Err(SlotValueError::Engine(error)) => return Err(PmError::Engine(error)),
        }
        if lease.repo.is_empty() {
            return Err(value_error(format!("task {task} 보유 슬롯 {slot}의 repo 값이 비었다 — 기록 행이 불완전하다")));
        }
        let name_part = slot_path_name(&lease.slot);
        if let Some((claimed, number)) = name_part.rsplit_once('_') {
            if is_py_digits(number) && claimed != lease.repo {
                return Err(value_error(format!(
                    "task {task} 보유 슬롯 {slot}의 repo {}가 슬롯 식별자의 repo와 일치하지 않음",
                    py_repr_str(&lease.repo)
                )));
            }
        }
    }
    Ok(leases)
}

/// Python `str.isdigit()` 대신 regex crate 의 `\d`(유니코드 Nd) 로 본다(공통 규칙. 위 첨자 같은 No 숫자는 Python 만 숫자로 본다).
fn is_py_digits(text: &str) -> bool {
    regex::Regex::new(r"\A\d+\z").expect("숫자 패턴").is_match(text)
}

/// `_is_registered_task(home, name)` — `name` 이 task 기록에 있는가. 잠금을 스스로 잡으므로 잠금 밖에서 부른다.
pub fn is_registered_task(home: &Home, name: &str) -> Result<bool, PmError> {
    Ok(find_task(home, name)?.is_some())
}

// ── readonly 슬롯 거절 (R3-04) ───────────────────────────────────────────

/// `ReadonlySlotMutation` — readonly 공유 슬롯에 git 상태를 바꾸는 작업(rebase·switch·task branch·dev·sync)을 시도했다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadonlySlotMutation {
    pub slot: String,
    pub op: String,
}

/// `ReadonlySlotNotLeasable` — readonly 공유 슬롯에 대여·반납(release·force_release)을 시도했다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadonlySlotNotLeasable {
    pub slot: String,
    pub op: String,
}

impl ReadonlySlotMutation {
    pub const TYPE_NAME: &'static str = "ReadonlySlotMutation";

    pub fn new(slot: &str, op: &str) -> ReadonlySlotMutation {
        ReadonlySlotMutation { slot: slot.to_string(), op: op.to_string() }
    }
}

impl ReadonlySlotNotLeasable {
    pub const TYPE_NAME: &'static str = "ReadonlySlotNotLeasable";

    pub fn new(slot: &str, op: &str) -> ReadonlySlotNotLeasable {
        ReadonlySlotNotLeasable { slot: slot.to_string(), op: op.to_string() }
    }
}

impl std::fmt::Display for ReadonlySlotMutation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "슬롯 {} 은 readonly 공유 슬롯(role=readonly)이라 `{}` 를 거부한다 — 문서 검증 기준면(released base·detached)이라 git \
             상태를 바꾸는 op 은 불가하다. 갱신은 `pm worktree refresh {} [--onto <브랜치>]` 로만 한다.",
            py_repr_str(&self.slot),
            self.op,
            self.slot
        )
    }
}

impl std::fmt::Display for ReadonlySlotNotLeasable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "슬롯 {} 은 readonly 공유 슬롯(role=readonly)이라 `{}`(대여/반납) 대상이 아니다 — 무소유 공유 자산(배타 대여 없음·session \
             없음). 사용자가 허락하면 `pm config worktree remove {} --user-ack {} --force` 로 없앤다. 갱신은 `pm worktree refresh {}`.",
            py_repr_str(&self.slot),
            self.op,
            self.slot,
            self.slot,
            self.slot
        )
    }
}

/// `_reject_readonly_mutation(home, slot, op)` — 그 행의 role 이 readonly 면 거절 값(부르는 쪽이 거절로 올린다). 잠금을 스스로
/// 잡으므로 잠금 안에서 부르지 않는다.
pub fn readonly_mutation(home: &Home, slot: &str, op: &str) -> Result<Option<ReadonlySlotMutation>, PmError> {
    let readonly = read_lease(home, slot)?.is_some_and(|lease| lease.role == LEASE_ROLE_READONLY);
    Ok(readonly.then(|| ReadonlySlotMutation::new(slot, op)))
}

#[cfg(test)]
mod tests {
    //! Python `test_worktree_pool.py` 의 기록 왕복 8개와 바꿔 옮김 1개, `test_file_lock.py` 1개,
    //! `test_pm_bootstrap_phase0.py` 1개(설계 시험 대응표)와 이 층의 오류·잠금 시험.
    use super::*;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;
    use pm_core::worktree_records::LEASE_ROLE_READONLY;
    use pm_pycompat::pyjson::loads;

    fn home() -> (TempDir, Home) {
        let d = TempDir::new();
        let home = home_at(d.path(), None, None).unwrap();
        (d, home)
    }

    fn seed(home: &Home, text: &str) {
        std::fs::create_dir_all(&home.local_dir).unwrap();
        std::fs::write(leases_file(home), text).unwrap();
    }

    fn written(home: &Home) -> String {
        std::fs::read_to_string(leases_file(home)).unwrap()
    }

    fn json(text: &str) -> JValue {
        loads(text).unwrap()
    }

    /// 잠금 안에서 `leases` 를 읽어 그대로 다시 쓴다(Python `_write_records(home, _read_records(home))`).
    fn rewrite_leases(home: &Home) {
        with_lease_lock(home, || Ok(write_leases(home, &read_leases(home).map_err(EngineError::from)?)?)).unwrap();
    }

    fn engine(error: PmError) -> EngineError {
        match error {
            PmError::Engine(error) => error,
            PmError::Reject(text) => panic!("거절이 아니다: {text}"),
        }
    }

    // ── test_worktree_pool.py ──

    #[test]
    fn read_lease_returns_matching_lease_or_none() {
        let (_d, home) = home();
        seed(&home, r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "s", "started": "t", "state": "leased"}]}"#);
        assert_eq!(read_lease(&home, "work/A_1").unwrap().unwrap().slot, "work/A_1");
        assert_eq!(read_lease(&home, "work/A_9").unwrap(), None);
    }

    #[test]
    fn read_records_old_file_without_git_rewrite_lossless() {
        let (_d, home) = home();
        seed(&home, r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}]}"#);
        rewrite_leases(&home);
        assert_eq!(
            written(&home),
            "{\n  \"leases\": [\n    {\n      \"slot\": \"work/A_1\",\n      \"repo\": \"A\",\n      \"session\": \"me\",\n      \"started\": \"t\",\n      \"state\": \"leased\"\n    }\n  ]\n}\n"
        );
    }

    #[test]
    fn read_records_preserves_unknown_keys_through_rewrite() {
        let (_d, home) = home();
        seed(&home, r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "git": {"branch": "A_1", "head": "def", "submodules": [], "recorded_at": "t"}, "task": "myjob"}]}"#);
        rewrite_leases(&home);
        let rewritten = json(&written(&home));
        let JValue::Arr(rows) = rewritten.get("leases").unwrap() else { panic!() };
        assert_eq!(rows[0].get("task"), Some(&JValue::Str("myjob".into())));
        assert_eq!(rows[0].get("git").and_then(|git| git.get("head")), Some(&JValue::Str("def".into())));
    }

    #[test]
    fn slot_role_helper_defaults_work_for_absent() {
        let (_d, home) = home();
        assert_eq!(slot_role(&home, "work/absent_9").unwrap(), "work");
        seed(&home, r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}]}"#);
        assert_eq!(slot_role(&home, "work/A_1").unwrap(), "work");
        seed(&home, r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "", "started": "t", "state": "leased", "role": "readonly"}]}"#);
        assert_eq!(slot_role(&home, "work/A_1").unwrap(), LEASE_ROLE_READONLY);
    }

    #[test]
    fn slots_for_task_returns_only_leased_owned() {
        let (_d, home) = home();
        seed(&home, r#"{"leases": [
            {"slot": "work/A_1", "repo": "A", "session": "job", "started": "t", "state": "leased"},
            {"slot": "work/A_2", "repo": "A", "session": "job", "started": "t", "state": "idle"},
            {"slot": "work/B_1", "repo": "B", "session": "other", "started": "t", "state": "leased"}]}"#);
        let slots: Vec<String> = slots_for_task(&home, "job").unwrap().into_iter().map(|lease| lease.slot).collect();
        assert_eq!(slots, ["work/A_1"]);
    }

    #[test]
    fn write_records_preserves_sibling_tasks_collection() {
        let (_d, home) = home();
        seed(&home, r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}], "tasks": [{"name": "job1", "prefix": "PAY", "started": "t"}], "future_top_level": {"x": 1}}"#);
        rewrite_leases(&home);
        assert_eq!(
            dumps(&json(&written(&home)), JsonLayout::OneLine),
            r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}], "tasks": [{"name": "job1", "prefix": "PAY", "started": "t"}], "future_top_level": {"x": 1}}"#
        );
    }

    #[test]
    fn edits_preserve_sibling_leases_collection() {
        let (_d, home) = home();
        seed(&home, r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}]}"#);
        let task = Task { name: "job1".into(), prefix: None, started: "t".into(), formerly: Vec::new(), extra: Vec::new() };
        edit_records(&home, |records| Ok(records.tasks.push(task))).unwrap();
        assert_eq!(
            dumps(&json(&written(&home)), JsonLayout::OneLine),
            r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}], "tasks": [{"name": "job1", "prefix": null, "started": "t"}]}"#
        );
    }

    // ── test_file_lock.py, test_pm_bootstrap_phase0.py ──

    #[test]
    fn worktree_pool_lease_lock_keeps_its_path_and_permission_convention() {
        let (d, home) = home();
        let lock = d.path().join(".project_manager").join(".local").join("worktree-leases.lock");
        assert!(!lock.exists());
        with_lease_lock(&home, || Ok(())).unwrap();
        assert!(lock.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let umask_applied = 0o644 & !current_umask();
            assert_eq!(std::fs::metadata(&lock).unwrap().permissions().mode() & 0o777, umask_applied);
        }
    }

    /// 지금 umask(바꾸지 않고 읽는다 — 시험용 파일 하나를 0o777 로 만들어 본다).
    #[cfg(unix)]
    fn current_umask() -> u32 {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let d = TempDir::new();
        let probe = d.path().join("probe");
        std::fs::OpenOptions::new().write(true).create(true).mode(0o777).open(&probe).unwrap();
        0o777 & !(std::fs::metadata(&probe).unwrap().permissions().mode() & 0o777)
    }

    #[test]
    fn readonly_slot_never_enters_the_task_slot_set() {
        let (_d, home) = home();
        seed(&home, r#"{"leases": [
            {"slot": "work/A_1", "repo": "A", "session": "mytask", "started": "2026-08-22T00:00:00+00:00", "state": "leased", "bound": true},
            {"slot": "work/A_9", "repo": "A", "session": "", "started": "2026-08-22T00:00:00+00:00", "state": "leased", "role": "readonly"}],
            "tasks": []}"#);
        let held: Vec<String> = slots_for_task(&home, "mytask").unwrap().into_iter().map(|lease| lease.slot).collect();
        assert_eq!(held, ["work/A_1"]);
        let roles: Vec<(String, String)> = list_leases(&home).unwrap().into_iter().map(|lease| (lease.slot, lease.role)).collect();
        assert_eq!(roles, [("work/A_1".to_string(), "work".to_string()), ("work/A_9".to_string(), "readonly".to_string())]);
    }

    // ── 이 층의 동작 ──

    /// 파일이 없으면 빈 기록이고, 조회는 잠금 파일(과 `.local`)을 만든다. 쓰기는 `{"leases": [...]}` 를 만든다.
    #[test]
    fn missing_record_reads_empty_and_queries_create_the_lock_file() {
        let queries: [(&str, fn(&Home) -> Result<usize, PmError>); 6] = [
            ("list_leases", |home| list_leases(home).map(|rows| rows.len())),
            ("read_lease", |home| read_lease(home, "work/A_1").map(|row| usize::from(row.is_some()))),
            ("slots_for_task", |home| slots_for_task(home, "job").map(|rows| rows.len())),
            ("slot_role", |home| slot_role(home, "work/A_1").map(|role| usize::from(role != "work"))),
            ("list_tasks", |home| list_tasks(home).map(|rows| rows.len())),
            ("find_task", |home| find_task(home, "job").map(|row| usize::from(row.is_some()))),
        ];
        for (name, query) in queries {
            let (_d, home) = home();
            assert!(!home.local_dir.exists());
            assert_eq!(query(&home).unwrap(), 0, "{name}");
            assert!(leases_lock(&home).is_file(), "{name} 이 잠금을 잡았다");
            assert!(!leases_file(&home).exists(), "{name} 은 기록을 만들지 않는다");
        }
        let (_d, home) = home();
        assert!(read_records_raw(&home).unwrap().is_empty());
        assert!(read_leases(&home).unwrap().is_empty() && read_tasks(&home).unwrap().is_empty());
        let lease = Lease::from_row(0, &json(r#"{"slot": "work/A_1", "repo": "A"}"#)).unwrap();
        write_leases(&home, &[lease]).unwrap();
        assert_eq!(
            written(&home),
            "{\n  \"leases\": [\n    {\n      \"slot\": \"work/A_1\",\n      \"repo\": \"A\",\n      \"session\": \"\",\n      \"started\": \"\",\n      \"state\": \"leased\"\n    }\n  ]\n}\n"
        );
    }

    /// 없는 키는 끝에 더하고, 있는 키는 그 자리에서 바꾼다(Python dict 대입).
    #[test]
    fn missing_collection_key_is_appended_at_the_end() {
        let (_d, home) = home();
        seed(&home, r#"{"tasks": [], "z": 1}"#);
        write_leases(&home, &[]).unwrap();
        assert_eq!(dumps(&json(&written(&home)), JsonLayout::OneLine), r#"{"tasks": [], "z": 1, "leases": []}"#);
        seed(&home, r#"{"z": 1, "leases": [], "a": 2}"#);
        let task = Task { name: "가".into(), prefix: Some("P".into()), started: "t".into(), formerly: Vec::new(), extra: Vec::new() };
        edit_records(&home, |records| Ok(records.tasks.push(task))).unwrap();
        write_leases(&home, &[]).unwrap();
        assert_eq!(
            written(&home),
            "{\n  \"z\": 1,\n  \"leases\": [],\n  \"a\": 2,\n  \"tasks\": [\n    {\n      \"name\": \"가\",\n      \"prefix\": \"P\",\n      \"started\": \"t\"\n    }\n  ]\n}\n"
        );
    }

    /// 다른 동작 1·2·7: 손상·형식 실패 기록은 조회 여섯 모두에서 엔진 오류다(Python 판은 빈 값으로 접는다).
    #[test]
    fn damaged_records_are_errors_in_every_query() {
        let damaged = [
            ("{", "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)", true, true),
            ("[]", "최상위 값이 객체가 아니다", true, true),
            (r#"{"leases": {}}"#, "leases 가 배열이 아니다", true, false),
            (r#"{"leases": [1]}"#, "leases[0] 가 객체가 아니다", true, false),
            (r#"{"leases": [{"slot": "s", "repo": "A", "session": null}]}"#, "leases[0].session 가 글이 아니다", true, false),
            (r#"{"tasks": {}}"#, "tasks 가 배열이 아니다", false, true),
            (r#"{"tasks": [1, {"name": ""}]}"#, "tasks[0] 가 이름 있는 객체가 아니다", false, true),
            (r#"{"tasks": [{"name": "j"}, {"name": ""}]}"#, "tasks[1] 가 이름 있는 객체가 아니다", false, true),
        ];
        let lease_queries: [fn(&Home) -> Result<(), PmError>; 4] = [
            |home| list_leases(home).map(drop),
            |home| read_lease(home, "s").map(drop),
            |home| slots_for_task(home, "job").map(drop),
            |home| slot_role(home, "s").map(drop),
        ];
        let task_queries: [fn(&Home) -> Result<(), PmError>; 2] = [|home| list_tasks(home).map(drop), |home| find_task(home, "j").map(drop)];
        for (text, detail, breaks_leases, breaks_tasks) in damaged {
            let (_d, home) = home();
            seed(&home, text);
            let expected = format!("대여 기록 형식 오류: {}: {detail}", display(&leases_file(&home)));
            for (queries, breaks) in [(&lease_queries[..], breaks_leases), (&task_queries[..], breaks_tasks)] {
                for query in queries {
                    match query(&home) {
                        Err(error) => {
                            assert!(breaks, "{text}");
                            let error = engine(error);
                            assert_eq!((error.kind.as_str(), error.detail.as_str()), ("대여 기록", expected.as_str()), "{text}");
                        }
                        Ok(()) => assert!(!breaks, "{text} 를 빈 값으로 읽었다"),
                    }
                }
            }
            // 쓰기도 다시 읽기에서 같은 오류로 멈추고 파일을 바꾸지 않는다(최상위가 깨진 경우).
            if breaks_leases && breaks_tasks {
                assert_eq!(write_leases(&home, &[]).unwrap_err().detail, expected);
                assert_eq!(engine(edit_records(&home, |_| Ok(())).unwrap_err()).detail, expected);
                assert_eq!(written(&home), text);
            }
        }
    }

    /// 다른 동작 5: 기록 자리가 자기를 가리키는 링크(ELOOP)면 없음이 아니라 OS 오류다.
    #[cfg(unix)]
    #[test]
    fn symlink_loop_in_place_is_an_os_error() {
        let (_d, home) = home();
        std::fs::create_dir_all(&home.local_dir).unwrap();
        std::os::unix::fs::symlink(leases_file(&home), leases_file(&home)).unwrap();
        let error = engine(list_leases(&home).unwrap_err());
        assert_eq!(error.kind, "OS 오류");
        assert!(error.detail.starts_with("Too many levels of symbolic links (os error 40): ") || error.detail.contains(" (os error 62): "), "{}", error.detail);
        assert_eq!(engine(list_tasks(&home).unwrap_err()).kind, "OS 오류");
    }

    /// 다른 동작 8: 쓰기가 교체에서 실패하면 원본(여기서는 비지 않은 폴더)이 그대로이고 임시 파일이 남지 않는다.
    #[test]
    fn failed_replace_leaves_original_and_no_temp_file() {
        let (_d, home) = home();
        let place = leases_file(&home);
        std::fs::create_dir_all(place.join("inside")).unwrap();
        let error = write_records_raw(&home, &[("leases".to_string(), JValue::Arr(Vec::new()))]).unwrap_err();
        #[cfg(unix)]
        assert_eq!(error.kind, "OS 오류");
        #[cfg(windows)]
        assert!(!error.kind.is_empty());
        assert!(place.join("inside").is_dir(), "원본 폴더 그대로");
        let temp = home.local_dir.join("worktree-leases.json.tmp");
        assert!(!temp.exists(), "임시 파일이 남지 않는다");
        let names: Vec<_> = std::fs::read_dir(&home.local_dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, [std::ffi::OsString::from("worktree-leases.json")]);
    }

    /// 앞서 죽은 쓰기가 남긴 임시 파일은 다음 쓰기가 덮는다.
    #[test]
    fn leftover_temp_file_is_overwritten() {
        let (_d, home) = home();
        std::fs::create_dir_all(&home.local_dir).unwrap();
        std::fs::write(home.local_dir.join("worktree-leases.json.tmp"), "x".repeat(4096)).unwrap();
        write_records_raw(&home, &[]).unwrap();
        assert_eq!(written(&home), "{}\n");
        assert!(!home.local_dir.join("worktree-leases.json.tmp").exists());
    }

    // ── lease_owned_by_task (T-1121, 저장 측정 `lease_owned.*`) ──

    #[test]
    fn lease_owned_by_task_needs_the_leased_row_of_that_task() {
        let (_d, home) = home();
        assert!(!lease_owned_by_task(&home, "work/A_1", "job").unwrap(), "기록 파일 없음");
        seed(&home, r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "job", "started": "t", "state": "leased"}, {"slot": "work/A_2", "repo": "A", "session": "", "started": "t", "state": "free"}, {"slot": "work/A_3", "repo": "A", "session": "other", "started": "t", "state": "leased"}, {"slot": "work/A_1", "repo": "A", "session": "late", "started": "t", "state": "leased"}]}"#);
        assert!(lease_owned_by_task(&home, "work/A_1", "job").unwrap());
        assert!(!lease_owned_by_task(&home, "work/A_1", "late").unwrap(), "첫 행만 본다");
        assert!(!lease_owned_by_task(&home, "work/A_2", "").unwrap(), "free 행");
        assert!(!lease_owned_by_task(&home, "work/A_3", "job").unwrap(), "다른 task");
        assert!(!lease_owned_by_task(&home, "work/A_9", "job").unwrap(), "없는 슬롯");
        seed(&home, "{broken");
        let error = engine(lease_owned_by_task(&home, "work/A_1", "job").unwrap_err());
        assert_eq!(error.kind, "대여 기록");
        assert!(error.detail.starts_with("대여 기록 형식 오류: "), "{}", error.detail);
    }

    /// readonly 행이면 거절 값(Python 글과 형 이름), 일반 행·행 없음이면 None.
    #[test]
    fn readonly_mutation_refuses_only_readonly_rows() {
        let dir = TempDir::new();
        let home = home_at(dir.path(), None, None).unwrap();
        std::fs::create_dir_all(&home.local_dir).unwrap();
        let row = |slot: &str, role: &str| Lease {
            slot: slot.into(),
            repo: "R".into(),
            session: String::new(),
            started: "t".into(),
            state: "idle".into(),
            git: None,
            role: role.into(),
            bound: false,
            verify: None,
            editing: Vec::new(),
            waiting: Vec::new(),
            extra: Vec::new(),
        };
        with_lease_lock(&home, || Ok(write_leases(&home, &[row("work/R_1", LEASE_ROLE_READONLY), row("work/R_2", LEASE_ROLE_WORK)])?))
            .unwrap();
        let refused = readonly_mutation(&home, "work/R_1", "switch").unwrap().unwrap();
        assert_eq!(ReadonlySlotMutation::TYPE_NAME, "ReadonlySlotMutation");
        assert_eq!(
            refused.to_string(),
            "슬롯 'work/R_1' 은 readonly 공유 슬롯(role=readonly)이라 `switch` 를 거부한다 — 문서 검증 기준면(released base·detached)이라 \
             git 상태를 바꾸는 op 은 불가하다. 갱신은 `pm worktree refresh work/R_1 [--onto <브랜치>]` 로만 한다."
        );
        assert_eq!(readonly_mutation(&home, "work/R_2", "switch").unwrap(), None);
        assert_eq!(readonly_mutation(&home, "work/R_9", "switch").unwrap(), None);
        assert_eq!(
            ReadonlySlotNotLeasable::new("work/R_1", "release").to_string(),
            "슬롯 'work/R_1' 은 readonly 공유 슬롯(role=readonly)이라 `release`(대여/반납) 대상이 아니다 — 무소유 공유 자산(배타 대여 \
             없음·session 없음). 사용자가 허락하면 `pm config worktree remove work/R_1 --user-ack work/R_1 --force` 로 없앤다. 갱신은 `pm worktree refresh work/R_1`."
        );
    }

    fn lease_row(slot: &str, repo: &str) -> String {
        format!(r#"{{"slot": "{slot}", "repo": "{repo}", "session": "job", "started": "t", "state": "leased"}}"#)
    }

    /// `test_slots_for_task_strict_rejects_noncanonical_slot`(3펼침: 상위 탈출, 절대 경로, 저장소 어긋남) — `ValueError` 엔진 오류.
    /// 바른 행과 이름이 저장소를 주장하지 않는 홈 행(`.`)은 통과한다(대조군).
    #[test]
    fn slots_for_task_strict_rejects_noncanonical_slot() {
        let (_d, home) = home();
        for (slot, repo) in [("../escape", "A"), ("/tmp/A_1", "A"), ("work/A_1", "B")] {
            seed(&home, &format!(r#"{{"leases": [{}], "tasks": [{{"name": "job", "prefix": null, "started": "t"}}]}}"#, lease_row(slot, repo)));
            let error = engine(slots_for_task_strict(&home, "job").unwrap_err());
            assert_eq!(error.kind, "값 오류", "{slot}");
            assert!(error.detail.starts_with("task 'job' 보유 슬롯"), "{slot}: {}", error.detail);
        }
        seed(&home, &format!(r#"{{"leases": [{}, {}]}}"#, lease_row("work/A_1", "A"), lease_row(".", "A")));
        let slots: Vec<String> = slots_for_task_strict(&home, "job").unwrap().into_iter().map(|lease| lease.slot).collect();
        assert_eq!(slots, ["work/A_1", "."]);
        seed(&home, r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "job", "state": "leased"}"#);
        assert_eq!(engine(slots_for_task_strict(&home, "job").unwrap_err()).kind, "대여 기록");
    }

    /// `_is_registered_task` — 닫힌 task 도 기록에 있으면 등록이다(열림 여부를 보지 않는다).
    #[test]
    fn is_registered_task_reads_the_task_rows() {
        let (_d, home) = home();
        assert!(!is_registered_task(&home, "job").unwrap());
        seed(&home, r#"{"leases": [], "tasks": [{"name": "job", "prefix": null, "started": "t", "open": false}]}"#);
        assert!(is_registered_task(&home, "job").unwrap());
        assert!(!is_registered_task(&home, "other").unwrap());
    }
}
