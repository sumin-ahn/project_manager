//! 지금 할 수 있는 일 — 명령 출력의 끝과 `pm session` 이 보이는 다음 명령 (ADR-0116).
//!
//! 역할 카드나 스킬을 읽지 않은 세션도 이 줄의 명령만으로 한 주기를 마친다. 엔진이 정할 수 없는 값은 `<…>` 로 비워 둔다. 읽지 못하는 티켓은
//! 그 까닭을 항목으로 내고 나머지를 막지 않는다.

use crate::bootstrap_collect::{unset_repos, VerifyStop};
use crate::cluster_store::{cluster_field, cluster_live_members, CodeTrees, BASE_BRANCH_KEY, BRANCH_KEY};
use crate::ctx::Ctx;
use crate::fs::{exists, is_file, listed_names, read_text};
use crate::halted::{halted, halted_text, no_marks};
use crate::home_docs::{home_rel, marked_docs, spikes, unreadable};
use crate::lease_store::user_name;
use crate::doc_page_store::module_docs;
use crate::paths::{decisions_dir, display, slot_path, task_todo_file, tickets_dir};
use crate::pool_store::Records;
use crate::regression::{any_failed, applied_command, judged, subject, tree_verification, TreeVerificationError};
use crate::regression_store::read_rows;
use crate::integration::{is_integration, Integration};
use crate::session_commit::slot_changes;
use crate::release_run::{integration_sites, release_repos, unfinished_release};
use crate::session_board::{committed_review_stage, front_text, open_work, read_ticket, records_of, review_names, ticket_files, TicketFacts};
use crate::session_harness::harness_for;
use crate::session_previous::{asker_of, offer_text, settled};
use crate::session_steps::{label, step_of, Halt, Member, Place, Step};
use crate::stores::areas_rows;
use crate::submitted_commits::{unreviewed_commits, LooseCommit};
use crate::task_store::read_task_todos;
use crate::ticket_access::distinct_ticket_users;
use crate::ticket_store::sorted_glob;
use crate::worktree_git::SlotGit;
use pm_core::areas_rules::row_get;
use pm_core::body_lint::{empty_sections, has_items};
use pm_core::cluster_rules::ticket_cluster;
use pm_core::design_rules::DesignGap;
use pm_core::exit::{EngineError, PmError};
use pm_core::home_doc_rules::{adr_blank_sections, is_numbered};
use pm_core::review_contract::has_undecided_findings;
use pm_core::review_state::{fixed_but_unconfirmed, implementation_reviews, last_reviews, parse_pm_review_accepted, review_engine_error, review_resolution_input_problem, PM_DIRECT_TIER};
use pm_core::module_rules::only_module;
use pm_core::round_rules::Round;
use pm_core::regression_rules::{last_seconds, short, Verdict};
use pm_core::session_rules::{pm_of, submit_records, quoted_command, subject_particle, NoticeReason, ReviewStage, SessionRole, NOTICE_ASKED, PM_NAME};
use pm_core::shell_render::shlex_quote;
use pm_core::task_rules::todo_parts;
use pm_core::ticket_access::{area_owner_in_use, distinct_area_owners, in_default_view, ViewInputs};
use pm_core::worktree_records::{OpenedBy, SessionRow};
use pm_pycompat::pyjson::JValue;
use pm_pycompat::pyyaml::Value;
use pm_pycompat::width::pad_display;
use std::cell::OnceCell;
use std::path::{Path, PathBuf};

/// 항목이 보이는 자리.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextGroup {
    /// 지금 할 수 있는 일.
    Now,
    /// 멈춘 일.
    Stuck,
}

impl NextGroup {
    fn title(self) -> &'static str {
        match self {
            NextGroup::Now => "지금 할 수 있는 일",
            NextGroup::Stuck => "멈춘 일",
        }
    }
}

/// 항목 하나. `label` 이 비면 글만 보인다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextItem {
    pub group: NextGroup,
    pub label: String,
    pub text: String,
}

impl NextItem {
    /// 종결의 거절 글에 넣는 한 줄.
    pub fn reason(&self) -> String {
        if self.label.is_empty() { self.text.clone() } else { format!("{}: {}", self.label, self.text) }
    }
}

fn now(label: &str, text: String) -> NextItem {
    NextItem { group: NextGroup::Now, label: label.to_string(), text }
}

fn stuck(text: String) -> NextItem {
    NextItem { group: NextGroup::Stuck, label: String::new(), text }
}

/// 이름표의 폭. 가장 긴 것이 `검증 방법 정하기` 다.
pub const LABEL_WIDTH: usize = 16;
/// 이름표 하나가 보이는 줄.
const LINES_PER_LABEL: usize = 3;
const OPEN_LABEL: &str = "PM 으로 열기";
const FILL_LABEL: &str = "본문 채우기";
pub(crate) const WAITING_LABEL: &str = "기다림";
pub(crate) const DEVELOP_LABEL: &str = "구현 맡기기";
/// 리뷰가 되돌린 구현을 맡길 때의 이름표. 명령은 같다.
pub(crate) const FIX_LABEL: &str = "수정 맡기기";
const SUBMIT: &str = "`pm session submit '<제목>'`";
const OTHER: &str = "다른 일";
const DRAFT: &str = "draft";
const CLAIMED: &str = "claimed";
const DONE: &str = "done";
const BLOCKED: &str = "blocked";
const REVIEWER: &str = SessionRole::CodeReviewer.as_str();

/// 부른 세션이 지금 할 수 있는 일. `caller` 가 없으면 등록하지 않은 세션이다.
pub fn next_items(ctx: &Ctx, caller: Option<&SessionRow>) -> Result<Vec<NextItem>, PmError> {
    let Some(row) = caller else { return unregistered_items(ctx) };
    let mut items = Vec::new();
    if row.mail_to > row.read_to {
        items.push(now("메시지 읽기", "`pm session inbox`".into()));
    }
    if row.is_pm() {
        let records = records_of(ctx)?;
        let trees = CodeTrees::new(&ctx.home, ctx.git);
        let mut found = or_stuck(setup_items(ctx));
        found.extend(or_stuck(board_next(ctx, &records, &trees, &row.task).map(|next| next.items)));
        found.extend(or_stuck(release_items(ctx, &records, &trees, row)));
        found.extend(or_stuck(code_items(ctx, &records, &trees, row)));
        found.extend(home_items(ctx, &records, row)?);
        found.extend(or_stuck(halted_items(ctx, &records, &row.task)));
        found.extend(stuck_items(ctx, &records, &row.task));
        for item in found {
            // 한 문서를 읽지 못한 까닭은 한 번만 낸다.
            if !items.contains(&item) {
                items.push(item);
            }
        }
    } else {
        items.extend(role_items(ctx, row)?);
    }
    Ok(items)
}

/// 등록하지 않은 세션과 터미널. 있는 task 마다 여는 명령을 채운다.
fn unregistered_items(ctx: &Ctx) -> Result<Vec<NextItem>, PmError> {
    let records = records_of(ctx)?;
    let mut items: Vec<NextItem> = records
        .tasks
        .iter()
        .map(|task| {
            let open = records.named(&task.name, PM_NAME).is_some_and(|pm| !pm.session.is_empty());
            let state = if open { "다른 세션이 열어 둠" } else { "닫힘" };
            now(OPEN_LABEL, format!("{} ({state}): `pm bootstrap --task {}`", task.name, task.name))
        })
        .collect();
    if items.is_empty() {
        items.push(now(OPEN_LABEL, "`pm bootstrap --task <task>`".into()));
    }
    items.push(now("역할 등록", "`pm session join <이름> --task <task>`".into()));
    Ok(items)
}

/// 오류의 까닭 한 줄.
pub fn reason_line(error: PmError) -> String {
    let text = match error {
        PmError::Reject(text) => text,
        PmError::Engine(error) => error.detail,
    };
    text.trim_start_matches("멈춤: ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 읽지 못한 곳은 그 까닭 하나로 바꾼다. 나머지를 막지 않는다.
fn or_stuck(items: Result<Vec<NextItem>, PmError>) -> Vec<NextItem> {
    items.unwrap_or_else(|error| vec![stuck(reason_line(error))])
}

/// 홈을 새로 받은 PC. 설정과 push 훅은 PC 마다 있어 git 으로 오지 않는다.
fn setup_items(ctx: &Ctx) -> Result<Vec<NextItem>, PmError> {
    let conf = &ctx.home.local_conf;
    let ready = exists(conf).map_err(|error| unreadable(conf, error))?;
    Ok(if ready { Vec::new() } else { vec![now("이 PC 갖추기", "이 PC 의 설정과 push 훅이 없다: `pm config init`".into())] })
}

/// PM 홈의 일. 결정 기록의 빈 절, 검증 방법, 올리지 않은 문서, 쓰던 조사, 할 일.
fn home_items(ctx: &Ctx, records: &Records, row: &SessionRow) -> Result<Vec<NextItem>, PmError> {
    let (mut items, mut blank) = (Vec::new(), Vec::new());
    match listed_names(&decisions_dir(&ctx.home)) {
        Ok(mut names) => {
            names.sort();
            for name in names.iter().filter(|name| is_numbered(name)) {
                let path = decisions_dir(&ctx.home).join(name);
                let shown = home_rel(&ctx.home, &path);
                items.extend(or_stuck(read_text(&path).map_err(|error| unreadable(&path, error).into()).map(|text| {
                    let sections = adr_blank_sections(&text);
                    if sections.is_empty() {
                        return Vec::new();
                    }
                    let id = name.split('-').next().unwrap_or_default();
                    let item = now(FILL_LABEL, format!("ADR-{id} 의 빈 절: {} ({shown}). 채운 뒤 {SUBMIT}", sections.join(", ")));
                    blank.push(shown.clone());
                    vec![item]
                })));
            }
        }
        Err(error) => items.extend(or_stuck(Err(EngineError::from(error).into()))),
    }
    match unset_repos(ctx) {
        Ok(repos) => items.extend(repos.iter().map(|repo| {
            now("검증 방법 정하기", format!("{repo}: `pm config verify {} 'command: <명령>'`. 정하기 전에는 종결과 push 가 멈춘다", shlex_quote(repo)))
        })),
        Err(VerifyStop::Refused(reason)) => items.push(stuck(reason)),
        Err(VerifyStop::Pm(error)) => items.extend(or_stuck(Err(error))),
    }
    for row in areas_rows(&ctx.home)?.iter().filter(|row| row_get(row, "ask").unwrap_or_default().is_empty()) {
        let repo = shlex_quote(row_get(row, "repo").unwrap_or_default());
        items.push(now("확인할 명령 적기", format!("{repo}: `pm config verify {repo} --ask '<명령>'`. 사용자의 확인이 필요한 명령이나 `file:<경로>` 다. 보호 영역의 파일과 폴더도 `file:<경로>` 로 적는다(폴더는 그 아래까지). 없으면 `pm config verify {repo} --ask none`")));
    }
    // 빈 절이 있는 문서는 채운 뒤에 올린다.
    items.extend(or_stuck(marked_docs(ctx, records, row.id).map(|docs| {
        docs.iter().filter(|doc| !blank.contains(doc)).map(|doc| now("문서 올리기", format!("{doc}: {SUBMIT}"))).collect()
    })));
    items.extend(or_stuck(spikes(&ctx.home).map(|spikes| {
        let seal = |name: &str| now("조사 확정", format!("{name}. 사용자가 확인하면: `pm spike seal {name} --user-ack {name}`"));
        spikes.iter().flat_map(|spike| or_stuck(spike.is_draft().map(|draft| if draft { vec![seal(&spike.name)] } else { Vec::new() }))).collect()
    })));
    let task = &row.task;
    items.extend(or_stuck(read_task_todos(&ctx.home, task).map_err(|error| unreadable(&task_todo_file(&ctx.home, task), error).into()).map(|todos| {
        let done = |todo: &JValue| {
            let (id, text) = todo_parts(todo);
            now("할 일", format!("{id}. {text}: `pm config task todo done {task} {id}`"))
        };
        todos.iter().map(done).collect()
    })));
    Ok(items)
}

/// `다른 일` 묶음과 끝줄. 상태와 관계없이 쓰는 명령이다. 역할 세션에는 앞 대화에 묻는 줄만 있고, 물을 수 없으면 비어 있다.
pub fn other_lines(ctx: &Ctx, caller: Option<&SessionRow>) -> Result<Vec<String>, PmError> {
    let records = records_of(ctx)?;
    let ask = caller.and_then(|row| offer_text(ctx, &records, row)).map(|text| line("앞 대화에 묻기", &text));
    if caller.is_some_and(|row| !row.is_pm()) {
        return Ok(ask.map(|ask| vec![OTHER.to_string(), ask]).unwrap_or_default());
    }
    let task = match (caller, records.tasks.as_slice()) {
        (Some(row), _) => row.task.as_str(),
        (None, [only]) => only.name.as_str(),
        (None, _) => "<task>",
    };
    let mut rows = vec![
        ("새 티켓", format!("`pm board new '<제목>' --touches '<경로,…>' --task {task}`")),
        ("고치기", "티켓 `pm board edit`, 결정 기록 `pm adr edit`, log `pm log edit`. 버리기는 `edit` 자리에 `discard`, 되돌리기 `pm undo`".to_string()),
        ("결정 기록", "`pm adr new --title '<제목>' --slug <영문 이름> --summary '<한 줄>'`".to_string()),
        ("설계 조사", "`pm spike new <주제> '<제목>'`".to_string()),
        ("작업 폴더", format!("`pm config alloc <저장소> --task {task} --branch <이름> --from <부모>`")),
        ("이름 바꾸기", "`pm config task rename`, `pm session rename`, `pm board prefix set`, `pm board prefix rename`, `pm board reid`".to_string()),
        ("갱신, 화면", "`pm update`, `pm desktop`".to_string()),
        ("끝낼 때", format!("사용자가 끝내자고 하면 `pm handoff --task {task} --user-ack {task} '<글>'`")),
    ];
    if let Some(me) = caller {
        let open = records.sessions.iter().filter(|row| row.is_pm() && row.task != me.task && !row.session.is_empty());
        let open: Vec<&str> = open.map(|row| row.task.as_str()).collect();
        if let Some(last) = open.last() {
            let to = pm_of(if open.len() == 1 { last } else { "<task>" });
            rows.push(("다른 PM", format!("{} {} 열려 있다. 의견 보내기: `pm session send {to} '<글>'`", open.join(", "), subject_particle(last))));
        }
    }
    let mut lines = vec![OTHER.to_string()];
    lines.extend(ask);
    lines.extend(rows.iter().map(|(label, text)| line(label, text)));
    lines.push("명령의 목록은 `pm --help`, 고르는 기준은 `pm <명령> --help` 에 있다.".to_string());
    Ok(lines)
}

/// PM 홈이 아닌 폴더에서 보이는 줄.
pub fn outside_lines() -> Vec<String> {
    let mut lines = vec!["PM 홈이 아닌 폴더다.".to_string(), NextGroup::Now.title().to_string()];
    lines.extend([("새 홈 만들기", "`pm import --help`"), ("이 PC 의 갱신", "`pm update`"), ("화면", "`pm desktop`")].map(|(label, text)| line(label, text)));
    lines
}

fn line(label: &str, text: &str) -> String {
    if label.is_empty() { format!("  {text}") } else { format!("  {} {text}", pad_display(label, LABEL_WIDTH)) }
}

/// `next_items` 를 5.2절의 꼴로. 같은 이름표는 세 줄까지이고 멈춘 일은 자르지 않는다. 항목이 없으면 비어 있다.
pub fn next_lines(ctx: &Ctx, caller: Option<&SessionRow>) -> Result<Vec<String>, PmError> {
    let items = next_items(ctx, caller)?;
    let mut lines = Vec::new();
    for group in [NextGroup::Now, NextGroup::Stuck] {
        let items: Vec<&NextItem> = items.iter().filter(|item| item.group == group).collect();
        if !items.is_empty() {
            lines.push(group.title().to_string());
        }
        for (index, item) in items.iter().enumerate() {
            let same = |items: &[&NextItem]| items.iter().filter(|other| other.label == item.label).count();
            let before = same(&items[..index]);
            if group == NextGroup::Stuck || before < LINES_PER_LABEL {
                lines.push(line(&item.label, &item.text));
            } else if before == LINES_PER_LABEL {
                lines.push(line(&item.label, &format!("외 {}건", same(&items) - LINES_PER_LABEL)));
            }
        }
    }
    Ok(lines)
}

/// 이 task 의 통합 슬롯에서 아직 보호 브랜치까지 올리지 않은 릴리즈의 (저장소, 판). 원격에 묻지 않는다.
pub fn unfinished_releases(ctx: &Ctx, records: &Records, trees: &CodeTrees, task: &str) -> Result<Vec<(String, String)>, PmError> {
    let mut found = Vec::new();
    for repo in release_repos(&ctx.home)? {
        for site in integration_sites(ctx, records, trees, Some(task), &repo)? {
            found.extend(unfinished_release(ctx, &site)?.map(|version| (repo.clone(), version)));
        }
    }
    Ok(found)
}

fn release_items(ctx: &Ctx, records: &Records, trees: &CodeTrees, row: &SessionRow) -> Result<Vec<NextItem>, PmError> {
    let several = release_repos(&ctx.home)?.len() > 1;
    let item = |(repo, version): (String, String)| {
        let of = if several { format!(" --repo {repo}") } else { String::new() };
        now("진행 중인 릴리즈", format!("`pm release {version}{of}`"))
    };
    Ok(unfinished_releases(ctx, records, trees, &row.task)?.into_iter().map(item).collect())
}

/// 제출이 시험을 도는 역할의 줄에 붙이는 말. 하네스가 오래 도는 명령을 끊는다.
const TEST_TIME: &str = "(시험이 끝날 때까지 기다린다. 시험이 길면 이 명령의 시간 한도를 늘린다)";

/// 지금 할 일을 내거나 막혔을 때의 명령. 기다리는 리뷰는 이름만 보인다.
fn role_items(ctx: &Ctx, row: &SessionRow) -> Result<Vec<NextItem>, PmError> {
    if row.is_previous() {
        return answer_items(ctx, row);
    }
    let (doing, waiting) = row.now_and_waiting();
    let of = |docs: bool| {
        let mut targets: Vec<&str> = Vec::new();
        for work in doing.iter().filter(|work| work.doc.is_some() == docs) {
            if !targets.contains(&work.target()) {
                targets.push(work.target());
            }
        }
        targets.join(" ")
    };
    let mut items = Vec::new();
    let (code, docs) = (of(false), of(true));
    if !code.is_empty() {
        let submit = format!("pm session submit {code}");
        if doing.iter().any(|work| work.role == SessionRole::CodeReviewer.as_str()) {
            let mut judged = true;
            for round in doing.iter().filter_map(|work| work.round.as_deref()) {
                judged &= committed_review_stage(ctx, round)? != ReviewStage::Open;
            }
            items.push(if judged {
                now("대조 제출", format!("배운 점마다 맞음이나 틀림을 적고 `{submit}`"))
            } else {
                now("판정 제출", format!("`{submit}`"))
            });
        } else {
            items.push(now("제출", format!("`{submit}` {TEST_TIME}")));
            items.push(now("먼저 커밋", format!("`{submit} --commit-only`")));
        }
    }
    if !docs.is_empty() {
        items.push(now("반영 제출", format!("`pm session submit {docs}`. 고칠 것이 없으면 `pm session submit {docs} '<까닭>'`")));
    }
    if !items.is_empty() {
        let place = if code.is_empty() { "" } else { "까닭을 라운드에 적고 " };
        items.push(now("막혔을 때", format!("{place}`pm session send pm '<까닭>'`")));
    }
    if !waiting.is_empty() {
        items.push(now("기다리는 리뷰", review_names(&records_of(ctx)?, row, waiting)));
    }
    Ok(items)
}

/// 이어 열린 앞 대화가 할 일. 온 물음을 모두 읽은 뒤에 나오고, 답하면 없다.
fn answer_items(ctx: &Ctx, row: &SessionRow) -> Result<Vec<NextItem>, PmError> {
    let records = records_of(ctx)?;
    let asker = asker_of(&ctx.home, &records, row)?.map(|asker| asker.name.as_str());
    let Some(asker) = asker.filter(|_| row.mail_to <= row.read_to) else { return Ok(Vec::new()) };
    if settled(&ctx.home, &records, row)? {
        return Ok(Vec::new());
    }
    Ok(vec![now(
        "답하기",
        format!("하던 일은 {asker} {} 이어받았다. 이 대화에서 아는 것으로 온 물음에 모아 답한다: `pm session send {asker} '<답>'`. 모르면 모른다고 적는다. 2,000자까지이고 넘으면 나눠 보낸다. 다른 일은 하지 않는다", subject_particle(asker)),
    )])
}

// ── 티켓의 다음 일 ──────────────────────────────────────────────────────

/// 목록에 보이는 티켓과 그 묶음.
struct Viewed {
    id: String,
    title: String,
    cluster: String,
    /// 초안에서 채우지 않은 것과 파일.
    blank: Option<String>,
}

/// 초안에서 채우지 않은 절의 이름과 `touches`.
fn draft_gaps(front: &Value, body: &str) -> Vec<String> {
    let mut gaps = empty_sections(body);
    if !has_items(front.get("touches")) {
        gaps.push("touches".to_string());
    }
    gaps
}

/// 상태 폴더 하나에서 이 task 의 것으로 보이는 티켓들. 읽지 못한 파일은 까닭이다.
fn viewed(ctx: &Ctx, inputs: &ViewInputs, several_users: &OnceCell<bool>, status: &str, folder: PathBuf) -> Result<Vec<Result<Viewed, String>>, PmError> {
    let mut found = Vec::new();
    for path in sorted_glob(&folder, "T-*.md")? {
        let shown = crate::session_board::shown(ctx, &path);
        let (front, body) = match read_ticket(ctx, &path) {
            Ok(read) => read,
            Err(problem) => {
                found.push(Err(problem));
                continue;
            }
        };
        let seen_by = |multi_user: bool| in_default_view(inputs, status, &front, inputs.my_user, multi_user);
        // 사용자가 적히지 않은 티켓만 사용자가 여럿인지에 따라 갈린다. 그때만 끝난 티켓까지 모두 읽는다.
        let mine = match (seen_by(true), seen_by(false)) {
            (Ok(several), Ok(alone)) if several != alone && several_users.get().is_none() => {
                let several = distinct_ticket_users(&ctx.home, ctx.out)? > 1;
                seen_by(*several_users.get_or_init(|| several))
            }
            (several, alone) => if several_users.get() == Some(&true) { several } else { alone },
        };
        match mine {
            Ok(true) => match front.get("id") {
                Some(Value::Str(id)) => {
                    let gaps = if status == DRAFT { draft_gaps(&front, &body) } else { Vec::new() };
                    let blank = (!gaps.is_empty()).then(|| format!("{id} 의 빈 절: {} ({shown})", gaps.join(", ")));
                    found.push(Ok(Viewed { id: id.clone(), title: front_text(&front, "title").unwrap_or_default(), cluster: ticket_cluster(id, Some(&front))?, blank }));
                }
                _ => found.push(Err(format!("{shown} 의 머리말에 번호가 없다. `pm board lint` 로 본다"))),
            },
            Ok(false) => {}
            Err(error) => found.push(Err(format!("{shown} 의 머리말을 읽을 수 없다. {}", error.0))),
        }
    }
    Ok(found)
}

/// 일 하나가 어디까지 갔는가. `BoardNext::items` 와 같은 판정에서 나온다.
pub struct WorkNext {
    /// 묶음의 번호.
    pub id: String,
    /// 번호, 제목, 말. 단계를 정하지 못한 묶음이면 말은 빈 글이다.
    pub tickets: Vec<(String, String, String)>,
    /// 단계를 정하지 못했으면 빈 목록.
    pub members: Vec<Member>,
    pub step: Option<Step>,
    pub begun: bool,
    pub halt: Option<Halt>,
    /// 리뷰 앞의 전체 시험을 기다리기 시작한 때.
    pub testing: Option<String>,
    /// PM 의 다음 일의 이름표.
    pub label: Option<String>,
    /// PM 이 파일을 고치는 중인, 묶음 브랜치를 든 작업 폴더.
    pub by_pm: Option<String>,
}

/// `items` 는 `pm bootstrap` 이 보이는 줄과 차례다. `unread` 는 읽지 못한 까닭이다.
#[derive(Default)]
pub struct BoardNext {
    pub items: Vec<NextItem>,
    pub works: Vec<WorkNext>,
    pub unread: Vec<String>,
}

/// 이 task 의 초안, 열린, 잡은, 막아 둔 티켓들의 다음 일과 단계를 묶음마다. 올리기와 잡기는 맡길 때 함께 한다.
pub fn board_next(ctx: &Ctx, records: &Records, trees: &CodeTrees, task: &str) -> Result<BoardNext, PmError> {
    let areas = areas_rows(&ctx.home)?;
    let user = user_name(&ctx.home, ctx.git, None)?;
    let several_users = OnceCell::new();
    let multi_user = distinct_area_owners(&areas) > 1;
    if multi_user {
        several_users.get_or_init(|| true);
    }
    let inputs = ViewInputs { areas: &areas, my_user: user.as_deref(), my_slot: Some(task), area_owner_in_use: area_owner_in_use(&areas), multi_user };
    let mut next = BoardNext::default();
    // 묶음마다의 항목. 이름표를 고르는 데 쓴다.
    let mut own: Vec<Vec<NextItem>> = Vec::new();
    for status in [CLAIMED, "open", DRAFT, BLOCKED] {
        // 막아 둔 티켓만 남은 묶음도 일이지만 할 일의 줄은 없다.
        let listed = status != BLOCKED;
        for ticket in viewed(ctx, &inputs, &several_users, status, tickets_dir(&ctx.home).join(status))? {
            let Viewed { id, title, cluster, blank } = match ticket {
                Ok(ticket) => ticket,
                Err(problem) => {
                    next.items.extend(listed.then(|| stuck(problem.clone())));
                    next.unread.push(problem);
                    continue;
                }
            };
            let blank = blank.map(|blank| now(FILL_LABEL, blank));
            next.items.extend(blank.clone());
            let at = match next.works.iter().position(|work| work.id == cluster) {
                Some(at) => at,
                None => {
                    let (work, items) = match cluster_work(ctx, records, trees, task, &id, &cluster) {
                        Ok(found) => found,
                        Err(error) => {
                            let problem = reason_line(error);
                            next.unread.push(problem.clone());
                            (WorkNext { halt: Some(Halt::Record), begun: true, ..WorkNext::new(&cluster) }, vec![stuck(problem)])
                        }
                    };
                    if work.members.is_empty() && work.halt.is_some() {
                        next.unread.extend(items.iter().filter(|item| item.group == NextGroup::Stuck).map(|item| item.text.clone()));
                    }
                    let items = if listed { items } else { Vec::new() };
                    next.items.extend(items.iter().cloned());
                    next.works.push(work);
                    own.push(items);
                    next.works.len() - 1
                }
            };
            own[at].extend(blank);
            let work = &mut next.works[at];
            if work.members.is_empty() {
                work.tickets.push((id, title, String::new()));
            }
        }
    }
    for (work, items) in next.works.iter_mut().zip(&own) {
        work.label = label(items, work.step).map(str::to_string);
    }
    Ok(next)
}

/// 이 PM 이 고친 슬롯의 파일과, 이 task 의 슬롯에서 통합 브랜치에 올리지 않은 커밋.
fn code_items(ctx: &Ctx, records: &Records, trees: &CodeTrees, row: &SessionRow) -> Result<Vec<NextItem>, PmError> {
    let mut items = Vec::new();
    for lease in &records.leases {
        let mine: Vec<&String> = lease.editing.iter().filter(|(_, id)| *id == row.id).map(|(path, _)| path).collect();
        let tree = slot_path(&ctx.home, &lease.slot);
        if (mine.is_empty() && lease.session != row.task) || !is_file(&tree.join(".git")).map_err(EngineError::from)? {
            continue;
        }
        if !mine.is_empty() {
            let changed: Vec<String> = slot_changes(ctx.git, &tree)?.into_iter().map(|change| change.path).filter(|path| mine.contains(&path)).collect();
            if !changed.is_empty() {
                items.push(now("코드 올리기", format!("{} 의 {}: {SUBMIT}. 티켓의 일이면 `pm session submit <티켓> '<글>'` {TEST_TIME}", lease.slot, changed.join(", "))));
                continue;
            }
        }
        let Some(branch) = trees.branch(&tree).map_err(EngineError::from)? else { continue };
        if lease.session != row.task || !is_integration(ctx, &lease.repo, &branch)? {
            continue;
        }
        let open = Integration::open(ctx, &tree, &lease.repo, &branch)?;
        if !open.protected && open.has_unsent()? {
            items.push(now("코드 올리기", format!("{} 의 {branch} 에 올리지 않은 커밋이 있다: `pm session submit`", lease.slot)));
        }
    }
    Ok(items)
}

/// 티켓 하나의 자리.
enum Stage {
    /// 설계를 맡길 차례. 까닭이다.
    ToDesign(String),
    /// 낸 설계의 리뷰를 맡길 차례.
    ToReviewDesign,
    /// 구현을 맡길 차례. 까닭이나 난이도다.
    ToDevelop(String),
    /// 제출했고 그 뒤의 리뷰가 없다. `closable` 은 앞의 리뷰를 고친 것이라 종결해도 되는가다.
    ToReview { closable: bool },
    /// 다 내지 않은 리뷰가 있다. 이어 쓸 이름과 까닭이다.
    ToFinishReview { by: String, why: String },
    /// 판정하지 않은 지적이 있다. 리뷰마다의 (라운드 파일, 순번)이다.
    ToDecide(Vec<(String, u64)>),
    /// 리뷰가 끝났고 남은 지적이 없다.
    Ready,
    Blocked(String),
}

/// PM 이 직접 고치는 티켓인가.
fn is_pm_direct(ticket: &TicketFacts) -> bool {
    ticket.tier.as_deref() == Some(PM_DIRECT_TIER)
}

/// 판정하지 않은 지적이 있는, 제출한 리뷰들. 읽을 수 없으면 까닭이다.
fn undecided(ticket: &TicketFacts) -> Result<Vec<(String, u64)>, String> {
    let mut found = Vec::new();
    for review in ticket.submitted_rounds().iter().filter(|round| round.role == SessionRole::CodeReviewer.as_str()) {
        if has_undecided_findings(&ticket.text, review)? {
            found.push((review.file_name.clone(), review.ordinal));
        }
    }
    Ok(found)
}

/// 앞서 한 리뷰가 끝나지 않은 `pm-direct` 티켓. 맡긴 구현이 있으면 되돌려 이어 맡기고, 없으면 PM 이 고친 것을 낸 뒤의 리뷰로 끝낸다. 판정을 적으면 낸 기록이 티켓의
/// 끝이 아니게 되어 다시 낼 차례가 된다. 구현 라운드가 없으면 지적을 낸 이름만 그 지적을 확인할 수 있다.
fn direct_stage(ticket: &TicketFacts, problem: &str) -> Stage {
    let id = &ticket.id;
    let unfinished = "pm-direct 인데 앞서 맡긴 라운드가 끝나지 않았다";
    if ticket.last_submitted(SessionRole::Developer.as_str()).or(ticket.unsent_development()).is_some() {
        return Stage::Blocked(format!("{unfinished}. 이어 맡기려면 `pm board edit {id} --tier normal`. {problem}"));
    }
    if submit_records(&ticket.text).is_empty() {
        return Stage::Blocked(format!("{unfinished}. 고친 것을 낸다: `pm session submit {id} '<글>'`. {problem}"));
    }
    let left = parse_pm_review_accepted(&ticket.text, &ticket.settled_rounds()).ok().and_then(|found| found.accepted.first().map(|(finding, _)| finding.reviewer_ordinal));
    let by = ticket.rounds.iter().find(|round| Some(round.ordinal) == left).and_then(|round| submit_records(&round.text).pop()).map_or(REVIEWER.to_string(), |record| record.by);
    Stage::ToFinishReview { by, why: format!("{id} 는 {unfinished}. {problem}. 더 고친 것이 있으면 `pm session submit {id} '<글>'` 로 낸 뒤") }
}

/// 글을 적고 다 내지 않은 리뷰가 있으면 그것을 이어 내게 한다. 적은 지적이 말없이 사라지지 않는다.
fn unfinished_review(ticket: &TicketFacts) -> Option<Stage> {
    let (round, by) = ticket.unsent_review()?;
    if ticket.reviews_design(round.ordinal) {
        return Some(Stage::ToReviewDesign);
    }
    let judged = !submit_records(&round.text).is_empty();
    let why = if judged { format!("{by} {} 판정까지만 냄", subject_particle(&by)) } else { format!("{} 의 {} 를 내지 않음", ticket.id, round.file_name) };
    // PM 이 고친 것을 내지 않은 티켓에는 리뷰를 맡길 수 없다.
    let unsent = is_pm_direct(ticket) && submit_records(&ticket.text).is_empty();
    Some(if unsent { direct_stage(ticket, &why) } else { Stage::ToFinishReview { by, why } })
}

fn stage(ticket: &TicketFacts) -> Result<Stage, PmError> {
    let rounds = ticket.settled_rounds();
    // 맡길 일이 없는 티켓이다. 앞서 맡겼을 때의 리뷰가 있으면 종결이 그 처분을 보므로 여기서도 본다.
    if is_pm_direct(ticket) {
        return Ok(match (review_resolution_input_problem(&ticket.text, &rounds)?, undecided(ticket)) {
            (Some(_), Ok(reviews)) if !reviews.is_empty() => Stage::ToDecide(reviews),
            (problem, _) => unfinished_review(ticket).unwrap_or_else(|| problem.map_or(Stage::Ready, |problem| direct_stage(ticket, problem.lines().next().unwrap_or_default()))),
        });
    }
    let developer = SessionRole::Developer.as_str();
    let review = ticket.last_submitted(REVIEWER);
    let of_code = review.is_some_and(|review| !ticket.reviews_design(review.ordinal));
    let problem = if of_code { review_resolution_input_problem(&ticket.text, &rounds)? } else { None };
    let settled = of_code && problem.is_none();
    // 마지막 설계 뒤의 구현을 본 리뷰가 있다.
    let reviewed = !implementation_reviews(&rounds).is_empty();
    match undecided(ticket) {
        // 설계를 다시 냈으면 구현이 남아 있어, 정하지 않은 것을 두고 맡길 수 없다.
        _ if settled && !ticket.reviews_design(u64::MAX) => {}
        Ok(reviews) if reviews.is_empty() => {}
        Ok(reviews) => return Ok(Stage::ToDecide(reviews)),
        Err(error) => return Ok(Stage::Blocked(error)),
    }
    let unfinished = unfinished_review(ticket);
    if let Some(Stage::ToReviewDesign) = unfinished {
        return Ok(Stage::ToReviewDesign);
    }
    match ticket.design_gap()? {
        Ok(None) => {}
        // 구현까지 리뷰하고 지적을 모두 푼 티켓은 리뷰하지 않은 설계로 되돌리지 않는다.
        _ if settled && reviewed => {}
        Ok(Some(DesignGap::NotReviewed { .. })) => return Ok(Stage::ToReviewDesign),
        Ok(Some(DesignGap::NoDesign)) => return Ok(Stage::ToDesign("design: required".into())),
        Ok(Some(DesignGap::Reopened { review })) => {
            let repeated = ticket.repeated_at(review)?;
            return Ok(Stage::ToDesign(if repeated.is_empty() { "받아들인 설계 지적이 있음".into() } else { format!("지적 {} 이 두 번 이어 풀리지 않음", repeated.join(", ")) }));
        }
        Err(_) if settled => {}
        Err(problem) => return Ok(Stage::Blocked(problem)),
    }
    if let Some(round) = ticket.unsent_development() {
        return Ok(Stage::ToDevelop(format!("{} 를 내지 않음", round.file_name)));
    }
    // 설계를 다시 냈으면 그 앞의 구현은 새 설계의 것이 아니다.
    let Some(developed) = ticket.last_submitted(developer).filter(|_| !ticket.reviews_design(u64::MAX)) else {
        return Ok(Stage::ToDevelop(format!("tier: {}", ticket.tier.as_deref().unwrap_or("없음"))));
    };
    if let Some(unfinished) = unfinished {
        return Ok(unfinished);
    }
    if review.is_none_or(|review| review.ordinal < developed.ordinal) {
        return Ok(Stage::ToReview { closable: settled && reviewed });
    }
    if settled {
        return Ok(Stage::Ready);
    }
    Ok(match parse_pm_review_accepted(&ticket.text, &rounds) {
        Ok(found) if !found.accepted.is_empty() => {
            let unconfirmed = fixed_but_unconfirmed(&ticket.text, &rounds).map_err(review_engine_error)?;
            if !unconfirmed.is_empty() {
                return Ok(Stage::ToFinishReview { by: REVIEWER.to_string(), why: format!("{} 의 고친 지적 {} 를 확인한 리뷰가 없음", ticket.id, unconfirmed.join(", ")) });
            }
            Stage::ToDevelop(format!("받아들인 지적 {}건", found.accepted.len()))
        }
        // 마지막 리뷰의 판정을 읽을 수 없다. 다시 낸 리뷰가 그것을 대신한다.
        Ok(_) => Stage::ToFinishReview { by: REVIEWER.to_string(), why: problem.and_then(|problem| problem.lines().next().map(str::to_string)).unwrap_or_default() },
        Err(error) => Stage::Blocked(error.to_string()),
    })
}

/// 리뷰가 본 구현인가. 다시 맡기면 고치는 일이다.
fn is_returned(ticket: &TicketFacts) -> bool {
    !implementation_reviews(&ticket.settled_rounds()).is_empty()
}

/// 자리마다의 단계와 글.
fn place(ticket: &TicketFacts, stage: &Stage) -> Place {
    let of = |step: Step, doing: &'static str, waiting: &'static str| Place { step, doing, waiting };
    let sent = |role: SessionRole| ticket.last_submitted(role.as_str()).is_some();
    match stage {
        Stage::ToDesign(_) if sent(SessionRole::Architect) => of(Step::Design, "설계 고치는 중", "설계 고칠 차례"),
        Stage::ToDesign(_) => of(Step::Design, "설계 중", "설계 차례"),
        Stage::ToReviewDesign => of(Step::Design, "설계 확인 중", "설계 확인 차례"),
        Stage::ToDevelop(_) if is_returned(ticket) => of(Step::Build, "고치는 중", "고칠 차례"),
        Stage::ToDevelop(_) => of(Step::Build, "구현 중", "구현 차례"),
        Stage::Ready if is_pm_direct(ticket) && submit_records(&ticket.text).is_empty() => of(Step::Build, "구현 중", "구현 차례"),
        Stage::ToReview { closable: false } | Stage::ToFinishReview { .. } => of(Step::Review, "리뷰 중", "리뷰 차례"),
        Stage::ToDecide(_) => of(Step::Review, "리뷰 중", "지적 정할 차례"),
        Stage::ToReview { closable: true } | Stage::Ready => of(Step::Merge, "리뷰 중", "합칠 차례"),
        Stage::Blocked(_) => {
            let last = ticket.rounds.iter().filter(|round| is_written(round)).max_by_key(|round| round.ordinal);
            match last {
                Some(round) if round.role == SessionRole::Architect.as_str() => of(Step::Design, "설계 고치는 중", "멈춤"),
                Some(round) if round.role == REVIEWER && ticket.reviews_design(round.ordinal) => of(Step::Design, "설계 확인 중", "멈춤"),
                Some(round) if round.role == REVIEWER => of(Step::Review, "리뷰 중", "멈춤"),
                _ => of(Step::Build, "고치는 중", "멈춤"),
            }
        }
    }
}

/// 글을 적었거나 낸 라운드인가.
fn is_written(round: &Round) -> bool {
    !round.pending || !submit_records(&round.text).is_empty()
}

fn member_of(records: &Records, task: &str, ticket: &TicketFacts, stage: &Stage) -> Member {
    let own: Vec<&str> = open_work(records, task).filter(|(_, work)| work.ticket.as_deref() == Some(&ticket.id)).map(|(_, work)| work.role.as_str()).collect();
    let written = |role: SessionRole| ticket.rounds.iter().any(|round| round.role == role.as_str() && is_written(round));
    Member {
        id: ticket.id.clone(),
        title: ticket.title.clone(),
        place: place(ticket, stage),
        roles: own.iter().filter(|role| **role != SessionRole::Researcher.as_str()).map(|role| role.to_string()).collect(),
        blocked: !is_live(&ticket.status),
        designed: written(SessionRole::Architect),
        reviewed: !is_pm_direct(ticket) || written(SessionRole::CodeReviewer),
        begun: !own.is_empty() || ticket.rounds.iter().any(is_written) || !submit_records(&ticket.text).is_empty(),
    }
}

/// 다음 일을 정하는 상태인가. 막아 둔 티켓은 아니다.
fn is_live(status: &str) -> bool {
    matches!(status, DRAFT | "open" | CLAIMED | DONE)
}

fn new_cluster_item(id: &str, task: &str) -> NextItem {
    now("묶음 만들기", format!("{id} 의 묶음에 브랜치가 없다: `pm board cluster new <묶음 이름> --tickets {id} --task {task}`"))
}

/// 티켓을 이 task 가 잡게 하는 명령들. 이미 잡은 것이면 비어 있다.
fn claim_steps(ticket: &str, status: &str, task: &str) -> Vec<String> {
    let first = match status {
        CLAIMED => return Vec::new(),
        DRAFT => Some(format!("`pm board promote {ticket}`")),
        DONE => Some(reopen_step(ticket)),
        _ => None,
    };
    first.into_iter().chain([format!("`pm board claim {ticket} --task {task}`")]).collect()
}

fn reopen_step(ticket: &str) -> String {
    format!("`pm board reopen {ticket} --reason '<사유>'`")
}

/// 앞에 할 명령들을 다음 명령에 잇는 글.
fn after(steps: &[String]) -> String {
    if steps.is_empty() { String::new() } else { format!("{} 뒤에 ", steps.join(", ")) }
}

/// 묶음 하나의 다음 일. 할 일 목록과 종결의 거절이 같은 줄을 낸다. `직접 고치기` 와 `종결` 은 `items` 에 들지 않는다.
#[derive(Default)]
pub struct ClusterNext {
    pub items: Vec<NextItem>,
    /// 리뷰와 라운드가 종결을 막지 않는다. 완료 조건, 소유, 커밋하지 않은 변경은 종결이 따로 본다.
    pub closable: bool,
    /// PM 이 직접 고칠 수 있는 첫 티켓의 (번호, 상태).
    direct: Option<(String, String)>,
    /// 종결의 까닭과 먼저 할 명령들.
    why: &'static str,
    before: Vec<String>,
    /// 지금 내용의 전체 시험이 실패했다.
    failed: Option<NextItem>,
    /// 묶음 브랜치를 든 폴더. 없으면 이 task 의 다른 슬롯이다.
    tree: Option<PathBuf>,
    /// 티켓마다의 자리. 읽지 못한 티켓이 있으면 비어 있다.
    pub members: Vec<Member>,
    pub halt: Option<Halt>,
    /// 리뷰 앞의 전체 시험을 기다리기 시작한 때.
    pub testing: Option<String>,
    /// 묶음 브랜치를 든 폴더.
    held: Option<PathBuf>,
}

/// 묶음의 다음 일을 정하는 한 자리.
pub fn cluster_next(ctx: &Ctx, records: &Records, trees: &CodeTrees, task: &str, cluster: &str) -> Result<ClusterNext, PmError> {
    let mut next = ClusterNext::default();
    let waiting: Vec<_> = records.leases.iter().flat_map(|lease| &lease.waiting).filter(|waiting| waiting.cluster == cluster).collect();
    next.testing = waiting.first().map(|waiting| waiting.since.clone());
    next.items.extend(waiting.iter().map(|waiting| now(WAITING_LABEL, format!("{cluster}. 리뷰 앞의 전체 시험이 도는 중. 거두려면 `pm session end {} --force`", waiting.name))));
    if next.testing.is_some() {
        return with_members(ctx, records, task, cluster, next);
    }
    // 묶음 브랜치를 든 폴더가 없으면 맡길 때 고른다. 모듈은 이 task 의 다른 슬롯에서 본다.
    let held = trees.holding(cluster, ctx.out).map_err(EngineError::from)?.ok();
    next.held = held.as_ref().map(|(tree, _)| tree.clone());
    // 멈춘 재배치나 합침이 먼저다. `halted_items` 와 종결이 그 글을 낸다.
    if let Some((tree, _)) = &held {
        if !no_marks(tree)? && halted(&SlotGit::new(ctx.git, ctx.env, tree)?)?.is_some() {
            next.halt = Some(Halt::Conflict);
            return with_members(ctx, records, task, cluster, next);
        }
    }
    next.tree = held.as_ref().map(|(tree, _)| tree.clone()).or_else(|| records.leases.iter().find(|lease| lease.session == task).map(|lease| slot_path(&ctx.home, &lease.slot)));
    let tickets = read_members(ctx, cluster)?;
    next_of(ctx, records, task, cluster, held, next, tickets)
}

fn read_members(ctx: &Ctx, cluster: &str) -> Result<Vec<Result<TicketFacts, String>>, PmError> {
    let members = cluster_live_members(&ctx.home, cluster, ctx.out)?;
    let mut tickets = members.iter().map(|member| TicketFacts::load(ctx, member)).collect::<Result<Vec<_>, _>>()?;
    for ticket in tickets.iter_mut().flatten() {
        ticket.trust_committed_verdicts(ctx)?;
    }
    Ok(tickets)
}

/// 티켓의 할 일을 내지 않는 묶음(`next`)에 티켓마다의 자리만 더한다.
fn with_members(ctx: &Ctx, records: &Records, task: &str, cluster: &str, next: ClusterNext) -> Result<ClusterNext, PmError> {
    let seen = next_of(ctx, records, task, cluster, None, ClusterNext::default(), read_members(ctx, cluster)?)?;
    Ok(ClusterNext { members: seen.members, halt: next.halt.or(seen.halt), ..next })
}

/// 읽은 티켓들로 정한 묶음의 다음 일. `held` 는 묶음 브랜치를 든 폴더다. 그것이 없으면 git 을 부르지 않는다.
pub fn next_of(ctx: &Ctx, records: &Records, task: &str, cluster: &str, held: Option<(PathBuf, String)>, mut next: ClusterNext, members: Vec<Result<TicketFacts, String>>) -> Result<ClusterNext, PmError> {
    let researcher = SessionRole::Researcher.as_str();
    let working = |ticket: &str| open_work(records, task).any(|(_, work)| work.ticket.as_deref() == Some(ticket) && work.role != researcher);
    let (mut tickets, mut stages) = (Vec::new(), Vec::new());
    for member in members {
        let ticket = match member {
            Ok(ticket) => ticket,
            Err(problem) => {
                next.items.push(stuck(problem));
                (next.members, next.halt) = (Vec::new(), Some(Halt::Record));
                return Ok(next);
            }
        };
        let unfilled = || Ok::<bool, PmError>(ticket.status == DRAFT && !draft_gaps(ticket.front(), &read_ticket(ctx, &ticket.path).map_err(PmError::Reject)?.1).is_empty());
        let idle = !working(&ticket.id) && is_live(&ticket.status) && !unfilled()?;
        let stage = stage(&ticket)?;
        next.members.push(member_of(records, task, &ticket, &stage));
        if matches!(stage, Stage::Blocked(_)) {
            next.halt = Some(Halt::Record);
        }
        if !idle {
            stages.push(None);
        } else {
            next.items.extend(ticket_items(ctx, records, &ticket, &stage, next.tree.as_deref())?);
            // 구현 라운드가 있는 티켓은 PM 이 고쳐 내도 그 라운드가 남는다.
            let to_make = matches!(stage, Stage::ToDevelop(_)) && ticket.last_round(SessionRole::Developer.as_str()).is_none();
            if next.direct.is_none() && (to_make || (matches!(stage, Stage::Ready) && is_pm_direct(&ticket) && submit_records(&ticket.text).is_empty())) {
                next.direct = Some((ticket.id.clone(), ticket.status.clone()));
            }
            stages.push(Some(stage));
        }
        tickets.push(ticket);
    }
    let all = |wanted: &dyn Fn(&Stage) -> bool| !stages.is_empty() && stages.iter().all(|stage| stage.as_ref().is_some_and(wanted));
    let ready = all(&|stage| matches!(stage, Stage::Ready));
    next.closable = all(&|stage| matches!(stage, Stage::Ready | Stage::ToReview { closable: true }));
    let assigned: Vec<&TicketFacts> = tickets.iter().filter(|ticket| !is_pm_direct(ticket)).collect();
    let loose = match &held {
        Some((tree, branch)) if next.closable => loose_since_review(ctx, records, cluster, tree, branch)?,
        _ => Vec::new(),
    };
    next.closable &= loose.is_empty();
    if !loose.is_empty() {
        for member in next.members.iter_mut().filter(|member| member.place.step == Step::Merge) {
            member.place = Place { step: Step::Review, doing: "리뷰 중", waiting: "리뷰 차례" };
        }
    }
    next.why = match (assigned.is_empty(), ready) {
        (true, _) => "PM 이 직접 고치는 티켓뿐이다. 고친 것을 `pm session submit <티켓> '<글>'` 로 낸 뒤",
        (_, true) => "리뷰가 끝났고 남은 지적이 없음:",
        (_, false) => "리뷰의 지적을 모두 고쳐 냄:",
    };
    next.before = tickets.iter().filter(|ticket| ticket.status != DONE).flat_map(|ticket| claim_steps(&ticket.id, &ticket.status, task)).collect();
    // 맡길 리뷰의 (이름, 까닭).
    let half = stages.iter().flatten().find_map(|stage| if let Stage::ToFinishReview { by, why } = stage { Some((by, why)) } else { None });
    let review = if !loose.is_empty() {
        let more = if loose.len() > SHOWN_COMMITS { format!(" 외 {}개", loose.len() - SHOWN_COMMITS) } else { String::new() };
        let shas: Vec<String> = loose.iter().take(SHOWN_COMMITS).map(|commit| format!("{} \"{}\"", short(&commit.sha), commit.subject)).collect();
        Some((REVIEWER, format!("제출을 거치지 않은 커밋 {}{more} 가 있음", shas.join(", "))))
    } else if let Some((by, why)) = half {
        // 구현이나 설계가 남은 티켓이 있으면 그것이 먼저다.
        all(&|stage| matches!(stage, Stage::Ready | Stage::ToReview { .. } | Stage::ToFinishReview { .. } | Stage::ToDecide(_))).then(|| (by.as_str(), why.clone()))
    } else if !ready && all(&|stage| matches!(stage, Stage::Ready | Stage::ToReview { .. })) {
        Some((REVIEWER, format!("구현 {}건이 모두 제출됨", assigned.len())))
    } else {
        None
    };
    if let Some((tree, _)) = held.as_ref().filter(|_| review.is_some() || next.closable) {
        next.failed = failed_tests(ctx, records, cluster, tree, &tickets)?;
        if next.failed.is_some() {
            next.halt = Some(Halt::TestsFailed);
        }
    }
    if let Some((name, why)) = review {
        // 리뷰는 잡은 티켓에만 맡긴다.
        let steps: Vec<String> = assigned.iter().flat_map(|ticket| claim_steps(&ticket.id, &ticket.status, task)).collect();
        let joined = if steps.is_empty() { ": ".to_string() } else { format!(". {}", after(&steps)) };
        next.items.push(next.failed.clone().unwrap_or_else(|| now("리뷰 맡기기", format!("{cluster}. {why}{joined}`pm session assign {name} {cluster} '<글>'`"))));
    }
    Ok(next)
}

/// 티켓 하나의 자리에서 할 일. 묶음으로 하는 리뷰와 종결은 들지 않는다.
fn ticket_items(ctx: &Ctx, records: &Records, ticket: &TicketFacts, stage: &Stage, tree: Option<&Path>) -> Result<Vec<NextItem>, PmError> {
    let id = &ticket.id;
    // 열린 티켓과 초안은 맡길 때 잡는다.
    let before = if ticket.status == DONE { after(&[reopen_step(id)]) } else { String::new() };
    Ok(match stage {
        Stage::ToDevelop(_) | Stage::ToDesign(_) if ticket.tier.is_none() => vec![now("난이도 정하기", format!("{id}: `pm board edit {id} --tier <normal|hard>`"))],
        Stage::ToDevelop(why) => vec![now(if is_returned(ticket) { FIX_LABEL } else { DEVELOP_LABEL }, format!("{id} ({why}): {before}`pm session assign {} {id} '<글>'`", developer_for(ctx, records, ticket, tree)?))],
        Stage::ToDesign(why) => {
            // 파일이 한 모듈에 들면 그 모듈을 아는 세션이 설계한다.
            let name = developer_for(ctx, records, ticket, tree)?;
            let command = if name == SessionRole::Developer.as_str() { format!("{} {id}", SessionRole::Architect.as_str()) } else { format!("{name} {id} --design") };
            vec![now("설계 맡기기", format!("{id} ({why}): {before}`pm session assign {command} '<글>'`"))]
        }
        Stage::ToReviewDesign => vec![now("설계 리뷰 맡기기", format!("{id}: {before}`pm session assign {} {id} --design '<글>'`", ticket.unsent_design_review().map_or(REVIEWER.to_string(), |(_, name)| name)))],
        // 마지막 리뷰 하나면 순번이 없는 명령이 그 리뷰의 양식을 낸다.
        Stage::ToDecide(reviews) if last_reviews(&ticket.rounds).iter().map(|review| review.ordinal).eq(reviews.iter().map(|(_, ordinal)| *ordinal)) && reviews.len() == 1 => {
            vec![now("지적 정하기", format!("{id}: `pm board review disposition-template --ticket {id}`"))]
        }
        Stage::ToDecide(reviews) => {
            reviews.iter().map(|(file, ordinal)| now("지적 정하기", format!("{id} 의 {file}: `pm board review disposition-template --ticket {id} --ordinal {ordinal}`"))).collect()
        }
        Stage::Blocked(problem) if problem.starts_with(id) => vec![stuck(problem.clone())],
        Stage::Blocked(problem) => vec![stuck(format!("{id}. {problem}"))],
        Stage::ToReview { .. } | Stage::ToFinishReview { .. } | Stage::Ready => Vec::new(),
    })
}

/// 줄 하나에 적는 커밋의 수.
const SHOWN_COMMITS: usize = 3;

/// 마지막 리뷰가 보지 않은, 제출을 거치지 않은 커밋. 바탕은 종결과 같고 원격에 가지 않는다. 바탕이 없으면(새 저장소) 보지 않는다.
fn loose_since_review(ctx: &Ctx, records: &Records, cluster: &str, tree: &Path, branch: &str) -> Result<Vec<LooseCommit>, PmError> {
    let (Some(lease), Some(base)) = (records.lease_at(&ctx.home, tree)?, cluster_field(&ctx.home, cluster, BASE_BRANCH_KEY, ctx.out)?) else { return Ok(Vec::new()) };
    let Some(base) = Integration::open(ctx, tree, &lease.repo, &base)?.base()? else { return Ok(Vec::new()) };
    unreviewed_commits(ctx, tree, cluster, &base, branch)?.map_err(PmError::Reject)
}

/// 지금 내용의 전체 시험이 실패한 기록이 있으면 멈춘 일 한 줄. 시험할 것을 정할 수 없으면 기록도 없는 것이다.
fn failed_tests(ctx: &Ctx, records: &Records, cluster: &str, tree: &Path, tickets: &[TicketFacts]) -> Result<Option<NextItem>, PmError> {
    if !any_failed(ctx, cluster)? {
        return Ok(None);
    }
    let Ok(subject) = subject(ctx, tree, "HEAD")? else { return Ok(None) };
    let Verdict::Failed(row) = judged(ctx, &subject)? else { return Ok(None) };
    let (fix, again) = match tickets.iter().find(|ticket| !is_pm_direct(ticket)) {
        Some(ticket) => {
            let before = if ticket.status == DONE { after(&[reopen_step(&ticket.id)]) } else { String::new() };
            (format!("{before}`pm session assign {} {} '<글>'`", developer_for(ctx, records, ticket, Some(tree))?, ticket.id), format!("`pm session assign qa {cluster} '<글>'`"))
        }
        None => ("고친 뒤 `pm session submit <티켓> '<글>'`".to_string(), format!("`pm board regression run --cwd {} --after-failure '<까닭>'`", shlex_quote(&display(tree)))),
    };
    Ok(Some(stuck(format!("{cluster}. 전체 시험이 실패했다: `{}` 종료 {} ({}). 고치려면 {fix}, 코드 밖의 원인이면 {again}", row.command, row.rc, row.commit_text()))))
}

impl WorkNext {
    fn new(cluster: &str) -> WorkNext {
        WorkNext { id: cluster.to_string(), tickets: Vec::new(), members: Vec::new(), step: None, begun: false, halt: None, testing: None, label: None, by_pm: None }
    }
}

/// 묶음 하나의 단계와 할 일 목록에 보이는 항목들. `first` 는 그 묶음의 티켓이다.
fn cluster_work(ctx: &Ctx, records: &Records, trees: &CodeTrees, task: &str, first: &str, cluster: &str) -> Result<(WorkNext, Vec<NextItem>), PmError> {
    if cluster_field(&ctx.home, cluster, BRANCH_KEY, ctx.out)?.is_none() {
        return Ok((WorkNext::new(cluster), vec![new_cluster_item(first, task)]));
    }
    let next = cluster_next(ctx, records, trees, task, cluster)?;
    let lease = next.held.as_deref().map(|tree| records.lease_at(&ctx.home, tree)).transpose()?.flatten();
    let pm = records.named(task, PM_NAME).map(|pm| pm.id);
    let by_pm = lease.filter(|lease| lease.editing.iter().any(|(_, id)| Some(*id) == pm)).map(|lease| lease.slot.clone());
    let unread = next.members.is_empty() && next.halt.is_some();
    let work = WorkNext {
        tickets: next.members.iter().map(|member| (member.id.clone(), member.title.clone(), member.text().to_string())).collect(),
        step: step_of(&next.members, next.testing.is_some()),
        begun: unread || next.testing.is_some() || by_pm.is_some() || next.members.iter().any(|member| member.begun),
        members: next.members,
        halt: next.halt,
        testing: next.testing,
        by_pm,
        ..WorkNext::new(cluster)
    };
    let tree = next.tree.as_deref();
    let mut items = next.items;
    if let Some((ticket, status)) = &next.direct {
        items.push(now("직접 고치기", direct_steps(ctx, records, trees, task, cluster, ticket, status, tree)?));
    }
    if next.closable {
        let close = || Ok::<NextItem, PmError>(now("종결", format!("{cluster}. {} {}`pm finish --cluster {cluster} --task {task} --why '<까닭>'`{}", next.why, after(&next.before), finish_time(ctx, tree)?)));
        items.push(next.failed.clone().map_or_else(close, Ok)?);
    }
    Ok((work, items))
}

/// PM 이 맡기지 않고 스스로 고칠 때의 명령들. 아직 하지 않은 것만 차례로 보인다.
#[allow(clippy::too_many_arguments)]
fn direct_steps(ctx: &Ctx, records: &Records, trees: &CodeTrees, task: &str, cluster: &str, ticket: &str, status: &str, tree: Option<&Path>) -> Result<String, PmError> {
    let branch = cluster_field(&ctx.home, cluster, BRANCH_KEY, ctx.out)?.unwrap_or_default();
    let mut steps = claim_steps(ticket, status, task);
    let holds = |tree: &Path| Ok::<bool, PmError>(trees.branch(tree).map_err(EngineError::from)?.as_deref() == Some(&branch));
    match tree {
        None => steps.push(format!("`pm config alloc <저장소> --task {task}`")),
        Some(tree) if is_file(&tree.join(".git")).map_err(EngineError::from)? && !holds(tree)? => {
            let slot = records.lease_at(&ctx.home, tree)?.map_or("<작업 폴더>", |lease| lease.slot.as_str());
            steps.push(format!("`pm worktree switch {slot} {branch}`"));
        }
        Some(_) => {}
    }
    let before = after(&steps);
    let place = tree.map(|tree| records.lease_at(&ctx.home, tree)).transpose()?.flatten().map_or("작업 폴더", |lease| lease.slot.as_str());
    Ok(format!("{ticket}. 맡기지 않고 PM 이 하려면 {before}{place} 에서 고치고 `pm session submit {ticket} '<글>'`"))
}

/// 종결의 전체 시험이 도는 동안 하네스가 명령을 끊지 않게 하는 글. 시험이 없는 저장소면 비어 있다.
fn finish_time(ctx: &Ctx, tree: Option<&Path>) -> Result<String, PmError> {
    let resolved = match tree.map(|tree| tree_verification(ctx, tree)).transpose() {
        Ok(judged) => judged.and_then(|judged| judged.resolved),
        Err(TreeVerificationError::Pm(error)) => return Err(error),
        // 틀린 폴더나 값은 종결이 까닭을 낸다.
        Err(_) => None,
    };
    let Some(command) = applied_command(resolved.as_ref()) else { return Ok(String::new()) };
    let last = last_seconds(&read_rows(&ctx.home)?, command).map(|seconds| format!(" 지난번 {seconds}초.")).unwrap_or_default();
    Ok(format!(" (전체 시험이 돌면 끝날 때까지 기다린다.{last} 시험이 길면 이 명령의 시간 한도를 늘린다)"))
}

/// 고칠 파일이 모두 한 모듈의 것이면 그 모듈의 Developer, 아니면 범용이다.
fn developer_for(ctx: &Ctx, records: &Records, ticket: &TicketFacts, tree: Option<&Path>) -> Result<String, PmError> {
    let general = SessionRole::Developer.as_str();
    let Some(tree) = tree else { return Ok(general.to_string()) };
    let Some(lease) = records.lease_at(&ctx.home, tree)? else { return Ok(general.to_string()) };
    let docs = module_docs(&ctx.home)?.docs;
    let (files, _) = ticket_files(ctx, ticket, &lease.repo, tree)?;
    Ok(only_module(&docs, &lease.repo, &files).map_or(general.to_string(), |doc| format!("{general}-{}", doc.name)))
}

/// 이 task 의 슬롯에서 멈춘 재배치와 합침.
fn halted_items(ctx: &Ctx, records: &Records, task: &str) -> Result<Vec<NextItem>, PmError> {
    let mut items = Vec::new();
    for lease in records.leases.iter().filter(|lease| lease.session == task) {
        let tree = slot_path(&ctx.home, &lease.slot);
        if !is_file(&tree.join(".git")).map_err(EngineError::from)? {
            continue;
        }
        if no_marks(&tree)? {
            continue;
        }
        let git = SlotGit::new(ctx.git, ctx.env, &tree)?;
        if let Some(found) = halted(&git)? {
            let text = halted_text(ctx, &git, &lease.slot, &found)?;
            items.push(stuck(format!("{}. {}", lease.slot, text.lines().map(str::trim).collect::<Vec<_>>().join(" "))));
        }
    }
    Ok(items)
}

/// PM 에게 알린 까닭이 남아 있는 일. 되묻기만 한 것은 아직 멈춘 일이 아니다.
fn stuck_items(ctx: &Ctx, records: &Records, task: &str) -> Vec<NextItem> {
    open_work(records, task)
        .filter_map(|(row, work)| {
            let reason = work.notice.as_deref().filter(|notice| *notice != NOTICE_ASKED).and_then(NoticeReason::from_notice)?;
            let open = harness_for(ctx, &row.harness).ok().filter(|_| row.opened_by == OpenedBy::Pm).and_then(|harness| harness.open_command(row));
            let open = open.map(|command| format!(". 사용자가 {} 로 열어 본다", quoted_command(&command))).unwrap_or_default();
            Some(stuck(format!("{} {}. {}{open}", work.target(), row.name, reason.describe())))
        })
        .collect()
}

#[cfg(test)]
#[path = "session_next_tests.rs"]
mod tests;
