//! 편지의 번호, 등록 번호, 깨진 기록, 자기 파일만 커밋하기(AT-003).

use crate::session_rig::{work, write, SessionRig, TASK};
use pm_core::exit::PmError;
use pm_core::session_rules::MailKind;
use pm_core::worktree_records::{OpenedBy, SessionRow, Work};
use pm_infra::clock::SystemClock;
use pm_infra::pool_store::{edit_records, read_records, Records};
use pm_infra::session_commit::{commit_content, content_of, remove_files, slot_changes, split_changes, CommitOutcome, SlotChange};
use pm_infra::session_store::{fork_name, give_back, mail, mails_after, mark_read, move_work, post, NewMail};

fn message(to: u64, text: &str) -> NewMail<'static> {
    NewMail { kind: MailKind::Message, from: None, to, tickets: Vec::new(), rounds: Vec::new(), text: text.into() }
}

/// 슬롯 `code_1` 의 `files` 만 시험할 내용으로 만들고 그대로 커밋한다.
fn commit(rig: &SessionRig, files: &[String], message: &str) -> CommitOutcome {
    rig.with_ctx(|ctx| {
        let content = content_of(ctx, "work/code_1", &rig.slot(), files).unwrap();
        commit_content(ctx, "work/code_1", &rig.slot(), "task/x", files, &content, None, message).unwrap()
    })
}

/// 스레드 여덟이 함께 보내도 번호가 1부터 이어지고 빠진 편지가 없다.
#[test]
fn parallel_posts_number_every_mail_once() {
    let rig = SessionRig::new("post");
    const EACH: usize = 5;
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let home = &rig.home;
            scope.spawn(move || {
                for index in 0..EACH {
                    edit_records(home, |records| post(home, &SystemClock, records, message(2, &format!("{thread}-{index}")))).unwrap();
                }
            });
        }
    });
    let mails = mails_after(&rig.home, 2, 0).unwrap();
    assert_eq!(mails.iter().map(|mail| mail.n).collect::<Vec<_>>(), (1..=8 * EACH as u64).collect::<Vec<_>>());
    let mut texts: Vec<&str> = mails.iter().map(|mail| mail.text.as_str()).collect();
    texts.sort_unstable();
    texts.dedup();
    assert_eq!(texts.len(), 8 * EACH);
    assert_eq!(rig.row("developer").mail_to, 8 * EACH as u64);
    assert_eq!(mail(&rig.home, 7).unwrap().unwrap().text, mails[6].text);
    assert!(mail(&rig.home, 400).unwrap().is_none());
    mark_read(&rig.home, 2, 12).unwrap();
    mark_read(&rig.home, 2, 3).unwrap();
    assert_eq!(rig.row("developer").read_to, 12, "읽은 자리는 뒤로 가지 않는다");
}

/// 편지를 적은 뒤 기록 쓰기가 실패하면 그 줄은 아무도 가리키지 않고, 다음 번호는 그 뒤부터다.
#[test]
fn a_mail_without_its_record_never_shares_a_number() {
    let rig = SessionRig::new("orphan");
    let failed = edit_records(&rig.home, |records| {
        post(&rig.home, &SystemClock, records, message(2, "버려진 줄"))?;
        Err::<(), _>(PmError::Reject("쓰기 실패".into()))
    });
    assert!(failed.is_err());
    assert_eq!(rig.row("developer").mail_to, 0);
    let sent = edit_records(&rig.home, |records| post(&rig.home, &SystemClock, records, message(3, "다음"))).unwrap();
    assert_eq!(sent.n, 2);
}

/// 행을 지워도 등록 번호를 다시 쓰지 않는다. 앞 세션의 표시나 편지가 새 세션의 것이 되지 않는다.
#[test]
fn session_ids_are_never_reused() {
    let rig = SessionRig::new("ids");
    let add = |name: &str| {
        edit_records(&rig.home, |records| {
            records.sessions.retain(|row| row.name != "code-reviewer" && row.name != "qa");
            Ok(records.add_session(SessionRow::new(TASK, name, "claude", OpenedBy::Pm, "t".into())))
        })
        .unwrap()
    };
    assert_eq!((add("qa"), add("qa")), (5, 6));
}

/// Reviewer 는 어느 task 에서 찾아도 한 행이고 Developer 는 task 마다 다르다. 맡긴 task 는 그 리뷰의 슬롯을 빌린 task 라서 이름을 바꾸면 따라간다.
#[test]
fn the_reviewer_belongs_to_the_project() {
    let rig = SessionRig::new("project");
    edit_records(&rig.home, |records| {
        for name in ["pm", "developer"] {
            records.add_session(SessionRow { session: format!("s-billing-{name}"), ..SessionRow::new("billing", name, "claude", OpenedBy::Pm, "t".into()) });
        }
        records.leases[1].session = "billing".into();
        let review = |message: u64, ticket: &str, slot: &str| Work { message, ..work(ticket, "code-reviewer", slot) };
        records.named_mut(TASK, "code-reviewer").unwrap().work = vec![review(1, "T-0001", "work/code_1"), review(2, "T-0003", "work/code_2")];
        Ok(())
    })
    .unwrap();
    let records = rig.records();
    let ids = |name: &str| ["", TASK, "billing", "gone"].map(|task| records.named(task, name).map(|row| row.id));
    assert_eq!(ids("code-reviewer"), [Some(4); 4]);
    assert_eq!((ids("developer"), records.named(TASK, "code-reviewer").unwrap().task.as_str()), ([None, Some(2), Some(6), None], ""));
    let of = |task: &str| records.sessions_of(task).map(|row| row.id).collect::<Vec<_>>();
    assert_eq!((of(TASK), of("billing")), (vec![1, 2, 3, 4], vec![4, 5, 6]));
    let row = records.named("", "code-reviewer").unwrap();
    let shares = |records: &Records| records.by_pm(row).into_iter().map(|(pm, own)| (pm, own.work.iter().filter_map(|work| work.ticket.clone()).collect::<Vec<_>>())).collect::<Vec<_>>();
    assert_eq!(shares(&records), [(1, vec!["T-0001".to_string()]), (5, vec!["T-0003".to_string()])]);
    assert_eq!(row.work.iter().map(|work| records.work_task(row, work)).collect::<Vec<_>>(), [Some(TASK), Some("billing")]);

    let mut renamed = records.clone();
    renamed.leases[1].session = "payment".into();
    renamed.by_id_mut(5).unwrap().task = "payment".into();
    assert_eq!(renamed.work_task(row, &row.work[1]), Some("payment"));
    assert_eq!(shares(&renamed), shares(&records));
    // 슬롯을 돌려주었으면 맡긴 task 를 모른다. 다른 PM 의 것으로 세지 않는다.
    renamed.leases[1].state = "idle".into();
    assert_eq!((renamed.work_task(row, &row.work[1]), shares(&renamed).len()), (None, 1));
}

/// 읽을 수 없는 기록과 편지함은 빈 것으로 보지 않고 파일 이름을 적은 오류다.
#[test]
fn damaged_records_are_errors_with_the_file_name() {
    let rig = SessionRig::new("damaged");
    let whole = std::fs::read_to_string(rig.leases_path()).unwrap();
    for broken in [&whole[..whole.len() / 2], r#"{"sessions": {}}"#, r#"{"sessions": [1]}"#, r#"{"sessions": [{"id": 1}]}"#] {
        std::fs::write(rig.leases_path(), broken).unwrap();
        let error = read_records(&rig.home).unwrap_err().to_string();
        assert!(error.contains("worktree-leases.json"), "{error}");
        assert!(edit_records(&rig.home, |_| Ok(())).is_err());
        assert_eq!(std::fs::read_to_string(rig.leases_path()).unwrap(), broken, "읽지 못한 기록을 고쳐 쓰지 않는다");
    }
    std::fs::write(rig.leases_path(), &whole).unwrap();
    write(&rig.home.local_dir.join("mail.jsonl"), "{\"n\": 1\n");
    let error = mails_after(&rig.home, 2, 0).unwrap_err();
    assert!(matches!(&error, PmError::Engine(error) if error.detail.contains("mail.jsonl")), "{error:?}");
}

/// 자기 파일만 커밋한다. 남이 고치던 변경, 남이 index 에 올린 것, 새 파일은 그대로다. 지운 파일과 이상한 이름의 파일도 커밋된다.
#[test]
fn commit_takes_only_the_given_files() {
    let rig = SessionRig::new("commit");
    let tree = rig.slot();
    write(&tree.join("a.txt"), "내 것\n");
    write(&tree.join("새 [파일].txt"), "내 새 것\n");
    std::fs::remove_file(tree.join("dir/c.txt")).unwrap();
    write(&tree.join("b.txt"), "남의 것\n");
    write(&tree.join("others.txt"), "남의 새 것\n");
    rig.git(&tree, &["add", "b.txt"]);
    write(&tree.join("b.txt"), "남이 더 고침\n");
    let files: Vec<String> = ["a.txt", "dir/c.txt", "새 [파일].txt"].map(String::from).to_vec();
    let made = commit(&rig, &files, "T-0001 #1 내 것");
    let CommitOutcome::Made { sha, patch } = made else { panic!("{made:?}") };
    assert_eq!(rig.git(&tree, &["rev-parse", "HEAD"]).trim(), sha);
    assert_eq!(patch.len(), 40);
    assert_eq!(rig.git(&tree, &["-c", "core.quotepath=false", "show", "--format=%s", "--name-status", "HEAD"]), "T-0001 #1 내 것\n\nM\ta.txt\nD\tdir/c.txt\nA\t새 [파일].txt\n");
    assert_eq!(rig.git(&tree, &["status", "--porcelain"]), "MM b.txt\n?? others.txt\n");
    assert_eq!(rig.git(&tree, &["show", ":b.txt"]), "남의 것\n");
    assert_eq!(std::fs::read_dir(rig.home.local_dir.join("tmp")).unwrap().count(), 0, "임시 폴더를 남기지 않는다");
    // 메시지와 부모가 달라도 변경이 같으면 값이 같다.
    rig.git(&tree, &["commit", "-q", "--amend", "--only", "-m", "다른 말"]);
    let amended = pm_infra::git::RealGit::new(&rig.env).unwrap().patch_id(&tree, "HEAD").unwrap();
    assert_eq!(amended, patch);
}

/// git 이 커밋을 거부하면 index 와 새 파일의 상태가 처음과 같다.
#[test]
fn refused_commit_restores_the_index() {
    let rig = SessionRig::new("refused");
    let tree = rig.slot();
    write(&tree.join("a.txt"), "고침\n");
    write(&tree.join("new.txt"), "새것\n");
    let hook = tree.join(".git/hooks/pre-commit");
    write(&hook, "#!/bin/sh\necho 막음 >&2\nexit 1\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let before = rig.git(&tree, &["status", "--porcelain"]);
    let files = ["a.txt".to_string(), "new.txt".to_string()];
    let outcome = commit(&rig, &files, "x");
    assert!(matches!(&outcome, CommitOutcome::Refused(text) if text.contains("막음")), "{outcome:?}");
    assert_eq!(rig.git(&tree, &["status", "--porcelain"]), before);
}

/// 변경 가르기의 표 — 자기 표시, 남의 표시, 표시 없음, 혼자일 때, `--add` 와 `--leave` 의 잘못.
#[test]
fn changes_are_split_by_their_marks() {
    let changes: Vec<SlotChange> = ["mine", "theirs", "loose"].map(|path| SlotChange { code: " M".into(), path: path.into() }).to_vec();
    let editing = [("mine".to_string(), 2), ("theirs".to_string(), 3), ("reverted".to_string(), 2)];
    let split = |alone, add: &[&str], leave: &[&str]| {
        let owned = |paths: &[&str]| paths.iter().map(|path| path.to_string()).collect::<Vec<_>>();
        split_changes(&changes, &editing, 2, alone, &owned(add), &owned(leave)).map(|split| (split.mine.join(","), split.unmarked.join(",")))
    };
    assert_eq!(split(false, &[], &[]).unwrap(), ("mine".into(), "loose".into()));
    assert_eq!(split(true, &[], &[]).unwrap(), ("mine,loose".into(), String::new()), "혼자 일하면 묻지 않는다");
    assert_eq!(split(false, &["loose"], &[]).unwrap(), ("mine,loose".into(), String::new()));
    assert_eq!(split(false, &[], &["loose"]).unwrap(), ("mine".into(), String::new()));
    assert_eq!(split(true, &[], &["loose"]).unwrap(), ("mine".into(), String::new()));
    assert_eq!(split(false, &["theirs", "none"], &["mine", "gone"]).unwrap_err().len(), 4);
    assert_eq!(split(false, &["loose"], &["loose"]).unwrap_err().len(), 1);
}

/// 추적하는 파일과 자기가 만든 새 파일만 지운다. 하나라도 걸리면 아무것도 지우지 않는다.
#[test]
fn remove_deletes_only_what_git_or_the_session_can_restore() {
    let rig = SessionRig::new("remove");
    rig.change("developer", |row| row.work.push(work("T-0001", "developer", "work/code_1")));
    let tree = rig.slot();
    write(&tree.join("loose.txt"), "누구 것인지 모름\n");
    let remove = |paths: &[&str]| {
        let paths: Vec<_> = paths.iter().map(|path| tree.join(path)).collect();
        rig.with_ctx(|ctx| remove_files(ctx, &rig.row("developer"), &paths)).unwrap()
    };
    let problems = remove(&["a.txt", "loose.txt", "dir", "none.txt", "../code_2/a.txt"]).unwrap_err();
    assert_eq!(problems.len(), 4, "{problems:?}");
    assert!(tree.join("a.txt").exists() && rig.editing().is_empty());
    remove(&["a.txt", "dir/c.txt"]).unwrap();
    assert_eq!(rig.editing(), [("a.txt".to_string(), 2), ("dir/c.txt".to_string(), 2)]);
    let changes = rig.with_ctx(|ctx| slot_changes(ctx.git, &tree)).unwrap();
    assert_eq!(changes.iter().filter(|change| change.code == " D").count(), 2);
    // 남이 고치는 중인 파일은 지우지 않는다.
    write(&tree.join("b.txt"), "남이 고침\n");
    edit_records(&rig.home, |records| {
        records.leases[0].editing.push(("b.txt".into(), 3));
        Ok(())
    })
    .unwrap();
    let problems = remove(&["b.txt"]).unwrap_err();
    assert!(problems[0].contains("developer-order 가 고치는 중이다"), "{problems:?}");
    #[cfg(unix)]
    {
        // 링크는 가리키는 쪽이 아니라 링크를 지운다.
        std::os::unix::fs::symlink("../code_2/a.txt", tree.join("link")).unwrap();
        rig.git(&tree, &["add", "link"]);
        remove(&["link"]).unwrap();
        assert!(std::fs::symlink_metadata(tree.join("link")).is_err() && tree.join("../code_2/a.txt").exists());
    }
}

fn add(records: &mut pm_infra::pool_store::Records, name: &str) -> u64 {
    records.add_session(SessionRow::new(TASK, name, "claude", OpenedBy::Pm, "t".into()))
}

/// 옮긴 일은 그 슬롯에서 앞 세션의 표시만 데려가고, 되돌리면 처음과 같다. 모르는 칸도 남는다.
#[test]
fn moved_work_takes_only_its_own_marks() {
    let rig = SessionRig::new("move");
    edit_records(&rig.home, |records| {
        let [from, to, third] = ["developer", "developer-hard", "developer-order"].map(|name| add(records, name));
        let mut other = records.leases[0].clone();
        other.slot = "work/code_2".into();
        other.editing = vec![("a.txt".into(), from)];
        records.leases.push(other);
        records.leases[0].editing = vec![("a.txt".into(), from), ("b.txt".into(), third), ("dir/c.txt".into(), from)];
        let mut moving = work("T-0001", "developer", "work/code_1");
        moving.extra = vec![("x".into(), pm_pycompat::pyjson::JValue::Int(1))];
        records.by_id_mut(from).unwrap().work = vec![work("T-0002", "developer", "work/code_2"), moving.clone()];
        let before = (records.sessions.clone(), records.leases.clone());

        for (ticket, target) in [("T-0009", to), ("T-0001", 99)] {
            assert!(move_work(records, from, target, ticket).is_err());
            assert_eq!((&records.sessions, &records.leases), (&before.0, &before.1), "{ticket}");
        }
        let moved = move_work(records, from, to, "T-0001").unwrap();
        assert_eq!((moved.from, moved.files.as_slice()), (from, ["a.txt".to_string(), "dir/c.txt".to_string()].as_slice()));
        assert_eq!(records.by_id(to).unwrap().work, [moving]);
        assert_eq!(records.leases[0].editing, [("a.txt".to_string(), to), ("b.txt".to_string(), third), ("dir/c.txt".to_string(), to)]);
        assert_eq!(records.leases.last().unwrap().editing, [("a.txt".to_string(), from)]);
        give_back(records, to, moved.clone());
        assert_eq!((&records.sessions, &records.leases), (&before.0, &before.1));

        // 앞 세션이 그 사이 없어졌으면 일과 표시를 지운다.
        let moved = move_work(records, from, to, "T-0001").unwrap();
        records.sessions.retain(|row| row.id != from);
        give_back(records, to, moved);
        assert!(records.by_id(to).unwrap().work.is_empty());
        assert_eq!(records.leases[0].editing, [("b.txt".to_string(), third)]);
        Ok(())
    })
    .unwrap();
}

#[test]
fn work_does_not_move_when_the_slot_holds_two() {
    let rig = SessionRig::new("move-two");
    edit_records(&rig.home, |records| {
        let [from, to] = ["developer", "developer-hard"].map(|name| add(records, name));
        records.leases[0].editing = vec![("a.txt".into(), from)];
        records.by_id_mut(from).unwrap().work = ["T-0001", "T-0002"].map(|id| work(id, "developer", "work/code_1")).to_vec();
        let before = (records.sessions.clone(), records.leases.clone());
        assert!(move_work(records, from, to, "T-0001").unwrap_err().contains("하나가 아니다"));
        assert_eq!((&records.sessions, &records.leases), (&before.0, &before.1));
        Ok(())
    })
    .unwrap();
}

/// 함께 나눠도 이름이 겹치지 않는다. 비운 번호는 다시 쓴다.
#[test]
fn parallel_forks_get_their_own_names() {
    let rig = SessionRig::new("fork-name");
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                edit_records(&rig.home, |records| {
                    let name = fork_name(records, TASK, "developer");
                    Ok(add(records, &name))
                })
                .unwrap()
            });
        }
    });
    let mut names: Vec<String> = rig.records().sessions.into_iter().map(|row| row.name).filter(|name| name.contains('#')).collect();
    names.sort();
    assert_eq!(names, (2..10).map(|number| format!("developer#{number}")).collect::<Vec<_>>());
    edit_records(&rig.home, |records| {
        records.sessions.retain(|row| row.name != "developer#4");
        assert_eq!(fork_name(records, TASK, "developer"), "developer#4");
        assert_eq!(fork_name(records, "other", "developer"), "developer#2");
        Ok(())
    })
    .unwrap();
}

/// 마지막 일을 넘기면 PM 홈 문서의 표시도 새 세션으로 가고 되돌리면 돌아온다. 일이 남아 있으면 표시는 그대로다.
#[test]
fn document_marks_follow_the_last_work() {
    let rig = SessionRig::new("move-docs");
    edit_records(&rig.home, |records| {
        let [from, to] = ["developer", "developer-hard"].map(|name| add(records, name));
        let marks = |id| vec![("wiki/a.md".to_string(), id), ("wiki/b.md".to_string(), 1)];
        records.home_editing = marks(from);
        records.by_id_mut(from).unwrap().work = vec![work("T-0001", "developer", "work/code_1"), work("T-0002", "developer", "work/code_2")];
        move_work(records, from, to, "T-0001").unwrap();
        assert_eq!(records.home_editing, marks(from), "앞 세션에 다른 일이 남아 있다");
        let moved = move_work(records, from, to, "T-0002").unwrap();
        assert_eq!(records.home_editing, marks(to));
        give_back(records, to, moved);
        assert_eq!(records.home_editing, marks(from));
        Ok(())
    })
    .unwrap();
}
