//! 무인자 `pm board list`(세션 기본 뷰)·`--all` — Python `tests/test_board_default_view.py` 를 옮겼다.
//! 세션은 `PM_SESSION_NAME`(기본 project_manager_1), 조회 user 는 local.conf `identity.user` 로 준다.

use crate::common;

use pm_pycompat::pyyaml::Value;
use pm_infra::ticket_store::dump_ticket;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

struct Proj(PathBuf);

impl Drop for Proj {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

impl Proj {
    fn new(user: Option<&str>) -> Proj {
        let n = N.fetch_add(1, Ordering::SeqCst);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("dv-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let proj = base.join("proj");
        for st in ["open", "claimed", "blocked", "done"] {
            std::fs::create_dir_all(proj.join(".project_manager/wiki/tickets").join(st)).unwrap();
        }
        std::fs::create_dir_all(proj.join(".project_manager/.local")).unwrap();
        common::write_engine_pin(&proj);
        let conf = user.map(|u| format!("identity.user={u}\n")).unwrap_or_default();
        std::fs::write(proj.join(".project_manager/local.conf"), conf).unwrap();
        Proj(proj.canonicalize().unwrap())
    }

    fn seed(&self, tid: &str, status: &str, claimed_by: Option<&str>, created_by: Option<&str>) {
        let s = |v: &str| Value::Str(v.into());
        let o = |v: Option<&str>| v.map(s).unwrap_or(Value::Null);
        let fm = Value::Map(vec![
            (s("id"), s(tid)),
            (s("title"), s("t")),
            (s("status"), s(status)),
            (s("claimed_by"), o(claimed_by)),
            (s("created_by"), o(created_by)),
            (s("depends_on"), Value::Seq(vec![])),
            (s("tags"), Value::Seq(vec![])),
        ]);
        let path = self.0.join(".project_manager/wiki/tickets").join(status).join(format!("{tid}-seed.md"));
        dump_ticket(&path, &fm, "# seed\n").unwrap();
    }

    /// (rc, stdout, stderr). session=None 이면 무바인딩.
    fn run(&self, args: &[&str], session: Option<&str>) -> (i32, String, String) {
        let mut cmd = common::pm_command(&self.0);
        // 홈은 언제나 `--home` 으로 준다(슬롯이 PM 홈 안이라 위로 찾기가 실제 PM 홈을 잡는다).
        cmd.arg("--home").arg(&self.0).arg("board").arg("list").args(args).current_dir(&self.0);
        cmd.env_remove("CLAUDE_SESSION_NAME").env_remove("PM_SESSION_NAME");
        cmd.env("GIT_CONFIG_GLOBAL", self.0.join("no-gitconfig")).env("GIT_CONFIG_NOSYSTEM", "1");
        // 시험 임시 뿌리 위의 저장소(작업공간 checkout)와 그 설정을 읽지 않게 git 탐색을 여기서 멈춘다.
        cmd.env("GIT_CEILING_DIRECTORIES", env!("CARGO_TARGET_TMPDIR"));
        if let Some(s) = session {
            cmd.env("PM_SESSION_NAME", s);
        }
        let o = cmd.output().unwrap();
        (o.status.code().unwrap(), String::from_utf8(o.stdout).unwrap(), String::from_utf8(o.stderr).unwrap())
    }

    fn ids(&self, args: &[&str], session: Option<&str>) -> Vec<String> {
        let (rc, out, err) = self.run(args, session);
        assert_eq!(rc, 0, "{err}");
        assert!(!out.contains("그 외 open"));
        out.lines()
            .map(str::trim)
            .filter(|l| l.starts_with('[') && l.contains(']'))
            .map(|l| l.split_once(']').unwrap().1.split_whitespace().next().unwrap().to_string())
            .collect()
    }
}

const PM1: Option<&str> = Some("project_manager_1");

fn set(ids: Vec<String>) -> Vec<String> {
    let mut ids = ids;
    ids.sort();
    ids
}

#[test]
fn stream_open_by_created_session() {
    let p = Proj::new(Some("alice"));
    p.seed("T-0001", "open", None, Some("alice/project_manager_1"));
    p.seed("T-0002", "open", None, Some("bob/project_manager_2"));
    p.seed("T-0003", "open", None, Some("alice/project_manager_2"));
    assert_eq!(p.ids(&[], PM1), ["T-0001"]);
}

#[test]
fn created_session_matches_task_session() {
    let p = Proj::new(Some("alice"));
    p.seed("T-PAY-001", "open", None, Some("alice/refactor"));
    p.seed("T-PAY-002", "open", None, Some("bob/other"));
    p.seed("T-ACC-001", "open", None, Some("alice/refactor"));
    assert_eq!(set(p.ids(&[], Some("refactor"))), ["T-ACC-001", "T-PAY-001"]);
}

#[test]
fn created_session_requires_same_user() {
    let p = Proj::new(Some("alice"));
    p.seed("T-PAY-001", "open", None, Some("bob/refactor"));
    p.seed("T-PAY-002", "open", None, Some("alice/refactor"));
    p.seed("T-ACC-001", "open", None, Some("alice/other"));
    assert_eq!(p.ids(&[], Some("refactor")), ["T-PAY-002"]);
}

#[test]
fn shows_my_session_claim() {
    let p = Proj::new(Some("alice"));
    p.seed("T-0001", "claimed", Some("alice/project_manager_1"), None);
    p.seed("T-0002", "claimed", Some("bob/project_manager_2"), None);
    assert_eq!(p.ids(&[], PM1), ["T-0001"]);
}

#[test]
fn solo_legacy_slot_claim_shown() {
    let p = Proj::new(None);
    p.seed("T-0003", "claimed", Some("project_manager_1"), None);
    assert_eq!(p.ids(&[], PM1), ["T-0003"]);
}

#[test]
fn claim_filter_requires_same_user() {
    let p = Proj::new(Some("alice"));
    p.seed("T-0001", "claimed", Some("alice/project_manager_1"), None);
    p.seed("T-0002", "claimed", Some("bob/project_manager_1"), None);
    p.seed("T-0003", "claimed", Some("project_manager_1"), None);
    p.seed("T-0004", "claimed", Some("alice/project_manager_2"), None);
    assert_eq!(p.ids(&[], PM1), ["T-0001"]);
}

#[test]
fn same_named_task_isolated_by_user() {
    let p = Proj::new(Some("alice"));
    p.seed("T-0001", "open", None, Some("alice/main"));
    p.seed("T-0002", "open", None, Some("bob/main"));
    p.seed("T-0003", "claimed", Some("alice/main"), None);
    p.seed("T-0004", "claimed", Some("bob/main"), None);
    assert_eq!(set(p.ids(&[], Some("main"))), ["T-0001", "T-0003"]);
}

#[test]
fn released_slot_hides_previous_holder_open() {
    let p = Proj::new(Some("bob"));
    p.seed("T-0001", "open", None, Some("alice/project_manager_1"));
    p.seed("T-0002", "open", None, Some("bob/project_manager_1"));
    assert_eq!(p.ids(&[], PM1), ["T-0002"]);
}

#[test]
fn unresolved_user_keeps_solo_qualified_claim() {
    let p = Proj::new(None);
    p.seed("T-0001", "claimed", Some("alice/project_manager_1"), None);
    assert_eq!(p.ids(&[], PM1), ["T-0001"]);
}

#[test]
fn unresolved_user_multi_user_strict_excludes() {
    let p = Proj::new(None);
    p.seed("T-0001", "open", None, Some("alice/main"));
    p.seed("T-0002", "open", None, Some("bob/main"));
    p.seed("T-0003", "claimed", Some("alice/main"), None);
    p.seed("T-0004", "claimed", Some("bob/main"), None);
    let (_, out, err) = p.run(&[], Some("main"));
    assert!(out.contains("(no tickets)"));
    assert!(err.contains("세션격리(strict-exclude)"));
}

#[test]
fn solo_resolved_user_legacy_slot_claim_shown() {
    let p = Proj::new(Some("alice"));
    p.seed("T-0001", "claimed", Some("project_manager_1"), None);
    assert_eq!(p.ids(&[], PM1), ["T-0001"]);
}

#[test]
fn created_by_without_session_hidden() {
    let p = Proj::new(Some("alice"));
    p.seed("T-0001", "open", None, Some("alice/project_manager_1"));
    p.seed("T-0005", "open", None, Some("alice"));
    assert_eq!(p.ids(&[], PM1), ["T-0001"]);
}

#[test]
fn unbound_falls_back_to_user_stream() {
    let p = Proj::new(Some("alice"));
    p.seed("T-0001", "open", None, Some("alice/whatever"));
    p.seed("T-0002", "open", None, Some("bob/x"));
    assert_eq!(p.ids(&[], None), ["T-0001"]);
}

#[test]
fn solo_no_identity_degrades_to_all_open() {
    let p = Proj::new(None);
    p.seed("T-0002", "open", None, None);
    assert_eq!(p.ids(&[], None), ["T-0002"]);
}

#[test]
fn no_stream_or_truly_empty_shows_no_tickets() {
    let p = Proj::new(Some("alice"));
    p.seed("T-0002", "open", None, Some("bob/project_manager_2"));
    assert!(p.run(&[], PM1).1.contains("(no tickets)"));
    let q = Proj::new(None);
    q.seed("T-0009", "done", Some("bob/project_manager_2"), None);
    assert!(q.run(&[], PM1).1.contains("(no tickets)"));
}

#[test]
fn all_flag_shows_full_board() {
    let p = Proj::new(Some("alice"));
    p.seed("T-0001", "claimed", Some("alice/project_manager_1"), None);
    p.seed("T-0002", "claimed", Some("bob/project_manager_2"), None);
    p.seed("T-0003", "open", None, Some("bob/project_manager_2"));
    assert_eq!(set(p.ids(&["--all"], PM1)), ["T-0001", "T-0002", "T-0003"]);
}

#[test]
fn all_does_not_resolve_identity() {
    // 정체성을 해소하면 멈추는 local.conf(구표기 키) — `--all` 은 읽지 않으므로 통과한다.
    let p = Proj::new(None);
    std::fs::write(p.0.join(".project_manager/local.conf"), "user=old\n").unwrap();
    p.seed("T-0001", "open", None, None);
    assert_eq!(p.ids(&["--all"], PM1), ["T-0001"]);
    assert_eq!(p.run(&[], PM1).0, 1, "무인자 뷰는 정체성을 해소하다 멈춘다");
}

#[test]
fn all_mutually_exclusive_with_mine_task_and_repo() {
    let p = Proj::new(None);
    for args in [vec!["--all", "--mine"], vec!["--all", "--task", "refactor"]] {
        let (rc, _, err) = p.run(&args, PM1);
        assert_eq!(rc, 1);
        assert!(err.contains("--all"), "{err}");
    }
    assert_eq!(p.run(&["--all", "--repo", "proj", "--slot", "1"], PM1).0, 2);
    assert_eq!(p.run(&["--all"], PM1).0, 0);
}

#[test]
fn blocking_legacy_conf_key_stops_with_the_python_message() {
    // 기대 글은 Python 판 `board.py list` 의 traceback 마지막 예외 글(CPython 3.12 실측)과 같다.
    let p = Proj::new(None);
    let conf = p.0.join(".project_manager/local.conf");
    std::fs::write(&conf, "identity.user=alice\nsession=s\nuser=old\nctx_window_tokens_claude=1\n").unwrap();
    p.seed("T-0001", "open", None, None);
    let (rc, _out, err) = p.run(&["--mine"], PM1);
    assert_eq!(rc, 1);
    assert_eq!(
        err,
        format!(
            "[엔진 오류] LegacyConfKeyError: local.conf 에 구표기 키가 남아 있습니다 ({}) — 값이 조용히 엔진 기본값으로 떨어지지 않도록 여기서 멈춥니다.\n  · `user` → `identity.user`\n  · `ctx_window_tokens_claude` → `harness.claude.ctx_window_tokens`\n모델 값은 자동으로 옮기지 않습니다 — 하네스·모델 조합은 환경마다 다르므로 PM 과 합의해 수동으로 설정하십시오.\n.codex/config.toml 는 채택자 소유라 갱신되지 않습니다 — `delegate.enabled` 문구(위임 허용 스위치 서술) 를 직접 고치세요.\n",
            conf.display()
        )
    );
}
