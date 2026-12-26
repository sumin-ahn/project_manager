//! `pm config task …` — task 만들기·종료·닫기·되살리기·접두·브랜치와 할 일 (Python `cli/config_tasks.py`).
//!
//! 거절 글은 Python CLI 의 `except` 순서대로 고르고, Python CLI 가 잡지 않던 거절은 엔진 오류(`uncaught`)다. task 종료의 사용자는
//! `user_name` 으로 푼다(local.conf 를 읽지 못하면 엔진 오류, Python 판은 git 이메일로 계속한다, R3-06 설계 D11). `task close`·
//! `task todo list` 는 Python 판처럼 이름을 검사하지 않고 기록에서 찾기만 한다(Python 의 `InvalidTaskName` 갈래는 닿지 않는다, C4).

use crate::config_cmd::{refuse, uncaught, unhandled};
use crate::config_slots::LEFT_CHANGES;
use crate::config_slots::render_task_slots;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::platform::Os;
use pm_core::task_rules::validate_task_name;
use pm_core::ticket_rules::validate_prefix;
use pm_core::worktree_records::{short_sha, Task};
use pm_infra::areas_store::registered_repo_names;
use pm_infra::ctx::Ctx;
use pm_infra::fs::board_lock;
use pm_infra::lease_store::{runtime_skill_entry, user_name};
use pm_infra::paths::{display, normalize_slot, SlotValueError};
use pm_infra::pool_store::{find_task, read_records};
use pm_infra::prefix_registry::{require_prefix_user_ack, revalidate_prefix_user_ack};
use pm_infra::task_lifecycle::{
    add_task_todo, close_task_session, close_task_todo, create_task, end_task, reopen_task, set_task_prefix,
};
use pm_infra::task_store::{format_todo_line, read_task_todos};
use pm_infra::worktree_pool::{SlotOpError, SlotRefusal};
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::{py_str_value, JValue};

/// `_TASK_PREFIX_NONE_LITERAL` — 접두 해제 낱말(대소문자 무관).
pub(crate) const TASK_PREFIX_NONE_LITERAL: &str = "none";
/// 새 task 진입 스킬.
const BOOTSTRAP_SKILL: &str = "pm-bootstrap";
/// 접두 승인 확인의 표면 이름.
const TASK_PREFIX_SURFACE: &str = "pm config task prefix";

fn bootstrap(ctx: &Ctx) -> String {
    runtime_skill_entry(ctx.env, BOOTSTRAP_SKILL)
}

fn registered(ctx: &Ctx) -> Result<Vec<String>, PmError> {
    Ok(registered_repo_names(&ctx.home)?.into_iter().collect())
}

/// `task new <task>` — task 정체성만 만든다(닫힘, 슬롯 0).
pub(crate) fn task_new(ctx: &Ctx, name: &str) -> Result<Exit, PmError> {
    let registered = registered(ctx)?;
    let quoted = py_repr_str(name);
    let task = match create_task(ctx, name, &registered) {
        Ok(task) => task,
        Err(SlotOpError::Refused(SlotRefusal::InvalidTaskName(error))) => {
            return Ok(refuse(
                ctx,
                &format!(
                    "부적합 task 명 {quoted} — {}. task 이름은 안전한 단일 이름이어야 하고 슬롯 예약패턴(`<repo>_<N>`)은 쓸 수 없다.",
                    error.reason
                ),
            ))
        }
        Err(SlotOpError::Refused(SlotRefusal::TaskArchived(archived))) => {
            refuse(ctx, &archived.to_string());
            ctx.out.err_line(&format!("  → `pm config task reopen {name}` (복수 후보면 `--archive <basename>` 추가) 로 같은 정체성을 복원하라."));
            return Ok(Exit::Rejected);
        }
        Err(error) => return Err(unhandled(error)),
    };
    let entry = bootstrap(ctx);
    if task.is_none() {
        return Ok(refuse(
            ctx,
            &format!("task {quoted} 이(가) 이미 있다 — `task new` 는 정체성을 새로 만들 뿐 재개하지 않는다. 재개는 `{entry} --task {name}` 다."),
        ));
    }
    ctx.out.line(&format!("✓ task 생성: {quoted} (닫힘 · 슬롯 0) — 정체성만 만들었다(세션 묶기 없음)."));
    ctx.out.line(&format!("  다음 진입: `{entry} --task {name}` (이 정체성을 재개로 이어받는다)."));
    ctx.out.line(&format!("  슬롯 대여: `pm config alloc <repo> --task {name}` · prefix 지정: `pm config task prefix {name} <p>`."));
    ctx.out.line(&format!("  이름을 바꾸려면 `pm config task rename {name} <새 이름>`"));
    Ok(Exit::Success)
}

/// `task branch <task> <슬롯> <브랜치> --from <부모>` — 슬롯에 새 브랜치를 만들고 부모를 기록한다.
pub(crate) fn task_branch(ctx: &Ctx, name: &str, slot: &str, branch: &str, parent: &str) -> Result<Exit, PmError> {
    let slot = match normalize_slot(&ctx.home, slot) {
        Ok(slot) => slot,
        Err(SlotValueError::Refused(refused)) => return Ok(refuse(ctx, &refused.to_string())),
        Err(SlotValueError::Engine(error)) => return Err(error.into()),
    };
    let result = match pm_infra::branch_checkout::create_task_branch(ctx, &slot, branch, parent, name) {
        Ok(result) => result,
        Err(SlotOpError::Refused(refusal @ (SlotRefusal::TaskBranchRefused(_) | SlotRefusal::ReadonlySlotMutation(_)))) => {
            return Ok(refuse(ctx, &refusal.to_string()))
        }
        Err(SlotOpError::Refused(refusal)) => return Err(uncaught(refusal)),
        Err(SlotOpError::Pm(error)) => return Err(error),
    };
    ctx.out.line(&format!(
        "✓ 슬롯 {slot} 에 새 브랜치 `{}` 를 만들었다 — 부모 `{parent}` @ {} 에서 갈라짐(부모 기록 완료).",
        result.branch,
        short_sha(result.head.as_deref())
    ));
    Ok(Exit::Success)
}

/// `task close <task>` — 종료 기록 없이 열린 채 남은 task 세션 기록을 닫는다(기록만).
pub(crate) fn task_close(ctx: &Ctx, name: &str) -> Result<Exit, PmError> {
    let quoted = py_repr_str(name);
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    if !records.tasks.iter().any(|task| task.name == name) {
        return Ok(refuse(ctx, &format!("등록 task 가 아니다 — {quoted}.")));
    }
    if !records.task_open(name) {
        ctx.out.line(&format!("  task {quoted} 은 이미 닫혀 있다 — 바꿀 기록 없음(무해)."));
        return Ok(Exit::Success);
    }
    close_task_session(ctx, name).map_err(unhandled)?;
    ctx.out.line(&format!("✓ task {quoted} 세션 기록을 닫았다 (열림 → 닫힘) — 복원 없음(기록만)."));
    ctx.out.line(&format!("  이어서 진입하려면: `{} --task {name}`.", bootstrap(ctx)));
    Ok(Exit::Success)
}

/// 행 칸의 글(`row['id']` 등, 검사한 행).
fn cell(row: &JValue, key: &str) -> String {
    py_str_value(row.get(key))
}

/// `task end <task>` — claimed 소진 확인 → dirty 확인 → 일괄 반납과 보관 이동.
pub(crate) fn task_end(ctx: &Ctx, name: &str) -> Result<Exit, PmError> {
    let quoted = py_repr_str(name);
    if let Err(error) = validate_task_name(name, &[], Os::CURRENT) {
        return Ok(refuse(ctx, &format!("부적합 task 명 {quoted} — {}. task 이름은 안전한 단일 이름이어야 한다.", error.reason)));
    }
    let prefix = find_task(&ctx.home, name)?.and_then(|task| task.prefix);
    let user = user_name(&ctx.home, ctx.git, None)?;
    let scan = pm_infra::ticket_access::scan_task_tickets(&ctx.home, ctx.out, user.as_deref(), name, prefix.as_deref())?;
    if !scan.claimed.is_empty() {
        ctx.out.err_line(&format!("[중단] task {quoted} 명의로 claimed 인 티켓이 남아있다 — 종료 거부(소진 통과 조건):"));
        for row in &scan.claimed {
            ctx.out.err_line(&format!("  - {} [{}] {}", cell(row, "id"), cell(row, "status"), cell(row, "title")));
        }
        ctx.out.err_line(
            "  해소: 각 티켓을 `board complete`(완료) 또는 `board unclaim`(claimed→open) 처리 후 재시도하라. task end 는 자동 unclaim/complete 하지 않는다(완료/보류는 사용자 판단).",
        );
        return Ok(Exit::Rejected);
    }
    let result = match end_task(ctx, name) {
        Ok(result) => result,
        Err(SlotOpError::Refused(SlotRefusal::TaskEndRefused(refused))) => {
            return Ok(refuse(
                ctx,
                &format!(
                    "task {quoted} 종료 거부 — {}. task end 는 종료 기록(핸드오프 또는 `task close`) 뒤에만 허용된다.",
                    refused.reason
                ),
            ))
        }
        Err(error) => return Err(unhandled(error)),
    };
    if result.refused() {
        ctx.out.err_line(&format!("[중단] task {quoted} 보유 작업공간에 dirty(미커밋 변경)가 있다 — 종료 거부:"));
        for slot in &result.dirty {
            ctx.out.err_line(&format!("  - {slot}"));
        }
        ctx.out.err_line(&format!("  {LEFT_CHANGES} 그 뒤 다시 부른다."));
        return Ok(Exit::Rejected);
    }
    if result.released.is_empty() {
        ctx.out.line(&format!("✓ task {quoted} 보유 슬롯 없음(반납 대상 0)."));
    } else {
        ctx.out.line(&format!(
            "✓ task {quoted} 보유 슬롯 {}개 idle 반납(worktree 유지·풀 재사용): {}",
            result.released.len(),
            result.released.join(", ")
        ));
    }
    match (&result.moved_from, &result.moved_to) {
        (Some(from), Some(to)) => {
            ctx.out.line(&format!("✓ 서술 폴더 아카이브 이동(삭제 아님·PM 홈): {} → {}", display(from), display(to)))
        }
        _ => ctx.out.line(&format!("  서술 폴더 없음(.local/tasks/{name}/ 부재) — 슬롯 대여 기록의 task 행만 제거.")),
    }
    if !scan.prefix_open.is_empty() {
        let shown = prefix.as_deref().map_or_else(|| "None".to_string(), py_repr_str);
        ctx.out.line(&format!("ℹ task 지정 prefix {shown} 의 open 티켓(정보·경계 아님·차단 안 함):"));
        for row in &scan.prefix_open {
            ctx.out.line(&format!("  - {} {}", cell(row, "id"), cell(row, "title")));
        }
    }
    ctx.out.line(&format!("✓ task {quoted} 종료 완료 — 이름 재사용 안전(폴더를 보관으로 옮김·PM 홈)."));
    render_task_slots(ctx, name)?;
    Ok(Exit::Success)
}

/// `task reopen <task> [--archive <basename>]` — 종료 task 정체성을 되살린다.
pub(crate) fn task_reopen(ctx: &Ctx, name: &str, archive: Option<&str>) -> Result<Exit, PmError> {
    let quoted = py_repr_str(name);
    let result = match reopen_task(ctx, name, archive) {
        Ok(result) => result,
        Err(SlotOpError::Refused(SlotRefusal::InvalidTaskName(error))) => {
            return Ok(refuse(ctx, &format!("부적합 task 명 {quoted} — {}.", error.reason)))
        }
        Err(SlotOpError::Refused(SlotRefusal::TaskReopenRefused(refused))) => {
            refuse(ctx, &refused.to_string());
            if !refused.archives.is_empty() {
                let names: Vec<String> =
                    refused.archives.iter().map(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
                ctx.out.err_line(&format!("  archive 후보: {}", names.join(", ")));
            }
            return Ok(Exit::Rejected);
        }
        Err(error) => return Err(unhandled(error)),
    };
    ctx.out.line(&format!("✓ task {quoted} 동일 정체성 복원: {} → {}", display(&result.moved_from), display(&result.moved_to)));
    ctx.out.line(&format!("  슬롯 대여 기록 재등록: prefix=None(reset) · 닫힘(종료 기록 상태) · started={}", result.task.started));
    ctx.out.line(&format!("  다음 진입: `{} --task {name}`", bootstrap(ctx)));
    Ok(Exit::Success)
}

/// `_todo_missing_task(name)` — 할 일 대상 task 가 기록에 없을 때(세 명령 공용).
fn todo_missing_task(ctx: &Ctx, name: &str) -> Exit {
    refuse(
        ctx,
        &format!(
            "task {} 이(가) 슬롯 대여 기록에 없다 — todo 는 기존 task 레코드에 달린다. 먼저 `pm config task new {name}`(정체성만) 또는 `{} --task {name}`(생성+진입) 로 task 를 만들어라.",
            py_repr_str(name),
            bootstrap(ctx)
        ),
    )
}

/// `_print_open_todos(name, todos)` — 열린 할 일 목록(세 명령 공용).
fn print_open_todos(ctx: &Ctx, name: &str, todos: &[JValue]) {
    ctx.out.line(&format!("task {name} 열린 todo {}건:", todos.len()));
    let now = ctx.clock.now();
    for todo in todos {
        ctx.out.line(&format!("  {}", format_todo_line(todo, now)));
    }
}

/// 할 일 명령의 이름 거절(`[중단] 부적합 task 명 {repr} — {사유}.`).
fn invalid_name(ctx: &Ctx, name: &str, reason: &str) -> Exit {
    refuse(ctx, &format!("부적합 task 명 {} — {reason}.", py_repr_str(name)))
}

/// `task todo add <task> <내용>` — 열린 할 일을 하나 더한다.
pub(crate) fn todo_add(ctx: &Ctx, name: &str, text: &str) -> Result<Exit, PmError> {
    let updated = match add_task_todo(ctx, name, text) {
        Ok(updated) => updated,
        Err(SlotOpError::Refused(SlotRefusal::InvalidTaskName(error))) => return Ok(invalid_name(ctx, name, &error.reason)),
        Err(SlotOpError::Refused(refusal @ SlotRefusal::Value(_))) => return Ok(refuse(ctx, &refusal.to_string())),
        Err(error) => return Err(unhandled(error)),
    };
    let Some(updated) = updated else { return Ok(todo_missing_task(ctx, name)) };
    print_open_todos(ctx, name, &updated);
    Ok(Exit::Success)
}

/// `task todo list <task>` — 열린 할 일을 ID·등록일·묵은 일수와 함께 본다.
pub(crate) fn todo_list(ctx: &Ctx, name: &str) -> Result<Exit, PmError> {
    let Some(Task { name, .. }) = find_task(&ctx.home, name)? else { return Ok(todo_missing_task(ctx, name)) };
    let todos = read_task_todos(&ctx.home, &name)?;
    if todos.is_empty() {
        ctx.out.line(&format!("task {name} 열린 todo 없음 — `pm config task todo add {name} <내용>`"));
        return Ok(Exit::Success);
    }
    print_open_todos(ctx, &name, &todos);
    Ok(Exit::Success)
}

/// `task todo done <task> <ID>` — 열린 할 일 하나를 끝낸다(목록에서 지운다).
pub(crate) fn todo_done(ctx: &Ctx, name: &str, todo_id: i64) -> Result<Exit, PmError> {
    let result = match close_task_todo(ctx, name, todo_id) {
        Ok(result) => result,
        Err(SlotOpError::Refused(SlotRefusal::InvalidTaskName(error))) => return Ok(invalid_name(ctx, name, &error.reason)),
        Err(SlotOpError::Refused(refusal @ SlotRefusal::NoTodo(_))) => return Ok(refuse(ctx, &refusal.to_string())),
        Err(error) => return Err(unhandled(error)),
    };
    let Some((updated, removed)) = result else { return Ok(todo_missing_task(ctx, name)) };
    let text = removed.get("text").map(|value| py_str_value(Some(value))).unwrap_or_default();
    ctx.out.line(&format!("완료: {}", py_strip(&text)));
    if updated.is_empty() {
        ctx.out.line(&format!("task {name} 열린 todo 없음 — 이 상태에서는 파일 수정에 경고가 붙는다."));
        return Ok(Exit::Success);
    }
    print_open_todos(ctx, name, &updated);
    Ok(Exit::Success)
}

/// 잠금 안 쓰기의 결과.
#[derive(Debug)]
pub(crate) enum PrefixWrite {
    Written(Task),
    NoTask,
}

/// 잠금 안 단계(부르는 쪽이 board 잠금을 쥔다) — 출처를 새로 읽어 다시 확인한 정본(`precheck` 와 같아야 한다)으로 task 행을 쓴다.
/// 다시 확인이 거절하면 쓰지 않고 그 거절(`PmError::Reject`)을 돌려준다.
pub(crate) fn task_prefix_locked(
    ctx: &Ctx,
    name: &str,
    value: &str,
    user_ack: Option<&str>,
    precheck: &str,
) -> Result<PrefixWrite, PmError> {
    let fresh = revalidate_prefix_user_ack(&ctx.home, ctx.out, value, user_ack, precheck, TASK_PREFIX_SURFACE)?;
    Ok(match set_task_prefix(ctx, name, Some(&fresh)).map_err(unhandled)? {
        Some(task) => PrefixWrite::Written(task),
        None => PrefixWrite::NoTask,
    })
}

/// `task prefix <task> <p|none>` — task 의 티켓 접두를 정하거나 바꾸거나(`<p>`) 지운다(`none`).
pub(crate) fn task_prefix(ctx: &Ctx, name: &str, value: &str, user_ack: Option<&str>) -> Result<Exit, PmError> {
    let quoted = py_repr_str(name);
    let registered = registered(ctx)?;
    if let Err(error) = validate_task_name(name, &registered, Os::CURRENT) {
        return Ok(refuse(ctx, &format!("부적합 task 명 {quoted} — {}. task 이름은 안전한 단일 이름이어야 한다.", error.reason)));
    }
    let written = if value.to_lowercase() == TASK_PREFIX_NONE_LITERAL {
        set_task_prefix(ctx, name, None).map_err(unhandled)?.map(|task| (task, None))
    } else {
        if let Some(reason) = validate_prefix(value) {
            return Ok(refuse(ctx, &reason));
        }
        let precheck = require_prefix_user_ack(&ctx.home, ctx.out, value, user_ack, TASK_PREFIX_SURFACE)?;
        // 잠금 순서: board 잠금 → 대여 기록 잠금(`set_task_prefix` 안).
        match board_lock(&ctx.home, || task_prefix_locked(ctx, name, value, user_ack, &precheck))? {
            PrefixWrite::Written(task) => {
                let prefix = task.prefix.clone();
                Some((task, prefix))
            }
            PrefixWrite::NoTask => None,
        }
    };
    let Some((_, prefix)) = written else {
        return Ok(refuse(
            ctx,
            &format!(
                "task {quoted} 이(가) 아직 없다 — prefix 설정은 기존 task 레코드를 갱신할 뿐 정체성을 생성하지 않는다. 먼저 `pm config task new {name}`(정체성만) 또는 `{} --task {name}`(생성+진입) 로 task 를 만든 뒤 다시 설정하라.",
                bootstrap(ctx)
            ),
        ));
    };
    match prefix {
        None => ctx.out.line(&format!(
            "✓ task {quoted} prefix 해제 — 이후 `pm board new --task {name}` 은 무prefix(T-NNNN)로 발행 (명시 `--prefix` 는 여전히 1회 오버라이드)."
        )),
        Some(prefix) => ctx.out.line(&format!(
            "✓ task {quoted} prefix = {} — 이후 `pm board new --task {name}` 이 이 prefix 를 자동으로 단다(명시 `--prefix` 가 이김 3단 해소). 분류 라벨이지 경계 아님(claim 강제 없음).",
            py_repr_str(&prefix)
        )),
    }
    Ok(Exit::Success)
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_config_task_new.py`·`test_pm_config_task_todo.py`·`test_pm_config_task_close.py` 와 `test_pm_config_facade.py` 의
    //! task 명령 시험 옮김. Python 은 엔진 함수를 대역으로 바꿔 넘긴 값을 보지만, 여기서는 임시 홈의 실제 기록·실제 git(로컬 원본, 등록한
    //! bare, 슬롯)으로 결과(종료 코드, 출력, 대여 기록, 보관 폴더)를 본다. 시계는 2026-12-10T00:00:00Z 고정이다.
    use super::*;
    use crate::config_cli::WorktreeAddArgs;
    use crate::config_slots::{alloc, worktree_add};
    use crate::test_git::TestHome;
    use pm_infra::git::RealGit;

    const LEASES: &str = ".project_manager/.local/worktree-leases.json";
    const AREAS: &str = ".project_manager/board/areas.md";

    /// (종료 코드 또는 엔진 오류 줄, 표준 출력, 표준 오류).
    fn run(home: &TestHome, body: impl FnOnce(&Ctx) -> Result<Exit, PmError>) -> (String, String, String) {
        let real = RealGit::new(&home.env).unwrap();
        let result = body(&home.ctx(&real));
        let code = match result {
            Ok(exit) => exit.code().to_string(),
            Err(PmError::Engine(error)) => error.lines().join("\n"),
            Err(PmError::Reject(text)) => format!("거절: {text}"),
        };
        let (out, err) = home.take();
        (code, out, err)
    }

    fn exists(home: &TestHome, relative: &str) -> bool {
        home.path(relative).exists()
    }

    /// task 대여 슬롯 하나(`work/code_1`): 저장소 등록, 슬롯 만들기, task 만들기, 대여.
    fn leased_slot(home: &TestHome, task: &str) {
        home.registered("code");
        home.task(task);
        let args = WorktreeAddArgs { repo: "code".into(), readonly: false, task: None, user_ack: Some("code".into()), folders: None, branch: None };
        assert_eq!(run(home, |ctx| worktree_add(ctx, &args)).0, "0");
        assert_eq!(run(home, |ctx| alloc(ctx, "code", task, None, None)).0, "0");
    }

    fn tasks_json(home: &TestHome) -> JValue {
        pm_pycompat::pyjson::loads(&home.read(LEASES)).unwrap().get("tasks").cloned().unwrap()
    }

    /// `test_task_new_writes_unoccupied_record_row`, `test_task_new_real_cli_creates_identity_and_refuses_rerun`(첫 실행
    /// 몫) — 닫힌 기록 행(세션 빈 글, 접두 null, 시작 시각), task 폴더, 대여 0, 안내 셋.
    #[test]
    fn task_new_writes_a_closed_identity() {
        let home = TestHome::new();
        home.task("seed");
        std::fs::remove_file(home.path(LEASES)).unwrap();
        let (code, out, err) = run(&home, |ctx| task_new(ctx, "job"));
        assert_eq!((code.as_str(), err.as_str()), ("0", ""));
        assert_eq!(
            out,
            "✓ task 생성: 'job' (닫힘 · 슬롯 0) — 정체성만 만들었다(세션 묶기 없음).\n  다음 진입: `/pm-bootstrap --task job` (이 정체성을 재개로 \
             이어받는다).\n  슬롯 대여: `pm config alloc <repo> --task job` · prefix 지정: `pm config task prefix job <p>`.\n  이름을 바꾸려면 `pm config task rename job <새 이름>`\n"
        );
        assert_eq!(
            pm_pycompat::pyjson::dumps(&tasks_json(&home), pm_pycompat::pyjson::JsonLayout::OneLine),
            r#"[{"name": "job", "prefix": null, "started": "2026-12-10T00:00:00+00:00"}]"#
        );
        assert!(home.path(".project_manager/.local/tasks/job").is_dir());
        assert!(pm_infra::pool_store::list_leases(&home.home).unwrap().is_empty());
    }

    /// `test_task_new_duplicate_name_refused_without_record_change`, `test_task_new_real_cli_creates_identity_and_refuses_rerun`(둘째
    /// 실행 몫) — 같은 이름은 1 과 재개 안내, 기록 바이트 그대로.
    #[test]
    fn task_new_refuses_an_existing_name() {
        let home = TestHome::new();
        home.task("job");
        let before = home.read(LEASES);
        let (code, out, err) = run(&home, |ctx| task_new(ctx, "job"));
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert_eq!(
            err,
            "[중단] task 'job' 이(가) 이미 있다 — `task new` 는 정체성을 새로 만들 뿐 재개하지 않는다. 재개는 `/pm-bootstrap --task job` 다.\n"
        );
        assert_eq!(home.read(LEASES), before);
    }

    /// `test_task_new_archived_name_refused_with_reopen_hint` — 같은 이름의 보관 폴더가 있으면 1, 보관 사유와 `task reopen` 안내, 기록·
    /// 서술 폴더 없음, 보관 내용 그대로.
    #[test]
    fn task_new_refuses_an_archived_name() {
        let home = TestHome::new();
        home.write(".project_manager/.local/tasks/_ended/job-20260901/note.md", "old-state");
        let (code, _, err) = run(&home, |ctx| task_new(ctx, "job"));
        assert_eq!(code, "1");
        assert!(err.contains("종료 archive로 보관됨"), "{err}");
        assert!(err.ends_with("  → `pm config task reopen job` (복수 후보면 `--archive <basename>` 추가) 로 같은 정체성을 복원하라.\n"), "{err}");
        assert!(!exists(&home, LEASES) && !exists(&home, ".project_manager/.local/tasks/job"));
        assert_eq!(home.read(".project_manager/.local/tasks/_ended/job-20260901/note.md"), "old-state");
    }

    /// `test_task_new_unsafe_name_refused_before_any_write`(4펼침), `test_task_new_reserved_slot_pattern_refused_via_registered_repos` —
    /// 부적합 이름과 등록 저장소의 슬롯 예약 꼴은 쓰기 전에 1.
    #[test]
    fn task_new_refuses_unsafe_and_reserved_names() {
        let home = TestHome::new();
        home.registered("app");
        for bad in ["../evil", "a/b", ".hidden", "", "app_2"] {
            let (code, out, err) = run(&home, |ctx| task_new(ctx, bad));
            assert_eq!((code.as_str(), out.as_str()), ("1", ""), "{bad}");
            assert!(err.starts_with(&format!("[중단] 부적합 task 명 {} — ", py_repr_str(bad))), "{bad}: {err}");
            assert!(err.ends_with("task 이름은 안전한 단일 이름이어야 하고 슬롯 예약패턴(`<repo>_<N>`)은 쓸 수 없다.\n"), "{err}");
        }
        assert!(!exists(&home, LEASES) && !exists(&home, ".project_manager/.local/tasks"));
    }

    /// `test_task_new_propagates_areas_read_failure_and_writes_no_records`(바꿔 옮김) — UTF-8 이 아닌 등록부는 엔진 오류이고 기록이 없다.
    #[test]
    fn task_new_areas_read_failure_is_an_engine_error() {
        let home = TestHome::new();
        std::fs::write(home.path(AREAS), b"| repo |\n|---|\n| \xff |\n").unwrap();
        let (code, out, _) = run(&home, |ctx| task_new(ctx, "job"));
        assert!(code.starts_with("[엔진 오류] UTF-8 오류: "), "{code}");
        assert_eq!(out, "");
        assert!(!exists(&home, LEASES));
    }

    /// `test_todo_add_invalid_task_name_is_rc1`, `test_todo_add_missing_task_is_rc1_without_creating`, `test_todo_done_missing_task_is_rc1`,
    /// `test_todo_list_missing_task_is_rc1` — 할 일 세 명령의 이름 거절과 없는 task 거절(만들지 않는다).
    #[test]
    fn todo_commands_refuse_bad_and_missing_tasks() {
        let home = TestHome::new();
        let (code, _, err) = run(&home, |ctx| todo_add(ctx, "../x", "일"));
        assert_eq!(code, "1");
        assert!(err.starts_with("[중단] 부적합 task 명 '../x' — "), "{err}");
        let missing = "[중단] task 'ghost' 이(가) 슬롯 대여 기록에 없다 — todo 는 기존 task 레코드에 달린다. 먼저 `pm config task new ghost`(정체성만) \
                       또는 `/pm-bootstrap --task ghost`(생성+진입) 로 task 를 만들어라.\n";
        for result in [run(&home, |ctx| todo_add(ctx, "ghost", "일")), run(&home, |ctx| todo_done(ctx, "ghost", 1)), run(&home, |ctx| todo_list(ctx, "ghost"))] {
            assert_eq!(result, ("1".into(), String::new(), missing.into()));
        }
        assert!(!exists(&home, ".project_manager/.local/tasks/ghost"));
    }

    /// 할 일 한 바퀴: 빈 목록 안내, 두 개 더하기(등록일·0일째), 빈 글 거절, 없는 ID 거절, 끝내기와 남은 목록, 마지막 끝내기 안내.
    #[test]
    fn todo_round_trip() {
        let home = TestHome::new();
        home.task("t1");
        assert_eq!(run(&home, |ctx| todo_list(ctx, "t1")).1, "task t1 열린 todo 없음 — `pm config task todo add t1 <내용>`\n");
        run(&home, |ctx| todo_add(ctx, "t1", "할 일 하나"));
        let (code, out, _) = run(&home, |ctx| todo_add(ctx, "t1", "둘째 일"));
        assert_eq!(code, "0");
        assert_eq!(out, "task t1 열린 todo 2건:\n  #1 할 일 하나 (등록 2026-12-10 · 0일째)\n  #2 둘째 일 (등록 2026-12-10 · 0일째)\n");
        let (code, _, err) = run(&home, |ctx| todo_add(ctx, "t1", "  "));
        assert_eq!(code, "1");
        assert!(err.starts_with("[중단] "), "{err}");
        let (code, _, err) = run(&home, |ctx| todo_done(ctx, "t1", 99));
        assert_eq!(code, "1");
        assert!(err.starts_with("[중단] ") && err.contains("99"), "{err}");
        assert_eq!(run(&home, |ctx| todo_done(ctx, "t1", 1)).1, "완료: 할 일 하나\ntask t1 열린 todo 1건:\n  #2 둘째 일 (등록 2026-12-10 · 0일째)\n");
        assert_eq!(run(&home, |ctx| todo_done(ctx, "t1", 2)).1, "완료: 둘째 일\ntask t1 열린 todo 없음 — 이 상태에서는 파일 수정에 경고가 붙는다.\n");
    }

    /// `test_closing_a_closed_record_is_harmless`, `test_closing_an_unknown_task_is_refused` — 닫힌 기록은 0 과 무해 안내, 없는 task 는 1.
    /// 열린 기록은 닫고 재진입 안내.
    #[test]
    fn task_close_branches() {
        let home = TestHome::new();
        home.task("t1");
        assert_eq!(run(&home, |ctx| task_close(ctx, "t1")), ("0".into(), "  task 't1' 은 이미 닫혀 있다 — 바꿀 기록 없음(무해).\n".into(), String::new()));
        assert_eq!(run(&home, |ctx| task_close(ctx, "nope")), ("1".into(), String::new(), "[중단] 등록 task 가 아니다 — 'nope'.\n".into()));
        let opened = |home: &TestHome| pm_infra::pool_store::read_records(&home.home).unwrap().task_open("t1");
        pm_infra::pool_store::edit_records(&home.home, |records| {
            let row = pm_core::worktree_records::SessionRow::new("t1", "pm", "claude", pm_core::worktree_records::OpenedBy::User, "t".into());
            records.add_session(row);
            records.named_mut("t1", "pm").unwrap().session = "sess-1".into();
            Ok(())
        })
        .unwrap();
        assert!(opened(&home));
        let (code, out, _) = run(&home, |ctx| task_close(ctx, "t1"));
        assert_eq!(code, "0");
        assert_eq!(out, "✓ task 't1' 세션 기록을 닫았다 (열림 → 닫힘) — 복원 없음(기록만).\n  이어서 진입하려면: `/pm-bootstrap --task t1`.\n");
        assert!(!opened(&home));
    }

    /// `test_task_branch_calls_engine_with_normalized_slot_parent_and_owner`(바꿔 옮김) — `code_1` 꼴 슬롯을 `work/code_1` 로 풀어 새
    /// 브랜치를 만들고 부모를 기록한다(실제 브랜치와 출력).
    #[test]
    fn task_branch_creates_the_branch() {
        let home = TestHome::new();
        leased_slot(&home, "t1");
        let (code, out, err) = run(&home, |ctx| task_branch(ctx, "t1", "code_1", "task/feat", "main"));
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        let head = home.git(&home.path("work/code_1"), &["rev-parse", "HEAD"]);
        assert_eq!(out, format!("✓ 슬롯 work/code_1 에 새 브랜치 `task/feat` 를 만들었다 — 부모 `main` @ {} 에서 갈라짐(부모 기록 완료).\n", &head[..8]));
        assert_eq!(home.git(&home.path("work/code_1"), &["symbolic-ref", "--short", "HEAD"]), "task/feat\n");
    }

    /// `test_task_branch_slot_format_refused_rc1_before_engine`, `test_task_branch_engine_refusal_rc1_with_engine_wording`(2펼침: 엔진
    /// 거절, readonly 슬롯) — 슬롯 꼴 거절과 엔진 거절은 `[중단] <글>` 과 1, 표준 출력 없음.
    #[test]
    fn task_branch_refusals() {
        let home = TestHome::new();
        leased_slot(&home, "t1");
        let (code, out, err) = run(&home, |ctx| task_branch(ctx, "t1", "../evil", "task/feat", "main"));
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert!(err.starts_with("[중단] ") && err.contains("../evil"), "{err}");
        let (code, out, err) = run(&home, |ctx| task_branch(ctx, "t1", "work/code_1", "develop", "main"));
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert!(err.starts_with("[중단] ") && err.contains("develop"), "{err}");
        let args = WorktreeAddArgs { repo: "code".into(), readonly: true, task: None, user_ack: Some("code".into()), folders: None, branch: None };
        assert_eq!(run(&home, |ctx| worktree_add(ctx, &args)).0, "0");
        let (code, out, err) = run(&home, |ctx| task_branch(ctx, "t1", "work/code_2", "feat-r", "main"));
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert!(err.starts_with("[중단] ") && err.contains("work/code_2"), "{err}");
    }

    /// `test_task_branch_other_engine_errors_propagate`(바꿔 옮김) — 대여 슬롯 폴더에 `.git` 이 없으면 git 을 부르지 않고 엔진 오류다.
    #[test]
    fn task_branch_slot_without_git_is_an_engine_error() {
        let home = TestHome::new();
        leased_slot(&home, "t1");
        std::fs::remove_file(home.path("work/code_1/.git")).unwrap();
        let (code, out, _) = run(&home, |ctx| task_branch(ctx, "t1", "work/code_1", "task/feat", "main"));
        assert!(code.starts_with("[엔진 오류] "), "{code}");
        assert_eq!(out, "");
    }

    const CLAIMED: &str = "---\nid: T-px-001\ntitle: 남은 티켓\nstatus: claimed\ncreated: '2026-12-10'\nclaimed_by: t@t/t1\n---\n# T-px-001 — 남은 티켓\n";
    const OPENED: &str = "---\nid: T-px-002\ntitle: 열린 티켓\nstatus: open\ncreated: '2026-12-10'\nclaimed_by: null\n---\n# T-px-002 — 열린 티켓\n";

    /// `test_task_end_validates_task_name`, `test_task_end_close_record_check_is_rc1`, `test_task_end_claimed_check_refuses`,
    /// `test_task_end_dirty_check_refuses` — 이름 거절, 열린 기록 거절, claimed 거절(반납·이동 없음), dirty 거절.
    #[test]
    fn task_end_refusals_keep_slots_and_records() {
        let home = TestHome::new();
        leased_slot(&home, "t1");
        let (code, _, err) = run(&home, |ctx| task_end(ctx, "../evil"));
        assert_eq!(code, "1");
        assert!(err.starts_with("[중단] 부적합 task 명 '../evil' — ") && err.ends_with("task 이름은 안전한 단일 이름이어야 한다.\n"), "{err}");
        home.write(LEASES, &home.read(LEASES).replace("\"session\": \"\"", "\"session\": \"sess-2\""));
        let (code, _, err) = run(&home, |ctx| task_end(ctx, "t1"));
        assert_eq!(code, "1");
        assert!(err.starts_with("[중단] task 't1' 종료 거부 — ") && err.contains("종료 기록(핸드오프 또는 `task close`)"), "{err}");
        run(&home, |ctx| task_close(ctx, "t1"));
        home.write(".project_manager/board/tickets/claimed/T-px-001-left.md", CLAIMED);
        let (code, out, err) = run(&home, |ctx| task_end(ctx, "t1"));
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert!(err.starts_with("[중단] task 't1' 명의로 claimed 인 티켓이 남아있다 — 종료 거부(소진 통과 조건):\n  - T-px-001 [claimed] 남은 티켓\n"), "{err}");
        std::fs::remove_file(home.path(".project_manager/board/tickets/claimed/T-px-001-left.md")).unwrap();
        home.write("work/code_1/dirty.txt", "x\n");
        let (code, out, err) = run(&home, |ctx| task_end(ctx, "t1"));
        assert_eq!((code.as_str(), out.as_str()), ("1", ""));
        assert_eq!(err, "[중단] task 't1' 보유 작업공간에 dirty(미커밋 변경)가 있다 — 종료 거부:\n  - work/code_1\n  고친 세션이 `pm session submit` 으로 낸다. 버릴지는 사용자에게 묻는다. 그 뒤 다시 부른다.\n");
        assert_eq!(home.lease("work/code_1").unwrap().state, "leased");
        assert!(exists(&home, ".project_manager/.local/tasks/t1"));
    }

    /// `test_task_end_clean_success_releases_and_archives`, `test_task_end_prefix_open_info_only`, `test_task_end_reenumerates_empty_after_release`
    /// — 반납 슬롯과 보관 이동, task 접두의 open 티켓은 정보 줄, 끝 줄은 보유 0 다시 셈.
    #[test]
    fn task_end_releases_archives_and_lists_prefix_open() {
        let home = TestHome::new();
        leased_slot(&home, "t1");
        let prefixed = run(&home, |ctx| task_prefix(ctx, "t1", "px", Some("px")));
        assert_eq!(prefixed.0, "0", "{prefixed:?}");
        home.write(".project_manager/board/tickets/open/T-px-002-open.md", OPENED);
        let (code, out, err) = run(&home, |ctx| task_end(ctx, "t1"));
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        // 출력의 경로는 OS 구분자로 찍힌다(Windows 는 역사선).
        let tasks = display(&home.path(".project_manager").join(".local").join("tasks"));
        let sep = std::path::MAIN_SEPARATOR;
        assert!(out.starts_with(&format!(
            "✓ task 't1' 보유 슬롯 1개 idle 반납(worktree 유지·풀 재사용): work/code_1\n✓ 서술 폴더 아카이브 이동(삭제 아님·PM 홈): {tasks}{sep}t1 → \
             {tasks}{sep}_ended{sep}t1-20261210\nℹ task 지정 prefix 'px' 의 open 티켓(정보·경계 아님·차단 안 함):\n  - T-px-002 열린 티켓\n✓ task 't1' 종료 완료"
        )), "{out}");
        assert!(out.contains("없음"), "{out}");
        assert_eq!(home.lease("work/code_1").unwrap().state, "idle");
        assert!(exists(&home, ".project_manager/.local/tasks/_ended/t1-20261210") && pm_infra::pool_store::find_task(&home.home, "t1").unwrap().is_none());
        let again = run(&home, |ctx| task_end(ctx, "t1"));
        assert_eq!(
            again,
            ("1".into(), String::new(), "[중단] task 't1' 종료 거부 — 등록 task가 아님. task end 는 종료 기록(핸드오프 또는 `task close`) 뒤에만 허용된다.\n".into())
        );
    }

    /// `test_task_end_conf_read_failure_uses_git_identity`(2펼침, 바꿔 옮김 C3) — 읽지 못하는 local.conf(UTF-8 아님, 폴더)는 git
    /// 사용자로 대신하지 않고 엔진 오류다(종료하지 않는다).
    #[test]
    fn task_end_unreadable_local_conf_is_an_engine_error() {
        for broken in ["utf8", "folder"] {
            let home = TestHome::new();
            leased_slot(&home, "t1");
            run(&home, |ctx| task_close(ctx, "t1"));
            match broken {
                "utf8" => std::fs::write(&home.home.local_conf, b"identity.user=\xff\n").unwrap(),
                _ => std::fs::create_dir_all(&home.home.local_conf).unwrap(),
            }
            let (code, out, _) = run(&home, |ctx| task_end(ctx, "t1"));
            assert!(code.starts_with("[엔진 오류] "), "{broken}: {code}");
            assert_eq!(out, "", "{broken}");
            assert_eq!(home.lease("work/code_1").unwrap().state, "leased", "{broken}");
        }
    }

    /// `test_task_reopen_forwards_archive_and_prints_bootstrap_prescription`, `test_task_reopen_refusal_lists_candidates` — 지정 보관으로
    /// 되살리기와 안내, 후보가 둘이면 1 과 후보 줄, 없는 보관은 1.
    #[test]
    fn task_reopen_branches() {
        let home = TestHome::new();
        for archive in ["job-20260827", "job-20260827-2"] {
            home.write(&format!(".project_manager/.local/tasks/_ended/{archive}/note.md"), "s\n");
        }
        let (code, _, err) = run(&home, |ctx| task_reopen(ctx, "job", None));
        assert_eq!(code, "1");
        assert!(err.starts_with("[중단] ") && err.ends_with("  archive 후보: job-20260827, job-20260827-2\n"), "{err}");
        let (code, out, _) = run(&home, |ctx| task_reopen(ctx, "job", Some("job-20260827")));
        assert_eq!(code, "0");
        // 출력의 경로는 OS 구분자로 찍힌다(Windows 는 역사선).
        let tasks = display(&home.path(".project_manager").join(".local").join("tasks"));
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            out,
            format!(
                "✓ task 'job' 동일 정체성 복원: {tasks}{sep}_ended{sep}job-20260827 → {tasks}{sep}job\n  슬롯 대여 기록 재등록: prefix=None(reset) · 닫힘(종료 기록 \
                 상태) · started=2026-12-10T00:00:00+00:00\n  다음 진입: `/pm-bootstrap --task job`\n"
            )
        );
        let (code, _, err) = run(&home, |ctx| task_reopen(ctx, "nope", None));
        assert!(code == "1" && err.starts_with("[중단] "), "{err}");
    }

    /// `test_task_prefix_sets_prefix`, `test_task_prefix_none_clears_and_skips_format_validation`, `test_task_prefix_none_case_insensitive_clears`
    /// — 승인한 새 접두를 쓰고, `none`(대소문자 무관)은 형식 검사 없이 지운다.
    #[test]
    fn task_prefix_sets_and_clears() {
        let home = TestHome::new();
        home.task("job");
        let (code, out, _) = run(&home, |ctx| task_prefix(ctx, "job", "pay", Some("pay")));
        assert_eq!(code, "0");
        assert!(out.ends_with(
            "✓ task 'job' prefix = 'pay' — 이후 `pm board new --task job` 이 이 prefix 를 자동으로 단다(명시 `--prefix` 가 이김 3단 해소). 분류 라벨이지 \
             경계 아님(claim 강제 없음).\n"
        ), "{out}");
        assert_eq!(pm_infra::pool_store::find_task(&home.home, "job").unwrap().unwrap().prefix.as_deref(), Some("pay"));
        for literal in ["none", "NONE", "None", "nOnE"] {
            run(&home, |ctx| task_prefix(ctx, "job", "pay", None));
            let (code, out, _) = run(&home, |ctx| task_prefix(ctx, "job", literal, None));
            assert_eq!(code, "0", "{literal}");
            assert_eq!(out, "✓ task 'job' prefix 해제 — 이후 `pm board new --task job` 은 무prefix(T-NNNN)로 발행 (명시 `--prefix` 는 여전히 1회 오버라이드).\n");
            assert_eq!(pm_infra::pool_store::find_task(&home.home, "job").unwrap().unwrap().prefix, None, "{literal}");
        }
    }

    /// `test_task_prefix_validates_task_name_before_write`, `test_task_prefix_forwards_registered_repos_for_reserved_check`(바꿔 옮김),
    /// `test_task_prefix_bad_format_refused`, `test_task_prefix_task_missing_refuses_with_creation_hints`,
    /// `test_task_prefix_propagates_registry_lookup_failure`(바꿔 옮김) — 쓰기 전 거절들과 등록부 읽기 실패의 엔진 오류.
    #[test]
    fn task_prefix_refusals_write_nothing() {
        let home = TestHome::new();
        home.registered("svc");
        home.task("job");
        let before = home.read(LEASES);
        for name in ["../evil", "svc_1"] {
            let (code, _, err) = run(&home, |ctx| task_prefix(ctx, name, "none", None));
            assert_eq!(code, "1");
            assert!(err.starts_with(&format!("[중단] 부적합 task 명 {} — ", py_repr_str(name))), "{err}");
        }
        let (code, _, err) = run(&home, |ctx| task_prefix(ctx, "job", "bad-prefix", Some("bad-prefix")));
        assert_eq!(code, "1");
        assert!(err.starts_with("[중단] ") && err.contains("형식 위반"), "{err}");
        let (code, _, err) = run(&home, |ctx| task_prefix(ctx, "ghost", "pay", Some("pay")));
        assert_eq!(code, "1");
        assert!(err.ends_with(
            "[중단] task 'ghost' 이(가) 아직 없다 — prefix 설정은 기존 task 레코드를 갱신할 뿐 정체성을 생성하지 않는다. 먼저 `pm config task new \
             ghost`(정체성만) 또는 `/pm-bootstrap --task ghost`(생성+진입) 로 task 를 만든 뒤 다시 설정하라.\n"
        ), "{err}");
        assert!(!err.contains("()"));
        let (code, _, _) = run(&home, |ctx| task_prefix(ctx, "job", "fresh", None));
        assert!(code.starts_with("거절: [중단] pm config task prefix: 새 prefix 'fresh' 신설에는 사용자 명시 승인이 필요하다.\n  1순위: 사용자에게"), "{code}");
        assert_eq!(home.read(LEASES), before);
        std::fs::write(home.path(AREAS), b"| repo |\n|---|\n| \xff |\n").unwrap();
        let (code, _, _) = run(&home, |ctx| task_prefix(ctx, "job", "none", None));
        assert!(code.starts_with("[엔진 오류] UTF-8 오류: "), "{code}");
        assert_eq!(home.read(LEASES), before);
    }

    /// `test_s8c_prefix_revalidates_before_lease_write`(바꿔 옮김, 잠금 안 몫) — 잠금 안 다시 확인이 앞 판정과 다른 정본을 내면 기록을
    /// 쓰지 않고 거절한다(다른 세션의 대소문자 다른 티켓). 잠금을 쥔 채 도는 프로세스 시험은 `tests/prefix_ack.rs`.
    #[test]
    fn task_prefix_locked_refuses_a_changed_canonical() {
        let home = TestHome::new();
        home.task("job");
        let before = home.read(LEASES);
        home.write(".project_manager/board/tickets/open/T-FRESH-001-race.md", "---\nid: T-FRESH-001\ntitle: race\nstatus: open\ncreated: '2026-12-10'\n---\n# T-FRESH-001 — race\n");
        let real = RealGit::new(&home.env).unwrap();
        let ctx = home.ctx(&real);
        let result = board_lock(&home.home, || task_prefix_locked(&ctx, "job", "fresh", Some("fresh"), "fresh"));
        match result {
            Err(PmError::Reject(text)) => assert!(text.contains("선판정 'fresh'") && text.contains("fresh snapshot 'FRESH'"), "{text}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(home.read(LEASES), before);
        match board_lock(&home.home, || task_prefix_locked(&ctx, "ghost", "FRESH", None, "FRESH")) {
            Ok(PrefixWrite::NoTask) => {}
            other => panic!("{other:?}"),
        }
    }
}
