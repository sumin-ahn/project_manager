//! 대여 기록 행과 task 행의 자료형 (Python `domain/worktree_records.py` 의 `Lease`·`Task` 와 키 표).
//!
//! 행을 읽을 때 정한 키 밖의 키는 `extra` 에 원래 순서로 남기고, 쓸 때 정한 키 뒤에 다시 쓴다. Python 판은 옛 칸
//! (대여 행 `branch`·`pid`, task 행 `open`·`pid`·`todos`)을 읽을 때 버리지만 Rust 판은 모르는 키로 남긴다(옛 판에서
//! 올라오는 다리가 지운다). 글이어야 하는 칸이 글이 아니면 형식 실패다(Python 판은 그 값을 그대로 다시 쓴다).

use pm_pycompat::pyjson::{py_truthy, JValue};

/// `_LEASE_ROLE_READONLY` — 무소유 공유 슬롯의 role.
pub const LEASE_ROLE_READONLY: &str = "readonly";
/// role 이 없을 때의 값(쓰지 않는다).
pub const LEASE_ROLE_WORK: &str = "work";
/// state 가 없을 때의 값.
pub const LEASE_STATE_LEASED: &str = "leased";

/// `_LEASE_CANONICAL_KEYS` — 이 판이 칸으로 읽는 대여 행 키.
const LEASE_KEYS: [&str; 9] = ["slot", "repo", "session", "started", "state", "git", "role", "bound", "verify"];
/// `_TASK_CANONICAL_KEYS` 가운데 칸으로 읽는 키(옛 칸 `open`·`pid`·`todos` 는 모르는 키다).
const TASK_KEYS: [&str; 4] = ["name", "prefix", "session", "started"];

/// 대여 기록 한 행(Python `Lease`).
#[derive(Clone, Debug, PartialEq)]
pub struct Lease {
    pub slot: String,
    pub repo: String,
    /// 없으면 "".
    pub session: String,
    /// 없으면 "".
    pub started: String,
    /// 없으면 "leased".
    pub state: String,
    /// 없거나 null 이면 None(쓰지 않는다). 안쪽 모르는 키는 그대로다.
    pub git: Option<JValue>,
    /// 없으면 "work"(그때는 쓰지 않는다).
    pub role: String,
    /// Python `bool(값)`. 참일 때만 `true` 로 쓴다.
    pub bound: bool,
    /// 없거나 null 이면 None(쓰지 않는다).
    pub verify: Option<String>,
    /// 정한 키 밖의 키(옛 칸 포함), 원래 순서.
    pub extra: Vec<(String, JValue)>,
}

/// 행 객체의 키·값 — 객체가 아니면 None.
fn pairs(row: &JValue) -> Option<&[(String, JValue)]> {
    match row {
        JValue::Obj(pairs) => Some(pairs),
        _ => None,
    }
}

/// 정한 키 밖의 키·값, 원래 순서.
fn extra_pairs(pairs: &[(String, JValue)], known: &[&str]) -> Vec<(String, JValue)> {
    pairs.iter().filter(|(key, _)| !known.contains(&key.as_str())).cloned().collect()
}

/// 한 행의 칸 읽기 — 형식 실패 글은 `{collection}[{index}]` 를 머리로 붙인다.
struct RowFields<'a> {
    collection: &'static str,
    index: usize,
    row: &'a JValue,
}

impl RowFields<'_> {
    fn not_text(&self, key: &str) -> String {
        format!("{}[{}].{key} 가 글이 아니다", self.collection, self.index)
    }

    /// 있으면 글이어야 하는 칸. 없으면 `default`.
    fn text_or(&self, key: &str, default: &str) -> Result<String, String> {
        match self.row.get(key) {
            None => Ok(default.to_string()),
            Some(JValue::Str(text)) => Ok(text.clone()),
            Some(_) => Err(self.not_text(key)),
        }
    }

    /// 없거나 null 이면 None, 그 밖은 글이어야 하는 칸.
    fn optional_text(&self, key: &str) -> Result<Option<String>, String> {
        match self.row.get(key) {
            None | Some(JValue::Null) => Ok(None),
            Some(JValue::Str(text)) => Ok(Some(text.clone())),
            Some(_) => Err(self.not_text(key)),
        }
    }

    /// 있어야 하는 글 칸.
    fn required_text(&self, key: &str) -> Result<String, String> {
        match self.row.get(key) {
            None => Err(format!("{}[{}] 에 {key} 가 없다", self.collection, self.index)),
            Some(JValue::Str(text)) => Ok(text.clone()),
            Some(_) => Err(self.not_text(key)),
        }
    }
}

impl Lease {
    /// `Lease.from_dict` 와 `_read_records_strict` 의 행 검사. 오류는 `LeaseReadError::Format` 의 detail 글이다.
    pub fn from_row(index: usize, row: &JValue) -> Result<Lease, String> {
        let Some(pairs) = pairs(row) else { return Err(format!("leases[{index}] 가 객체가 아니다")) };
        let fields = RowFields { collection: "leases", index, row };
        Ok(Lease {
            slot: fields.required_text("slot")?,
            repo: fields.required_text("repo")?,
            session: fields.text_or("session", "")?,
            started: fields.text_or("started", "")?,
            state: fields.text_or("state", LEASE_STATE_LEASED)?,
            git: row.get("git").filter(|value| **value != JValue::Null).cloned(),
            role: fields.text_or("role", LEASE_ROLE_WORK)?,
            bound: row.get("bound").is_some_and(py_truthy),
            verify: fields.optional_text("verify")?,
            extra: extra_pairs(pairs, &LEASE_KEYS),
        })
    }

    /// `Lease.to_dict` — slot, repo, session, started, state, (git), (role), (bound), (verify), extra 순.
    pub fn to_row(&self) -> JValue {
        let text = |value: &str| JValue::Str(value.to_string());
        let mut pairs = vec![
            ("slot".to_string(), text(&self.slot)),
            ("repo".to_string(), text(&self.repo)),
            ("session".to_string(), text(&self.session)),
            ("started".to_string(), text(&self.started)),
            ("state".to_string(), text(&self.state)),
        ];
        if let Some(git) = &self.git {
            pairs.push(("git".to_string(), git.clone()));
        }
        if self.role != LEASE_ROLE_WORK {
            pairs.push(("role".to_string(), text(&self.role)));
        }
        if self.bound {
            pairs.push(("bound".to_string(), JValue::Bool(true)));
        }
        if let Some(verify) = &self.verify {
            pairs.push(("verify".to_string(), text(verify)));
        }
        pairs.extend(self.extra.iter().cloned());
        JValue::Obj(pairs)
    }
}

/// 대여 기록 `tasks` 한 행(Python `Task`).
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub name: String,
    /// null 이면 None. 언제나 쓴다(`"prefix": null`).
    pub prefix: Option<String>,
    /// 글이 아니면 ""(Python 과 같다).
    pub session: String,
    /// 없으면 "".
    pub started: String,
    pub extra: Vec<(String, JValue)>,
}

impl Task {
    /// `Task.from_dict` 와 `_read_tasks_strict` 의 행 검사. 오류는 `LeaseReadError::Format` 의 detail 글이다.
    pub fn from_row(index: usize, row: &JValue) -> Result<Task, String> {
        let pairs = pairs(row)
            .filter(|_| row.get("name").is_some_and(py_truthy))
            .ok_or_else(|| format!("tasks[{index}] 가 이름 있는 객체가 아니다"))?;
        let fields = RowFields { collection: "tasks", index, row };
        Ok(Task {
            name: fields.required_text("name")?,
            prefix: fields.optional_text("prefix")?,
            session: row.get("session").and_then(JValue::as_str).unwrap_or_default().to_string(),
            started: fields.text_or("started", "")?,
            extra: extra_pairs(pairs, &TASK_KEYS),
        })
    }

    /// `Task.to_dict` — name, prefix, session, started, extra 순.
    pub fn to_row(&self) -> JValue {
        let mut pairs = vec![
            ("name".to_string(), JValue::Str(self.name.clone())),
            ("prefix".to_string(), self.prefix.clone().map_or(JValue::Null, JValue::Str)),
            ("session".to_string(), JValue::Str(self.session.clone())),
            ("started".to_string(), JValue::Str(self.started.clone())),
        ];
        pairs.extend(self.extra.iter().cloned());
        JValue::Obj(pairs)
    }

    /// `Task.open` — 연 세션이 있다.
    pub fn open(&self) -> bool {
        !self.session.is_empty()
    }
}

#[cfg(test)]
mod tests {
    //! Python `tests/test_worktree_pool.py` 의 Lease·Task 시험 15개와 `test_session_alive_from_records.py` 1개(설계 시험 대응표).
    use super::*;
    use pm_pycompat::pyjson::{dumps, loads, JsonLayout};

    fn json(text: &str) -> JValue {
        loads(text).unwrap()
    }

    fn lease(row: &str) -> Lease {
        Lease::from_row(0, &json(row)).unwrap()
    }

    fn one_line(value: &JValue) -> String {
        dumps(value, JsonLayout::OneLine)
    }

    /// Python `Lease(slot="work/A_1", repo="A", session=session, started="t", state=state)` 기본 칸.
    fn plain(session: &str, state: &str) -> Lease {
        Lease {
            slot: "work/A_1".into(),
            repo: "A".into(),
            session: session.into(),
            started: "t".into(),
            state: state.into(),
            git: None,
            role: LEASE_ROLE_WORK.into(),
            bound: false,
            verify: None,
            extra: Vec::new(),
        }
    }

    const OLD: &str = r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}"#;

    #[test]
    fn bound_default_false_omitted_from_dict() {
        let row = plain("me", "leased").to_row();
        assert!(row.get("bound").is_none());
        assert_eq!(one_line(&row), OLD);
    }

    #[test]
    fn bound_true_round_trips() {
        let original = Lease { bound: true, ..plain("me", "leased") };
        let row = original.to_row();
        assert_eq!(row.get("bound"), Some(&JValue::Bool(true)));
        assert_eq!(Lease::from_row(0, &row).unwrap(), original);
    }

    #[test]
    fn from_dict_missing_bound_defaults_false_backcompat() {
        let read = lease(OLD);
        assert!(!read.bound);
        assert_eq!(one_line(&read.to_row()), OLD);
    }

    #[test]
    fn from_dict_missing_role_defaults_work_backcompat() {
        let read = lease(OLD);
        assert_eq!(read.role, "work");
        assert!(read.to_row().get("role").is_none());
        assert_eq!(one_line(&read.to_row()), OLD);
    }

    #[test]
    fn from_dict_old_records_without_git_round_trips_lossless() {
        let read = lease(OLD);
        assert_eq!(read.git, None);
        assert!(read.to_row().get("git").is_none());
        assert_eq!(one_line(&read.to_row()), OLD);
    }

    /// Python `to_dict` 는 정한 키 뒤에 모르는 키를 원래 순서로 둔다(dict 비교는 순서를 보지 않아 글로 확인한다).
    #[test]
    fn from_dict_preserves_unknown_keys_round_trip() {
        let payload = r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "test_cmd": "make slot-a", "git": {"base": {"branch": "main", "commit": "abc"}, "branch": "A_1", "head": "def", "submodules": [{"path": "v", "pin": "p"}], "recorded_at": "2026-07-17T14:27:00+09:00"}, "task": "myjob", "future_key": {"nested": [1, 2]}}"#;
        let read = lease(payload);
        assert_eq!(
            one_line(&read.to_row()),
            r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "git": {"base": {"branch": "main", "commit": "abc"}, "branch": "A_1", "head": "def", "submodules": [{"path": "v", "pin": "p"}], "recorded_at": "2026-07-17T14:27:00+09:00"}, "test_cmd": "make slot-a", "task": "myjob", "future_key": {"nested": [1, 2]}}"#
        );
        assert_eq!(one_line(&JValue::Obj(read.extra.clone())), r#"{"test_cmd": "make slot-a", "task": "myjob", "future_key": {"nested": [1, 2]}}"#);
        assert_eq!(read.git.as_ref(), json(payload).get("git"));
    }

    #[test]
    fn lease_git_field_round_trip_including_unknown_subkeys() {
        let git = json(r#"{"base": {"branch": "main", "commit": "c"}, "branch": "A_1", "head": "h", "submodules": [{"path": "v", "pin": "p"}], "recorded_at": "t", "future_subkey": 1}"#);
        let original = Lease { git: Some(git.clone()), ..plain("me", "leased") };
        let restored = Lease::from_row(0, &original.to_row()).unwrap();
        assert_eq!(restored.git, Some(git));
        assert_eq!(restored, original);
    }

    #[test]
    fn lease_reads_verify_as_attribute_not_extra() {
        let row = r#"{"slot": "work/A_1", "repo": "A", "session": "", "started": "t", "state": "idle", "verify": "command: make"}"#;
        let read = lease(row);
        assert_eq!(read.verify.as_deref(), Some("command: make"));
        assert!(read.extra.is_empty());
        assert_eq!(one_line(&read.to_row()), row);
        let bare = lease(r#"{"slot": "work/A_1", "repo": "A", "session": "", "started": "t", "state": "idle"}"#);
        assert_eq!(bare.verify, None);
        assert!(bare.to_row().get("verify").is_none());
    }

    #[test]
    fn lease_role_default_work_omitted_from_dict() {
        let original = plain("me", "leased");
        assert_eq!(original.role, "work");
        assert!(original.to_row().get("role").is_none());
    }

    #[test]
    fn lease_role_readonly_round_trips() {
        let original = Lease { role: LEASE_ROLE_READONLY.into(), ..plain("", "leased") };
        let row = original.to_row();
        assert_eq!(row.get("role"), Some(&JValue::Str("readonly".into())));
        let restored = Lease::from_row(0, &row).unwrap();
        assert_eq!(restored.role, "readonly");
        assert_eq!(restored, original);
    }

    #[test]
    fn old_test_cmd_field_is_kept_as_extra() {
        let old = r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "test_cmd": "make slot-a"}"#;
        let read = lease(old);
        assert_eq!(read.extra, vec![("test_cmd".to_string(), JValue::Str("make slot-a".into()))]);
        assert_eq!(one_line(&read.to_row()), old);
    }

    #[test]
    fn task_default_prefix_none() {
        let task = Task { name: "job1".into(), prefix: None, session: String::new(), started: "t".into(), extra: Vec::new() };
        assert_eq!(task.to_row().get("prefix"), Some(&JValue::Null));
        assert_eq!(one_line(&task.to_row()), r#"{"name": "job1", "prefix": null, "session": "", "started": "t"}"#);
    }

    #[test]
    fn task_serialization_round_trip() {
        let task = Task {
            name: "job1".into(),
            prefix: Some("PAY".into()),
            session: "s-test".into(),
            started: "t".into(),
            extra: vec![("future".into(), json(r#"{"k": 1}"#))],
        };
        let row = task.to_row();
        assert_eq!(one_line(&row), r#"{"name": "job1", "prefix": "PAY", "session": "s-test", "started": "t", "future": {"k": 1}}"#);
        assert!(row.get("pid").is_none() && row.get("open").is_none());
        assert_eq!(Task::from_row(0, &row).unwrap(), task);
    }

    /// 바꿔 옮김(다른 동작 6): Python 은 옛 `branch` 를 버리고 Rust 는 모르는 키로 남긴다.
    #[test]
    fn from_dict_ignores_legacy_branch_key() {
        let legacy = r#"{"slot": "work/A_1", "repo": "A", "branch": "stale-copy", "session": "me", "started": "t", "state": "leased"}"#;
        let read = lease(legacy);
        assert_eq!(read.slot, "work/A_1");
        assert_eq!(read.extra, vec![("branch".to_string(), JValue::Str("stale-copy".into()))]);
        assert_eq!(
            one_line(&read.to_row()),
            r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "branch": "stale-copy"}"#
        );
    }

    /// 바꿔 옮김(다른 동작 6): 옛 `branch`·`pid` 도 다른 모르는 키와 같이 원래 순서로 남는다.
    #[test]
    fn from_dict_still_drops_legacy_top_level_branch_with_extra_preservation() {
        let payload = r#"{"slot": "work/A_1", "repo": "A", "branch": "stale-copy", "session": "me", "started": "t", "state": "leased", "task": "myjob", "pid": 7}"#;
        let read = lease(payload);
        assert_eq!(one_line(&JValue::Obj(read.extra.clone())), r#"{"branch": "stale-copy", "task": "myjob", "pid": 7}"#);
        assert_eq!(read.to_row().get("task"), Some(&JValue::Str("myjob".into())));
        assert_eq!(read.to_row().get("branch"), Some(&JValue::Str("stale-copy".into())));
    }

    /// 바꿔 옮김(다른 동작 6): 열림은 session 에서 정하고, 옛 `pid`·`open` 은 모르는 키로 남는다.
    #[test]
    fn the_task_record_has_only_two_values() {
        let migrated = Task::from_row(0, &json(r#"{"name": "job", "prefix": null, "pid": 1613552, "open": true, "started": "t"}"#)).unwrap();
        let bound = Task::from_row(0, &json(r#"{"name": "job", "prefix": null, "session": "ses-1", "started": "t"}"#)).unwrap();
        assert!(!migrated.open() && bound.open());
        assert_eq!(
            one_line(&migrated.to_row()),
            r#"{"name": "job", "prefix": null, "session": "", "started": "t", "pid": 1613552, "open": true}"#
        );
        assert_eq!(bound.to_row().get("session"), Some(&JValue::Str("ses-1".into())));
    }

    // ── 다른 동작 7: 글이어야 하는 칸 ──

    #[test]
    fn non_text_fields_are_format_failures() {
        let lease_cases = [
            (r#"1"#, "leases[0] 가 객체가 아니다"),
            (r#"{"repo": "A"}"#, "leases[0] 에 slot 가 없다"),
            (r#"{"slot": "work/A_1"}"#, "leases[0] 에 repo 가 없다"),
            (r#"{"slot": 1, "repo": "A"}"#, "leases[0].slot 가 글이 아니다"),
            (r#"{"slot": "s", "repo": null}"#, "leases[0].repo 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "session": null}"#, "leases[0].session 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "started": 5}"#, "leases[0].started 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "state": false}"#, "leases[0].state 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "role": null}"#, "leases[0].role 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "verify": 1}"#, "leases[0].verify 가 글이 아니다"),
        ];
        for (row, detail) in lease_cases {
            assert_eq!(Lease::from_row(0, &json(row)).unwrap_err(), detail, "{row}");
        }
        assert_eq!(Lease::from_row(3, &json("[]")).unwrap_err(), "leases[3] 가 객체가 아니다");
        let task_cases = [
            (r#"1"#, "tasks[0] 가 이름 있는 객체가 아니다"),
            (r#"{"name": ""}"#, "tasks[0] 가 이름 있는 객체가 아니다"),
            (r#"{"name": 0}"#, "tasks[0] 가 이름 있는 객체가 아니다"),
            (r#"{"prefix": "P"}"#, "tasks[0] 가 이름 있는 객체가 아니다"),
            (r#"{"name": 5}"#, "tasks[0].name 가 글이 아니다"),
            (r#"{"name": "j", "prefix": 1}"#, "tasks[0].prefix 가 글이 아니다"),
            (r#"{"name": "j", "started": null}"#, "tasks[0].started 가 글이 아니다"),
        ];
        for (row, detail) in task_cases {
            assert_eq!(Task::from_row(0, &json(row)).unwrap_err(), detail, "{row}");
        }
        // 허용: 글 아닌 task session 은 ""(Python 과 같음), null verify·git 은 쓰지 않음, bound 는 Python bool.
        let task = Task::from_row(0, &json(r#"{"name": "j", "session": 5}"#)).unwrap();
        assert_eq!(task.session, "");
        let read = lease(r#"{"slot": "s", "repo": "A", "git": null, "verify": null, "bound": "x", "role": "work"}"#);
        assert_eq!(one_line(&read.to_row()), r#"{"slot": "s", "repo": "A", "session": "", "started": "", "state": "leased", "bound": true}"#);
        let falsy = lease(r#"{"slot": "s", "repo": "A", "bound": 0.0, "git": false}"#);
        assert_eq!(one_line(&falsy.to_row()), r#"{"slot": "s", "repo": "A", "session": "", "started": "", "state": "leased", "git": false}"#);
    }
}
