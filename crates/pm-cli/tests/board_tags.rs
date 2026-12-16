//! `pm board list` 의 태그 표시·필터 — Python `tests/test_board_tags_typesafe.py` 의 `cmd_list_*` 5개를 옮겼다.
//! 깨진 대여 기록에서 기본 보기와 `--mine` 이 엔진 오류로 멈추는 것도 본다(Python 판은 세션 미해소로 계속한다).

use crate::common;

use pm_infra::ticket_store::dump_ticket;
use pm_pycompat::pyyaml::Value;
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
    fn new() -> Proj {
        let n = N.fetch_add(1, Ordering::SeqCst);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tags-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let proj = base.join("proj");
        for status in ["open", "claimed", "blocked", "done"] {
            std::fs::create_dir_all(proj.join(".project_manager/wiki/tickets").join(status)).unwrap();
        }
        std::fs::create_dir_all(proj.join(".project_manager/.local")).unwrap();
        common::write_engine_pin(&proj);
        Proj(proj.canonicalize().unwrap())
    }

    /// `_seed_ticket` — 정수를 담을 수 있는 tags 로 티켓 하나.
    fn seed(&self, tid: &str, tags: Vec<Value>) {
        let s = |v: &str| Value::Str(v.into());
        let fm = Value::Map(vec![
            (s("id"), s(tid)),
            (s("title"), s("t")),
            (s("status"), s("open")),
            (s("claimed_by"), Value::Null),
            (s("depends_on"), Value::Seq(vec![])),
            (s("touches"), Value::Seq(vec![])),
            (s("tags"), Value::Seq(tags)),
        ]);
        let path = self.0.join(".project_manager/wiki/tickets/open").join(format!("{tid}-seed.md"));
        dump_ticket(&path, &fm, "# seed\n").unwrap();
    }

    /// (rc, stdout, stderr). 홈은 언제나 `--home`, 세션 변수는 지우고 git 은 시험 폴더 밖 설정을 읽지 않는다.
    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let mut cmd = common::pm_command(self.0.parent().unwrap());
        cmd.arg("--home").arg(&self.0).arg("board").arg("list").args(args).current_dir(&self.0);
        cmd.env_remove("CLAUDE_SESSION_NAME").env_remove("PM_SESSION_NAME");
        cmd.env("GIT_CONFIG_GLOBAL", self.0.join("no-gitconfig")).env("GIT_CONFIG_NOSYSTEM", "1");
        cmd.env("GIT_CEILING_DIRECTORIES", env!("CARGO_TARGET_TMPDIR"));
        let output = cmd.output().unwrap();
        (output.status.code().unwrap(), String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap())
    }

    fn list_all(&self, args: &[&str]) -> String {
        let (rc, out, err) = self.run(&[&["--all"], args].concat());
        assert_eq!(rc, 0, "{err}");
        out
    }
}

fn int(value: i64) -> Value {
    Value::Int(value)
}

fn text(value: &str) -> Value {
    Value::Str(value.into())
}

#[test]
fn cmd_list_numeric_tags_no_crash() {
    let proj = Proj::new();
    proj.seed("T-0001", vec![int(2026), text("cleanup")]);
    assert!(proj.list_all(&[]).contains("2026,cleanup"));
}

#[test]
fn cmd_list_all_numeric_tags_no_crash() {
    let proj = Proj::new();
    proj.seed("T-0002", vec![int(2026), int(7)]);
    assert!(proj.list_all(&[]).contains("2026,7"));
}

#[test]
fn cmd_list_string_tags_unchanged() {
    let proj = Proj::new();
    proj.seed("T-0003", vec![text("bug"), text("crash")]);
    assert!(proj.list_all(&[]).contains("bug,crash"));
}

#[test]
fn cmd_list_tag_filter_matches_numeric() {
    let proj = Proj::new();
    proj.seed("T-0006", vec![int(2026), text("cleanup")]);
    assert!(proj.list_all(&["--tag", "2026"]).contains("T-0006"));
}

#[test]
fn cmd_list_tag_filter_string_still_matches() {
    let proj = Proj::new();
    proj.seed("T-0007", vec![text("bug"), int(2026)]);
    assert!(proj.list_all(&["--tag", "bug"]).contains("T-0007"));
}

/// 깨진 대여 기록 — 기본 보기와 `--mine` 은 첫 줄 뒤 엔진 오류 한 줄과 종료 코드 1 이다. `--all` 은 기록을 읽지 않는다.
#[test]
fn broken_lease_record_stops_the_session_views() {
    let proj = Proj::new();
    proj.seed("T-0001", vec![text("a")]);
    let records = proj.0.join(".project_manager/.local/worktree-leases.json");
    std::fs::write(&records, "{not json").unwrap();
    for args in [&[][..], &["--mine"][..]] {
        let (rc, out, err) = proj.run(args);
        assert_eq!(rc, 1, "{args:?}: {err}");
        assert_eq!(out, format!("대상 저장소: {} (역할 미상)\n", proj.0.to_string_lossy()));
        assert_eq!(
            err,
            format!(
                "[엔진 오류] 대여 기록: 대여 기록 형식 오류: {}: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)\n",
                records.to_string_lossy()
            ),
            "{args:?}"
        );
    }
    assert!(proj.list_all(&[]).contains("T-0001"));
    // 기록이 없으면 세션 미해소로 계속한다.
    std::fs::remove_file(&records).unwrap();
    let (rc, _, err) = proj.run(&["--mine"]);
    assert_eq!(rc, 0, "{err}");
    assert!(err.contains("(비바인딩 — 세션 미해소"), "{err}");
}
