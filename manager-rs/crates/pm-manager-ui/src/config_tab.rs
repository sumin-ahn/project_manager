//! 구성 탭 (`ConfigTab.tsx`) — repo 등록·보호 브랜치·검증 값, 슬롯(추가·제거·정리·검증 값), 슬롯 없는 보존 브랜치, 하네스,
//! task 정체성.
//!
//! 누르는 것은 전부 그 사본의 `pm config` 명령 하나(뒤쪽 `run`)이고, 거부(승인 토큰·dirty·소유검사)는 엔진 문구가 그대로 온다.
//! 표는 가벼운 절(`status --json`)의 값이고, 동작 뒤에는 그 프로젝트를 다시 읽는다. 이름만 있는 task 동작(`task new`·
//! `task reopen`)이 여기 있는 이유: 종료한 task 는 문서의 `tasks` 에서 빠져 현황 탭에 행이 없다. 슬롯 없는 보존 브랜치는
//! 보기만 한다.

use crate::command_output::CommandOutput;
use crate::confirm_dialog::ConfirmDialog;
use crate::run::{use_command, use_optional_project_run, use_project_run};
use crate::slot_remote::SlotRemote;
use dioxus::prelude::*;
use pm_manager_model::{preserved_reason_label, row_dot, slot_branch_line, slot_disabled_reason, slot_verify_text,
                       trim_input, unmerged_text, Entry, RepoRow, RowAction};
use std::collections::HashMap;

const BUTTON: &str = "rounded border border-slate-200 px-2 py-0.5 disabled:opacity-40";
const PRIMARY: &str = "rounded border border-slate-800 px-2 py-0.5 disabled:opacity-40";
const FIELD: &str = "rounded border border-slate-200 px-1 font-mono text-[11px]";
const UNSET_BADGE: &str = "rounded bg-amber-100 px-1 text-amber-700";

/// `repo add` 의 플래그와 칸 안내 글 — 이름은 위치 인자이고 나머지는 이 순서로 붙는다(URL 은 `--git`).
const REPO_ADD_FLAGS: [(&str, &str); 5] = [
    ("--git", "git URL"), ("--base", "base 브랜치"), ("--protected", "보호 브랜치 (main,develop)"),
    ("--owner", "owner"), ("--user", "user"),
];

/// 검증 정하기 칸의 방법(고르기 값).
const METHOD_COMMAND: &str = "command";
const METHOD_NONE: &str = "none";

const REMOVE_NOTE: &str = "worktree 와 대여 기록 행을 지웁니다. 커밋 안 한 변경이 있거나 사용 중이면 엔진이 거부합니다. \
                           합쳐지지 않은 브랜치는 보존됩니다. 슬롯 제거는 사용자 승인 행위입니다.";

/// 검증 정하기 칸의 대상 — 저장소 이름 또는 슬롯 이름 원문이고, 칸은 한 번에 하나만 선다.
#[derive(Clone, PartialEq)]
struct VerifyTarget {
    slot: bool,
    name: String,
}

/// 슬롯 추가 확인 대화의 값.
#[derive(Clone, PartialEq)]
struct SlotDraft {
    repo: String,
    readonly: bool,
}

fn words(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

fn method_of(value: &str) -> &'static str {
    match value {
        METHOD_COMMAND => METHOD_COMMAND,
        METHOD_NONE => METHOD_NONE,
        other => panic!("검증 방법 고르기에 없는 값이다: {other}"),
    }
}

/// 슬롯 추가 대화 설명의 base — 그 repo 행의 base, 없으면 "기본 브랜치".
fn base_of(repos: &[RepoRow], repo: &str) -> String {
    repos.iter().find(|row| row.repo == repo).and_then(|row| row.base.clone())
        .unwrap_or_else(|| "기본 브랜치".to_string())
}

/// 정하지 않은 검증 값은 경고 색 글자, 값이 있으면 원문 그대로다(표기를 풀지 않는다).
#[component]
fn VerifyValue(value: Option<String>) -> Element {
    match value {
        None => rsx! { span { class: UNSET_BADGE, "정하지 않음" } },
        Some(value) => rsx! { "{value}" },
    }
}

#[component]
fn Section(title: &'static str, children: Element) -> Element {
    rsx! {
        section { class: "space-y-1",
            h2 { class: "font-medium", "{title}" }
            {children}
        }
    }
}

/// 검증 정하기 칸 — 방법(명령 실행·없음)과 명령. 값은 본체가 쥐고, 대상을 바꾸면 본체가 처음 값으로 되돌린다.
#[component]
fn VerifyEditor(name: String, method: &'static str, command: String, busy: bool, on_method: EventHandler<String>,
                on_command: EventHandler<String>, on_apply: EventHandler<()>, on_cancel: EventHandler<()>) -> Element {
    let apply_disabled = busy || (method == METHOD_COMMAND && trim_input(&command).is_empty());
    rsx! {
        div { "data-testid": "verify-editor", class: "flex flex-wrap items-center gap-1",
            span { class: "font-medium", "검증 정하기: {name}" }
            select { "aria-label": "검증 방법", value: method, class: "{FIELD} w-28",
                     onchange: move |event: FormEvent| on_method.call(event.value()),
                option { value: "command", "명령 실행" }
                option { value: "none", "없음" }
            }
            input { "aria-label": "검증 명령", value: "{command}", placeholder: "예: make test",
                    disabled: method != METHOD_COMMAND, class: "{FIELD} w-56",
                    oninput: move |event: FormEvent| on_command.call(event.value()) }
            button { r#type: "button", "data-testid": "verify-apply", disabled: apply_disabled, class: PRIMARY,
                     onclick: move |_| on_apply.call(()), "정하기" }
            button { r#type: "button", "data-testid": "verify-cancel", class: BUTTON, onclick: move |_| on_cancel.call(()),
                     "취소" }
        }
    }
}

/// 구성 탭. 프로젝트를 고르기 전에는 부를 사본이 없어 본체(명령 상태·입력 칸)를 그리지 않고 안내만 낸다.
#[component]
pub fn ConfigTab(remote: Option<Entry>) -> Element {
    if use_optional_project_run().is_none() {
        return rsx! {
            section { "data-testid": "ConfigTab", class: "px-4 py-3 text-slate-500", "프로젝트를 고르면 구성이 온다" }
        };
    }
    rsx! { ConfigTabBody { remote } }
}

#[component]
fn ConfigTabBody(remote: Option<Entry>) -> Element {
    let run = use_project_run();
    let command = use_command();
    let mut repo_name = use_signal(String::new);
    let mut repo_flags = use_signal(HashMap::<&'static str, String>::new);
    let mut protected_draft = use_signal(HashMap::<String, String>::new);
    let mut slot_repo = use_signal(String::new);
    let mut slot_draft = use_signal(|| None::<SlotDraft>);
    let mut remove_target = use_signal(|| None::<String>);
    let mut harness = use_signal(String::new);
    let mut task_name = use_signal(String::new);
    let mut verify_target = use_signal(|| None::<VerifyTarget>);
    let mut verify_method = use_signal(|| METHOD_COMMAND);
    let mut verify_command = use_signal(String::new);

    let document = run.status;
    let repos = document.as_ref().map(|document| document.repos.clone()).unwrap_or_default();
    let slots = document.as_ref().map(|document| document.slots.clone()).unwrap_or_default();
    let preserved = document.as_ref().map(|document| document.preserved_branches.clone()).unwrap_or_default();
    let harness_line = match document.as_ref().map(|document| document.harnesses.join(" · ")).unwrap_or_default() {
        joined if joined.is_empty() => "(없음)".to_string(),
        joined => joined,
    };
    let busy = (command.busy)();

    let mut open_verify_editor = move |slot: bool, name: String| {
        verify_target.set(Some(VerifyTarget { slot, name }));
        verify_method.set(METHOD_COMMAND);
        verify_command.set(String::new());
    };
    let editor = move |slot: bool| -> Element {
        let Some(target) = verify_target().filter(|target| target.slot == slot) else { return rsx! {} };
        let name = target.name.clone();
        rsx! {
            VerifyEditor {
                name: target.name,
                method: verify_method(),
                command: verify_command(),
                busy,
                on_method: move |value: String| verify_method.set(method_of(&value)),
                on_command: move |value: String| verify_command.set(value),
                on_apply: move |_| {
                    let value = if verify_method() == METHOD_NONE {
                        METHOD_NONE.to_string()
                    } else {
                        format!("command: {}", trim_input(&verify_command()))
                    };
                    verify_target.set(None);
                    command.call(vec!["verify".to_string(), name.clone(), value]);
                },
                on_cancel: move |_| verify_target.set(None),
            }
        }
    };
    let repo_add_argv = move || {
        let mut argv = vec!["repo".to_string(), "add".to_string(), trim_input(&repo_name()).to_string()];
        for (flag, _) in REPO_ADD_FLAGS {
            let value = repo_flags.read().get(flag).map(|value| trim_input(value).to_string()).unwrap_or_default();
            if !value.is_empty() {
                argv.extend([flag.to_string(), value]);
            }
        }
        argv
    };

    let repo_rows = repos.iter().map(|repo| {
        // 보호목록 칸의 값 — 사람이 고치기 전에는 기록된 값이다. [설정] 가부와 명령에는 앞뒤 공백을 뺀 값을 쓴다
        // (빈 값은 엔진이 거부하고, 칸 비움은 `default` 낱말이다).
        let shown = protected_draft.read().get(&repo.repo).cloned().or_else(|| repo.protected.clone()).unwrap_or_default();
        let value = trim_input(&shown).to_string();
        let set = words(&["repo", "protected", &repo.repo, &value]);
        let show = words(&["repo", "protected", &repo.repo]);
        let (draft_key, edit_name) = (repo.repo.clone(), repo.repo.clone());
        rsx! {
            tr { key: "{repo.repo}", "data-testid": "repo-{repo.repo}", class: "align-top",
                td { class: "py-0.5 font-mono", "{repo.repo}" }
                td { class: "py-0.5 font-mono text-[11px] text-slate-500",
                     {repo.git.clone().unwrap_or_else(|| "git 주소 없음".to_string())} }
                td { class: "py-0.5 text-slate-500", {repo.base.clone().unwrap_or_else(|| "base 없음".to_string())} }
                td { "data-testid": "repo-verify-{repo.repo}", class: "py-0.5 font-mono text-[11px]",
                    VerifyValue { value: repo.verify.clone() }
                }
                td { class: "py-0.5",
                    input { "aria-label": "{repo.repo} 보호 브랜치", value: "{shown}", class: "{FIELD} w-56",
                            oninput: move |event: FormEvent| { protected_draft.write().insert(draft_key.clone(), event.value()); } }
                }
                td { class: "py-0.5 text-right",
                    span { class: "inline-flex gap-1",
                        button { r#type: "button", "data-testid": "protected-set-{repo.repo}",
                                 disabled: busy || value.is_empty(), class: BUTTON,
                                 onclick: move |_| command.call(set.clone()), "설정" }
                        button { r#type: "button", "data-testid": "protected-show-{repo.repo}", disabled: busy, class: BUTTON,
                                 onclick: move |_| command.call(show.clone()), "조회" }
                        button { r#type: "button", "data-testid": "verify-edit-{repo.repo}", disabled: busy, class: BUTTON,
                                 onclick: move |_| open_verify_editor(false, edit_name.clone()), "검증 정하기" }
                    }
                }
            }
        }
    });

    let slot_rows = slots.iter().map(|slot| {
        let verdict = row_dot(slot);
        let reason = slot_disabled_reason(slot, &verdict).unwrap_or_default();
        let (edit_name, remove_name) = (slot.slot.clone(), slot.slot.clone());
        let inherit = words(&["verify", &slot.slot, "inherit"]);
        let verify_text = slot_verify_text(&slot.verify_effective);
        rsx! {
            tr { key: "{slot.slot}", "data-testid": "config-slot-{slot.slot}", class: "align-top",
                td { class: "py-0.5 font-mono", "{slot.slot}" }
                td { class: "py-0.5 text-slate-500", "{verdict.label}" }
                td { class: "py-0.5 font-mono text-[11px] text-slate-500",
                    {slot_branch_line(slot)}
                    SlotRemote { row: slot.clone(), remote: remote.clone() }
                }
                td { "data-testid": "slot-verify-{slot.slot}", class: "py-0.5 font-mono text-[11px]",
                    if let Some(text) = verify_text {
                        "{text}"
                    } else {
                        VerifyValue { value: None }
                    }
                }
                td { class: "py-0.5 text-right",
                    span { class: "inline-flex gap-1",
                        button { r#type: "button", "data-testid": "verify-edit-{slot.slot}", disabled: busy, class: BUTTON,
                                 onclick: move |_| open_verify_editor(true, edit_name.clone()), "검증 정하기" }
                        button { r#type: "button", "data-testid": "verify-inherit-{slot.slot}",
                                 disabled: busy || slot.verify.is_none(), class: BUTTON,
                                 onclick: move |_| command.call(inherit.clone()), "물려받기" }
                        if verdict.actions != RowAction::Refresh {
                            button { r#type: "button", "data-testid": "slot-remove-{slot.slot}",
                                     disabled: busy || verdict.actions != RowAction::Change, title: "{reason}", class: BUTTON,
                                     onclick: move |_| {
                                         slot_draft.set(None);
                                         remove_target.set(Some(remove_name.clone()));
                                     },
                                     "제거" }
                        }
                    }
                }
            }
        }
    });

    let add_dialog = slot_draft().map(|draft| {
        let title = format!("repo {} 에 {}물리 슬롯을 만든다 — 승인?", draft.repo,
                            if draft.readonly { "readonly " } else { "" });
        let note = format!("work/{}_<번호> 를 만든다(번호·브랜치는 엔진이 고른다 · base {}). 물리 슬롯 생성은 사용자 승인 행위입니다.",
                           draft.repo, base_of(&repos, &draft.repo));
        let value = draft.repo.clone();
        rsx! {
            ConfirmDialog { title, note, value: Some(value),
                on_confirm: move |ack: Option<String>| {
                    slot_draft.set(None);
                    let ack = ack.expect("슬롯 생성 확인 대화는 승인 값을 돌려준다");
                    // `ack` 는 대화가 돌려준 값이다 — 이 자리에서 repo 이름을 복사해 붙이지 않는다.
                    let mut argv = words(&["worktree", "add", &draft.repo]);
                    if draft.readonly {
                        argv.push("--readonly".to_string());
                    }
                    argv.extend(["--user-ack".to_string(), ack]);
                    command.call(argv);
                },
                on_cancel: move |_| slot_draft.set(None),
            }
        }
    });
    let remove_dialog = remove_target().map(|target| {
        let title = format!("슬롯 {target} 을 제거한다 — 승인?");
        let value = target.clone();
        rsx! {
            ConfirmDialog { title, note: REMOVE_NOTE, value: Some(value),
                on_confirm: move |ack: Option<String>| {
                    remove_target.set(None);
                    let ack = ack.expect("슬롯 제거 확인 대화는 승인 값을 돌려준다");
                    // `ack` 는 대화가 돌려준 값이다 — 이 자리에서 슬롯 이름을 복사해 붙이지 않는다.
                    command.call(vec!["worktree".to_string(), "remove".to_string(), target.clone(), "--user-ack".to_string(),
                                      ack]);
                },
                on_cancel: move |_| remove_target.set(None),
            }
        }
    });

    rsx! {
        section { "data-testid": "ConfigTab", class: "space-y-4 px-4 py-3",
            Section { title: "repo",
                table { class: "w-full",
                    tbody { {repo_rows} }
                }
                {editor(false)}
                div { class: "flex flex-wrap items-center gap-1",
                    input { "aria-label": "repo 이름", value: "{repo_name}", placeholder: "이름", class: "{FIELD} w-28",
                            oninput: move |event: FormEvent| repo_name.set(event.value()) }
                    for (flag, placeholder) in REPO_ADD_FLAGS {
                        input { key: "{flag}", "aria-label": "repo {flag}", placeholder,
                                value: repo_flags.read().get(flag).cloned().unwrap_or_default(), class: "{FIELD} w-40",
                                oninput: move |event: FormEvent| { repo_flags.write().insert(flag, event.value()); } }
                    }
                    button { r#type: "button", "data-testid": "repo-add", disabled: busy || trim_input(&repo_name()).is_empty(),
                             class: PRIMARY, onclick: move |_| command.call(repo_add_argv()), "repo 추가" }
                    button { r#type: "button", "data-testid": "repo-list", disabled: busy, class: BUTTON,
                             onclick: move |_| command.call(words(&["repo", "list"])), "목록 보기" }
                }
            }
            Section { title: "슬롯",
                table { class: "w-full",
                    tbody { {slot_rows} }
                }
                {editor(true)}
                div { class: "flex items-center gap-1",
                    select { "aria-label": "슬롯을 만들 repo", class: "{FIELD} w-40",
                             onchange: move |event: FormEvent| slot_repo.set(event.value()),
                        option { value: "", "repo 선택" }
                        for repo in repos.iter() {
                            option { key: "{repo.repo}", value: "{repo.repo}", "{repo.repo}" }
                        }
                    }
                    button { r#type: "button", "data-testid": "slot-add", disabled: busy || slot_repo().is_empty(), class: PRIMARY,
                             onclick: move |_| {
                                 remove_target.set(None);
                                 slot_draft.set(Some(SlotDraft { repo: slot_repo(), readonly: false }));
                             },
                             "슬롯 추가" }
                    button { r#type: "button", "data-testid": "slot-add-readonly", disabled: busy || slot_repo().is_empty(),
                             class: BUTTON,
                             onclick: move |_| {
                                 remove_target.set(None);
                                 slot_draft.set(Some(SlotDraft { repo: slot_repo(), readonly: true }));
                             },
                             "readonly 슬롯 추가" }
                    button { r#type: "button", "data-testid": "slot-prune", disabled: busy, class: BUTTON,
                             onclick: move |_| command.call(words(&["worktree", "prune-stale"])), "정리" }
                }
                {add_dialog}
                {remove_dialog}
            }
            Section { title: "슬롯 없는 보존 브랜치",
                if preserved.is_empty() {
                    p { "data-testid": "preserved-empty", class: "text-slate-500", "(없음)" }
                } else {
                    table { class: "w-full",
                        tbody {
                            for row in preserved {
                                tr { key: "{row.repo}:{row.name}", "data-testid": "preserved-{row.repo}:{row.name}",
                                     class: "align-top",
                                    td { class: "py-0.5 font-mono", "{row.name}" }
                                    td { class: "py-0.5 font-mono text-[11px] text-slate-500", "{row.slot}" }
                                    td { class: "py-0.5 font-mono text-[11px] text-slate-500", "{row.preserved_at}" }
                                    td { class: "py-0.5 text-slate-500", {preserved_reason_label(&row.reason)} }
                                    td { class: "py-0.5 text-slate-500", {unmerged_text(&row)} }
                                }
                            }
                        }
                    }
                }
            }
            Section { title: "하네스",
                p { "data-testid": "harness-list", class: "font-mono text-[11px] text-slate-600", "{harness_line}" }
                div { class: "flex items-center gap-1",
                    input { "aria-label": "추가할 하네스", value: "{harness}", placeholder: "claude|codex|opencode|agy",
                            class: "{FIELD} w-40", oninput: move |event: FormEvent| harness.set(event.value()) }
                    button { r#type: "button", "data-testid": "harness-add", disabled: busy || trim_input(&harness()).is_empty(),
                             class: PRIMARY,
                             onclick: move |_| command.call(vec!["add-harness".to_string(), trim_input(&harness()).to_string()]),
                             "하네스 추가" }
                }
            }
            Section { title: "task",
                div { class: "flex items-center gap-1",
                    input { "aria-label": "task 이름", value: "{task_name}", placeholder: "이름", class: "{FIELD} w-40",
                            oninput: move |event: FormEvent| task_name.set(event.value()) }
                    button { r#type: "button", "data-testid": "task-new", disabled: busy || trim_input(&task_name()).is_empty(),
                             class: PRIMARY,
                             onclick: move |_| command.call(words(&["task", "new", trim_input(&task_name())])), "+ task 만들기" }
                    button { r#type: "button", "data-testid": "task-reopen", disabled: busy || trim_input(&task_name()).is_empty(),
                             class: BUTTON,
                             onclick: move |_| command.call(words(&["task", "reopen", trim_input(&task_name())])), "되살리기" }
                }
            }
            CommandOutput { outcome: (command.outcome)() }
        }
    }
}
