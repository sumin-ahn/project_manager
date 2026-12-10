//! Rust 판 슬롯·task 조작 예제 (Python 쪽은 `tools/twoway/slot_ops.py`, 출력이 같다. T-1116 설계 13.1절).
//!
//! 사용: slot_ops --home <홈> --clock <UTC 초> <조작> [인자…]
//!
//! 조작 하나를 돌린다. 성공이면 결과 JSON 한 줄을 표준 출력에 쓰고 0, 거절이면 `<형 이름>: <글>` 한 줄을 표준 오류에 쓰고 1,
//! 엔진 오류면 `[엔진 오류] <형 이름>: <글>`(원인 줄 포함)과 1 이다. 엔진이 쓰는 경고·알림은 그대로 표준 오류에 간다.
//! 시각은 `--clock` 의 UTC 초, 현지 오프셋은 +09:00 로 고정한다. 인자는 위치 인자와 `--이름 값`, 값 없는 `--readonly`·`--force`
//! 이고 목록 값은 쉼표로 가른다. 값 `-` 는 없음이다.

use pm_core::exit::{EngineError, PmError};
use pm_core::verify_rules::{parse, render, Layer};
use pm_core::worktree_records::{Lease, SwitchResult, Task};
use pm_infra::branch_checkout::{create_task_branch, dev, rebase, refresh, switch, sync};
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::out::Out;
use pm_infra::paths::{display, home_at};
use pm_infra::slot_resolution::resolve_current_slot;
use pm_infra::slot_snapshot::record_git_snapshot;
use pm_infra::task_lifecycle::{add_task_todo, close_task_session, close_task_todo, create_task, end_task, reopen_task, set_task_prefix};
use pm_infra::ticket_access::scan_task_tickets;
use pm_infra::verification::{home_rows, resolve};
use pm_infra::worktree_pool::{
    alloc, create_slot, force_release, prune_stale_leases, reconcile_worktrees, release, remove_slot, set_verify, CreateSlot,
    SlotOpError,
};
use pm_infra::worktree_status::status;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const LOCAL_OFFSET_SECONDS: i32 = 9 * 3600;
const FLAGS: [&str; 2] = ["--readonly", "--force"];
const NONE_VALUE: &str = "-";

struct FixedClock(i64);

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: self.0, micros: 0 }
    }

    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(LOCAL_OFFSET_SECONDS)
    }
}

/// 위치 인자와 `--이름 값`·깃발.
struct Arguments {
    positional: Vec<String>,
    options: Vec<(String, Option<String>)>,
}

impl Arguments {
    fn parse(raw: &[String]) -> Arguments {
        let mut arguments = Arguments { positional: Vec::new(), options: Vec::new() };
        let mut index = 0;
        while index < raw.len() {
            let item = &raw[index];
            if FLAGS.contains(&item.as_str()) {
                arguments.options.push((item.clone(), None));
            } else if item.starts_with("--") {
                arguments.options.push((item.clone(), Some(raw[index + 1].clone())));
                index += 1;
            } else {
                arguments.positional.push(item.clone());
            }
            index += 1;
        }
        arguments
    }

    fn at(&self, index: usize) -> &str {
        &self.positional[index]
    }

    fn maybe(&self, index: usize) -> Option<&str> {
        self.positional.get(index).map(String::as_str).filter(|value| *value != NONE_VALUE)
    }

    fn option(&self, name: &str) -> Option<&str> {
        self.options.iter().find(|(key, _)| key == name).and_then(|(_, value)| value.as_deref())
    }

    fn flag(&self, name: &str) -> bool {
        self.options.iter().any(|(key, _)| key == name)
    }

    fn list(&self, name: &str) -> Option<Vec<String>> {
        self.option(name).map(split_list)
    }
}

fn split_list(text: &str) -> Vec<String> {
    text.split(',').filter(|item| !item.is_empty()).map(str::to_string).collect()
}

fn text(value: Option<String>) -> JValue {
    value.map_or(JValue::Null, JValue::Str)
}

fn texts(values: impl IntoIterator<Item = String>) -> JValue {
    JValue::Arr(values.into_iter().map(JValue::Str).collect())
}

fn object(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn path_text(path: Option<&Path>) -> JValue {
    path.map_or(JValue::Null, |path| JValue::Str(display(path)))
}

fn lease(value: Option<Lease>) -> JValue {
    value.map_or(JValue::Null, |lease| lease.to_row())
}

fn task(value: Option<Task>) -> JValue {
    value.map_or(JValue::Null, |task| task.to_row())
}

fn switched(result: SwitchResult) -> JValue {
    object(vec![
        ("slot", JValue::Str(result.slot)),
        ("branch", JValue::Str(result.branch)),
        ("head", text(result.head)),
        ("requested", JValue::Str(result.requested)),
    ])
}

fn run(ctx: &Ctx, operation: &str, arguments: &Arguments) -> Result<JValue, SlotOpError> {
    let value = match operation {
        "create-slot" => {
            let folders = arguments.list("--folders");
            lease(Some(create_slot(
                ctx,
                &CreateSlot {
                    repo: arguments.at(0),
                    base: arguments.option("--base").unwrap_or("main"),
                    owner_task: arguments.option("--task"),
                    readonly: arguments.flag("--readonly"),
                    folders: folders.as_deref(),
                },
            )?))
        }
        "alloc" => {
            let folders = arguments.list("--folders");
            lease(Some(alloc(ctx, arguments.at(0), arguments.at(1), folders.as_deref())?))
        }
        "release" => lease(Some(release(ctx, arguments.at(0), arguments.option("--task"))?)),
        "force-release" => lease(force_release(ctx, arguments.at(0))?),
        "remove" => {
            let acked: BTreeSet<String> = arguments.list("--ack").unwrap_or_default().into_iter().collect();
            match remove_slot(ctx, arguments.at(0), arguments.flag("--force"), &acked)? {
                None => JValue::Null,
                Some(result) => object(vec![
                    ("slot", JValue::Str(result.slot)),
                    ("branch", text(result.branch)),
                    (
                        "branch_deletion",
                        result.branch_deletion.map_or(JValue::Null, |deletion| {
                            object(vec![
                                ("branch", JValue::Str(deletion.branch)),
                                ("action", JValue::Str(deletion.action)),
                                ("reason", JValue::Str(deletion.reason)),
                                ("parent", text(deletion.parent)),
                                ("parent_ref", text(deletion.parent_ref)),
                                ("children", texts(deletion.children)),
                                ("unmerged_commits", texts(deletion.unmerged_commits)),
                                ("origin", text(deletion.origin)),
                                ("detail", text(deletion.detail)),
                            ])
                        }),
                    ),
                    ("tree_cleaned", JValue::Bool(result.tree_cleaned)),
                    ("forced_state", text(result.forced_state)),
                ]),
            }
        }
        "reconcile" => {
            let result = reconcile_worktrees(ctx)?;
            let orphans = result
                .orphans
                .into_iter()
                .map(|tree| {
                    JValue::Arr(vec![
                        JValue::Str(tree.path),
                        text(tree.slot),
                        text(tree.branch),
                        JValue::Bool(tree.detached),
                        JValue::Bool(tree.bare),
                    ])
                })
                .collect();
            object(vec![
                ("orphans", JValue::Arr(orphans)),
                ("stale", texts(result.stale.into_iter().map(|lease| lease.slot))),
                ("incomplete", texts(result.incomplete.into_iter().map(|lease| lease.slot))),
            ])
        }
        "prune-stale" => texts(prune_stale_leases(ctx)?),
        "set-verify" => {
            let value = parse(arguments.maybe(1), Layer::Slot).map_err(|error| {
                SlotOpError::Refused(pm_infra::worktree_pool::SlotRefusal::VerifyNotation(error))
            })?;
            lease(Some(set_verify(ctx, arguments.at(0), value.as_ref())?))
        }
        "refresh" => {
            let (reference, head) = refresh(ctx, arguments.at(0), arguments.option("--onto"))?;
            texts([reference, head])
        }
        "rebase" => {
            let slots = split_list(arguments.at(0));
            let results = rebase(ctx, &slots, arguments.option("--onto"), arguments.option("--task"))?;
            JValue::Arr(
                results
                    .into_iter()
                    .map(|result| {
                        object(vec![
                            ("slot", JValue::Str(result.slot)),
                            ("outcome", JValue::Str(result.outcome.to_string())),
                            ("reason", text(result.reason)),
                            ("base", text(result.base)),
                            ("new_head", text(result.new_head)),
                        ])
                    })
                    .collect(),
            )
        }
        "switch" => switched(switch(ctx, arguments.at(0), arguments.at(1))?),
        "task-branch" => switched(create_task_branch(ctx, arguments.at(0), arguments.at(1), arguments.at(2), arguments.at(3))?),
        "dev" => {
            let (code, message) = dev(ctx, arguments.at(0), arguments.at(1), arguments.at(2))?;
            JValue::Arr(vec![JValue::Int(i128::from(code)), JValue::Str(message)])
        }
        "sync" => {
            sync(ctx, arguments.at(0))?;
            JValue::Null
        }
        "status" => JValue::Arr(status(ctx, arguments.option("--task"), arguments.option("--slot"))?),
        "record" => lease(record_git_snapshot(ctx, arguments.at(0), arguments.option("--base"))?),
        "resolve-verify" => {
            let resolved = resolve(ctx, arguments.at(0), arguments.maybe(1))?;
            JValue::Arr(vec![
                text(resolved.value.as_ref().map(render)),
                text(resolved.source.map(|layer| layer.name().to_string())),
            ])
        }
        "home-rows" => texts(home_rows(ctx)?),
        "current-slot" => JValue::Str(resolve_current_slot(ctx, arguments.maybe(0))?),
        "task-new" => task(create_task(ctx, arguments.at(0), &arguments.list("--repos").unwrap_or_default())?),
        "task-prefix" => task(set_task_prefix(ctx, arguments.at(0), arguments.maybe(1))?),
        "todo-add" => add_task_todo(ctx, arguments.at(0), arguments.at(1))?.map_or(JValue::Null, JValue::Arr),
        "todo-done" => {
            let id: i64 = arguments.at(1).parse().expect("할 일 번호는 정수");
            match close_task_todo(ctx, arguments.at(0), id)? {
                None => JValue::Null,
                Some((open, closed)) => JValue::Arr(vec![JValue::Arr(open), closed]),
            }
        }
        "task-close" => task(close_task_session(ctx, arguments.at(0))?),
        "task-reopen" => {
            let result = reopen_task(ctx, arguments.at(0), arguments.maybe(1))?;
            object(vec![
                ("name", JValue::Str(result.name)),
                ("moved_from", path_text(Some(&result.moved_from))),
                ("moved_to", path_text(Some(&result.moved_to))),
                ("task", result.task.to_row()),
            ])
        }
        "task-end" => {
            let result = end_task(ctx, arguments.at(0))?;
            object(vec![
                ("name", JValue::Str(result.name)),
                ("released", texts(result.released)),
                ("dirty", texts(result.dirty)),
                ("moved_from", path_text(result.moved_from.as_deref())),
                ("moved_to", path_text(result.moved_to.as_deref())),
            ])
        }
        "scan-tickets" => {
            let scan = scan_task_tickets(&ctx.home, ctx.out, arguments.maybe(0), arguments.at(1), arguments.maybe(2))?;
            object(vec![("claimed", JValue::Arr(scan.claimed)), ("prefix_open", JValue::Arr(scan.prefix_open))])
        }
        other => panic!("모르는 조작: {other}"),
    };
    Ok(value)
}

fn option_value(args: &[String], name: &str) -> String {
    let at = args.iter().position(|arg| arg == name).unwrap_or_else(|| panic!("{name} 가 없다"));
    args[at + 1].clone()
}

fn report(error: &SlotOpError) {
    match error {
        SlotOpError::Refused(refusal) => eprintln!("{}: {refusal}", refusal.type_name()),
        SlotOpError::Pm(PmError::Engine(error)) => error.lines().iter().for_each(|line| eprintln!("{line}")),
        SlotOpError::Pm(PmError::Reject(message)) => eprintln!("{message}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(option_value(&args, "--home"));
    let seconds: i64 = option_value(&args, "--clock").parse().expect("--clock 은 정수 초");
    let operation_at = args.iter().position(|arg| arg == "--clock").expect("--clock") + 2;
    let operation = args[operation_at].as_str();
    let arguments = Arguments::parse(&args[operation_at + 1..]);
    let env = Env::capture();
    let outcome = (|| -> Result<JValue, SlotOpError> {
        let git = RealGit::new(&env)?;
        let out = Out::console(&env)?;
        let home = home_at(&root, None, None)?;
        let cwd = std::env::current_dir().map_err(|error| EngineError::new("OSError", error.to_string()))?;
        let clock = FixedClock(seconds);
        let ctx = Ctx { home, cwd: &cwd, env: &env, git: &git, out: &out, clock: &clock };
        let value = run(&ctx, operation, &arguments);
        out.flush();
        value
    })();
    match outcome {
        Ok(value) => println!("{}", dumps(&value, JsonLayout::OneLine)),
        Err(error) => {
            report(&error);
            std::process::exit(1);
        }
    }
}
