//! 고치기 한 벌: 칸, 미리보기, 실행, 결과, 되돌리기. 티켓의 목록과 상세, 이름 바꾸기 창이 함께 쓴다.
//!
//! 할 수 있는지와 바뀔 것은 엔진의 미리보기가 말하고, 실행하는 낱말은 그 미리보기가 준 것이다. 실행 앞에 미리보기를 한 번 더 받아 사람이 본 것과
//! 다르면 부르지 않고 새것을 보인다.

use crate::command_output::CommandOutput;
use crate::run::{use_project_run, Outcome, ProjectRun};
use crate::{call_and_reread, error_detail, restore_focus};
use dioxus::prelude::*;
use pm_manager_model::{fix_done, renamed_text, run_words, BridgeError, ErrorKind, Preview};

const BUTTON: &str = "rounded border border-slate-200 px-2 py-0.5 disabled:opacity-40";
const GIVEN: &str = "whitespace-pre-wrap break-words bg-slate-50 p-2 font-mono text-[11px]";
const REFUSED: &str = "whitespace-pre-wrap break-words font-mono text-[11px] text-red-700";

/// 미리보기 하나와 그것을 물은 명령.
#[derive(Clone, PartialEq)]
struct Shown {
    asked: Vec<String>,
    preview: Preview,
    undoing: bool,
    /// 누른 뒤에 바뀌어 다시 보이는 것인가.
    again: bool,
}

impl Shown {
    /// 실행할 수 있는가. 되돌리기는 막힌 것이 하나라도 있으면 아무것도 되돌리지 않는다.
    fn ready(&self) -> bool {
        let (preview, all) = (&self.preview, !self.undoing || self.preview.blocked.is_empty());
        all && !preview.argv.is_empty() && !preview.changes.is_empty()
    }

    fn verb(&self, verb: &str) -> String {
        match self.preview.changed_count() {
            _ if self.undoing => "되돌리기".to_string(),
            possible if possible > 0 && !self.preview.blocked.is_empty() => format!("할 수 있는 {possible}장만 {verb}"),
            _ => verb.to_string(),
        }
    }
}

/// 실행을 누른 뒤의 끝.
enum Ran {
    /// 사람이 본 것과 달라졌다. 부르지 않았다.
    Changed(Preview),
    /// 미리보기를 다시 받지 못했다. 부르지 않았다.
    Unread(BridgeError),
    Done(Outcome),
}

/// 실행 한 번의 결과와 그때의 미리보기.
#[derive(Clone, PartialEq)]
struct Applied {
    outcome: Outcome,
    shown: Shown,
}

/// 미리보기를 다시 받아 본 것 그대로일 때만 한 번 부른다.
async fn run_shown(run: ProjectRun, shown: Shown) -> Ran {
    match (run.home.0.preview)(run.path.clone(), shown.asked).await {
        Err(error) => Ran::Unread(error),
        Ok(now) if now != shown.preview => Ran::Changed(now),
        Ok(now) => Ran::Done(run.runner.run(run.path.clone(), run_words(&now.argv)).await),
    }
}

/// 미리보기, 실행, 결과, 되돌리기 한 벌. `argv` 가 바뀌면 앞의 미리보기를 지운다. 결과와 되돌리기는 다음 미리보기까지 남는다.
#[component]
pub fn FixPanel(
    /// 시험이 찾는 이름의 앞부분(`rename`, `tickets`, `ticket`).
    name: &'static str,
    argv: Option<Vec<String>>,
    /// 실행 단추의 말(`옮기기`).
    verb: String,
    on_busy: EventHandler<bool>,
    /// 끝난 것의 미리보기. 실패하면 부르지 않는다.
    on_done: EventHandler<Preview>,
    /// 명령을 만드는 칸. 여기서 Enter 를 누르면 미리 본다.
    children: Element,
) -> Element {
    let run = use_project_run();
    let mut shown = use_signal(|| None::<Shown>);
    let mut refused = use_signal(|| None::<String>);
    let mut applied = use_signal(|| None::<Applied>);
    let mut checking = use_signal(|| false);
    let mut applying = use_signal(|| false);
    // 답을 기다리는 사이 칸이 바뀌었는지 보는 지금의 명령.
    let mut current = use_hook(|| CopyValue::new(None::<Vec<String>>));
    current.set(argv.clone());
    use_effect(use_reactive!(|argv| {
        let _ = &argv;
        shown.set(None);
        refused.set(None);
    }));

    let look = use_callback({
        let run = run.clone();
        move |(asked, undoing): (Vec<String>, bool)| {
            if checking() || applying() {
                return;
            }
            let reply = (run.home.0.preview)(run.path.clone(), asked.clone());
            shown.set(None);
            refused.set(None);
            if !undoing {
                applied.set(None);
            }
            checking.set(true);
            on_busy.call(true);
            spawn(async move {
                let reply = reply.await;
                if undoing || current.peek().as_ref() == Some(&asked) {
                    match reply {
                        Ok(preview) => shown.set(Some(Shown { asked, preview, undoing, again: false })),
                        Err(error) => refused.set(Some(error_detail(&error))),
                    }
                }
                checking.set(false);
                on_busy.call(false);
            });
        }
    });
    let apply = use_callback({
        let run = run.clone();
        move |approved: Shown| {
            if checking() || applying() {
                return;
            }
            applying.set(true);
            on_busy.call(true);
            let reread = run.path.clone();
            let call = Box::pin(run_shown(run.clone(), approved.clone()));
            let reply = call_and_reread(call, run.on_changed, move |ran| matches!(ran, Ran::Done(_)).then_some(reread));
            spawn(async move {
                match reply.await.expect("고치기 작업은 답을 보낸다") {
                    // 고른 것까지 바뀌었으면 보일 것이 없다. 다시 미리 본다.
                    Ran::Changed(_) if !approved.undoing && current.peek().as_ref() != Some(&approved.asked) => shown.set(None),
                    Ran::Changed(preview) => shown.set(Some(Shown { preview, again: true, ..approved })),
                    Ran::Unread(error) => {
                        shown.set(None);
                        refused.set(Some(format!("실행하지 않았다. {}", error_detail(&error))));
                    }
                    Ran::Done(outcome) => {
                        shown.set(None);
                        let done = matches!(&outcome, Ok(done) if done.rc == 0);
                        let preview = approved.preview.clone();
                        applied.set(Some(Applied { outcome, shown: approved }));
                        if done {
                            on_done.call(preview);
                        }
                    }
                }
                applying.set(false);
                on_busy.call(false);
            });
        }
    });

    let locked = checking() || applying();
    // 답을 기다리는 동안 칸과 단추가 꺼져 초점을 잃는다. 끝나면 다음에 누를 자리에 둔다.
    let mut was_locked = use_hook(|| CopyValue::new(false));
    use_effect(use_reactive!(|locked| {
        if was_locked.replace(locked) && !locked {
            restore_focus(&["apply", "undo", "preview", "close"].map(|part| format!("{name}-{part}")));
        }
    }));
    let ask = argv.filter(|_| !locked);
    let now = shown();
    let ready = now.clone().filter(|shown| shown.ready() && !locked);
    let apply_label = now.as_ref().map_or(verb.clone(), |shown| shown.verb(&verb));
    rsx! {
        div { class: "space-y-2",
            div { class: "flex flex-wrap items-center gap-2",
                div { class: "contents",
                      onkeydown: {
                          let ask = ask.clone();
                          // 한글을 짓는 중의 Enter 는 글자를 맺는 것이다.
                          move |event: KeyboardEvent| {
                              if let Some(argv) = ask.clone().filter(|_| event.key() == Key::Enter && !event.is_composing()) {
                                  look.call((argv, false));
                              }
                          }
                      },
                    {children}
                }
                button { r#type: "button", "data-testid": "{name}-preview", disabled: ask.is_none(), class: BUTTON,
                         onclick: move |_| {
                             if let Some(argv) = ask.clone() {
                                 look.call((argv, false));
                             }
                         },
                         "미리 보기" }
            }
            div { role: "status", "aria-live": "polite", class: "space-y-2",
                if checking() {
                    p { class: "text-[11px] text-slate-500", "바뀔 것을 읽는 중" }
                }
                if let Some(shown) = &now {
                    if shown.again {
                        p { "data-testid": "{name}-again", class: "text-red-700", "그 사이 바뀌어 실행하지 않았다. 바뀔 것을 다시 본다" }
                    }
                    pre { "data-testid": "{name}-lines", class: GIVEN, {shown.preview.lines.join("\n")} }
                }
            }
            if let Some(text) = refused() {
                pre { "data-testid": "{name}-refused", role: "alert", class: REFUSED, "{text}" }
            }
            div { class: "flex flex-wrap items-center gap-2",
                button { r#type: "button", "data-testid": "{name}-apply", disabled: ready.is_none(),
                         class: "rounded border border-slate-800 px-2 py-0.5 disabled:opacity-40",
                         onclick: move |_| {
                             if let Some(shown) = ready.clone() {
                                 apply.call(shown);
                             }
                         },
                         "{apply_label}" }
                if applying() {
                    span { role: "status", class: "text-[11px] text-slate-500",
                           "바꾸는 중. 원격까지 올린다. 도는 제출이 있으면 끝나기를 기다린다" }
                }
            }
            if let Some(Applied { outcome, shown }) = applied() {
                FixResult { name, outcome, shown, locked, on_undo: move |undo| look.call((undo, true)) }
            }
        }
    }
}

/// 끝난 것: 엔진의 글, 하지 못한 것, 되돌리기. 고치는 명령의 답이 아니면 출력 그대로다.
#[component]
fn FixResult(name: &'static str, outcome: Outcome, shown: Shown, locked: bool, on_undo: EventHandler<Vec<String>>) -> Element {
    let succeeded = matches!(&outcome, Ok(done) if done.rc == 0);
    let Some(done) = outcome.as_ref().ok().and_then(fix_done) else {
        return rsx! {
            div { "data-testid": "{name}-done", class: "space-y-1",
                if succeeded {
                    p { {renamed_text(&shown.preview.changes)} }
                }
                if matches!(&outcome, Err(error) if error.kind == ErrorKind::Timeout.as_str()) {
                    p { class: "text-red-700", "답이 늦어 기다리기를 그만두었다. 바뀌었는지는 목록에서 확인한다" }
                }
                CommandOutput { outcome: Some(outcome) }
            }
        };
    };
    let left = if succeeded { shown.preview.blocked } else { Vec::new() };
    rsx! {
        div { "data-testid": "{name}-done", role: if succeeded { "status" } else { "alert" }, class: "space-y-1",
            pre { class: if succeeded { GIVEN } else { REFUSED }, {done.lines.join("\n")} }
            if !left.is_empty() {
                p { class: "text-slate-600", "안 한 것" }
                ul { "data-testid": "{name}-left", class: "pl-3 text-[11px] text-red-700",
                    for (id, why) in left {
                        li { key: "{id}", class: "whitespace-pre-wrap break-words", "{id}: {why}" }
                    }
                }
            }
            if let Some(undo) = done.undo {
                button { r#type: "button", "data-testid": "{name}-undo", disabled: locked, class: BUTTON,
                         onclick: move |_| on_undo.call(undo.clone()), "되돌리기" }
            }
        }
    }
}
