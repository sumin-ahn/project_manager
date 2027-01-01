//! 티켓의 거르기, 묶음, 명령과 고치는 명령의 답 (T-1211).

use pm_manager_model::{bulk_argv, edit_argv, shown_tickets, ticket_form, ticket_groups, BulkFix, StateFilter, TicketDocument, TicketForm, TicketRow, TicketsDocument};

fn rows() -> Vec<TicketRow> {
    serde_json::from_str::<TicketsDocument>(include_str!("fixtures/ticket-list.sample.json")).expect("시험 자료").tickets
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

/// 상태로 거르고, 글은 빈칸으로 나눈 것이 모두 든 줄만 남는다. 지난 번호로도 찾는다.
#[test]
fn rows_are_filtered_by_state_and_words() {
    let found = |state, text: &str| shown_tickets(&rows(), state, text).into_iter().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(found(StateFilter::Live, ""), ["T-0420", "T-0421", "T-0422", "T-0430"]);
    assert_eq!(found(StateFilter::All, "").len(), 6);
    assert_eq!(found(StateFilter::Only("discarded"), ""), ["T-0418"]);
    assert_eq!(found(StateFilter::Live, " 결제  c-PAY "), ["T-0420", "T-0422"]);
    assert_eq!(found(StateFilter::Live, "결제 UI"), ["T-0420"]);
    assert_eq!(found(StateFilter::Live, "t-0042"), ["T-0421"]);
    assert!(found(StateFilter::Live, "결제 API").is_empty());
    let reads: Vec<bool> = StateFilter::CHOICES.iter().map(|choice| choice.reads_ended()).collect();
    assert_eq!(reads, [false, true, false, false, false, false, true, true]);
    for choice in StateFilter::CHOICES {
        assert_eq!(StateFilter::from_label(choice.label()), Some(choice));
    }
}

/// 이 PC 의 task 가 그 차례로 앞이다. 사용자의 이름은 둘 이상일 때만 붙는다.
#[test]
fn groups_follow_the_tasks_of_this_computer() {
    let names = |rows: &[TicketRow], tasks: &[&str]| ticket_groups(rows, &texts(tasks)).into_iter().map(|(name, rows)| (name, rows.len())).collect::<Vec<_>>();
    let mut rows = rows();
    assert_eq!(names(&rows, &["coupon", "demo"]), [("coupon".to_string(), 1), ("demo".to_string(), 5)]);
    assert_eq!(names(&rows, &["demo"]), [("demo".to_string(), 5), ("coupon".to_string(), 1)]);
    rows[0].task = String::new();
    rows[0].user = String::new();
    assert_eq!(names(&rows, &[]), [("coupon".to_string(), 1), ("demo".to_string(), 4), ("task 없음".to_string(), 1)]);
    rows[1].user = "lee".to_string();
    assert_eq!(names(&rows, &["demo"]), [("kim/demo".to_string(), 3), ("lee/demo".to_string(), 1), ("kim/coupon".to_string(), 1), ("task 없음".to_string(), 1)]);
}

/// 사람이 친 글은 `--이름=값` 한 낱말이거나 `--` 뒤에 있다. 꼭 적을 칸이나 고른 것이 비면 명령이 없다.
#[test]
fn what_a_person_typed_stays_inside_its_option() {
    let ids = texts(&["T-0421", "T-0430"]);
    let built = |fix: BulkFix| bulk_argv(&ids, &fix);
    assert_eq!(built(BulkFix::Move { task: "coupon".into() }), Some(texts(&["board", "edit", "T-0421", "T-0430", "--move-to=coupon"])));
    let discard = |reason: &str, into: &str| built(BulkFix::Discard { reason: reason.into(), into: into.into() });
    assert_eq!(discard(" --force ", ""), Some(texts(&["board", "discard", "T-0421", "T-0430", "--reason=--force"])));
    assert_eq!(discard("합침", " T-0001 ,, T-0002,T-0001"), Some(texts(&["board", "discard", "T-0421", "T-0430", "--into=T-0001,T-0002", "--reason=합침"])));
    assert_eq!(built(BulkFix::Reopen { reason: "필요함".into() }), Some(texts(&["board", "reopen", "T-0421", "T-0430", "--reason=필요함"])));
    let prefix = |prefix: &str| built(BulkFix::Prefix { prefix: prefix.into() });
    assert_eq!(prefix(" pay "), Some(texts(&["board", "prefix", "set", "--", "pay", "T-0421", "T-0430"])));
    assert_eq!(prefix("  "), Some(texts(&["board", "prefix", "set", "--", "none", "T-0421", "T-0430"])));
    assert_eq!((discard("  ", "T-0001"), built(BulkFix::Move { task: String::new() }), built(BulkFix::Reopen { reason: " ".into() })), (None, None, None));
    assert_eq!(bulk_argv(&[], &BulkFix::Move { task: "coupon".into() }), None);
}

/// 바뀐 칸만, 목록은 더하고 뺀 것만 보낸다. 고칠 파일이 없다는 표시는 빈 칸이다.
#[test]
fn only_changed_fields_are_sent() {
    let row = &rows()[1];
    let form = ticket_form(row);
    assert_eq!(form, TicketForm { title: "쿠폰 만료 문구".into(), task: "demo".into(), depends: "T-0419".into(), touches: "crates, docs".into(), tags: "ui".into() });
    let edited = |change: &dyn Fn(&mut TicketForm)| {
        let mut form = form.clone();
        change(&mut form);
        edit_argv(row, &form)
    };
    for (change, want) in [
        (&(|form: &mut TicketForm| form.title = " --새 제목 ".into()) as &dyn Fn(&mut TicketForm), "--title=--새 제목"),
        (&|form| form.task = "coupon".into(), "--move-to=coupon"),
        (&|form| form.depends = String::new(), "--depends=-T-0419"),
        (&|form| form.touches = "docs, src".into(), "--touches=+src,-crates"),
        (&|form| form.tags = "ui,, 글 ,ui".into(), "--tag=+글"),
    ] {
        assert_eq!(edited(change), Some(texts(&["board", "edit", "T-0421", want])));
    }
    let all = edited(&|form| *form = TicketForm { title: "새".into(), task: "coupon".into(), depends: "T-0419, T-0420".into(), touches: "docs".into(), tags: "".into() });
    assert_eq!(all, Some(texts(&["board", "edit", "T-0421", "--title=새", "--move-to=coupon", "--depends=+T-0420", "--touches=-crates", "--tag=-ui"])));
    assert_eq!((edited(&|_| {}), edited(&|form| form.touches = "docs,crates".into())), (None, None), "차례만 바뀐 것은 바뀐 것이 아니다");
    assert_eq!(edited(&|form| (form.title, form.tags) = (" ".into(), "x".into())), None, "제목이 비면 보내지 않는다");
    assert_eq!(ticket_form(&rows()[2]).touches, "");
}

#[test]
fn the_detail_reads_with_and_without_links() {
    let text = include_str!("fixtures/ticket.sample.json");
    let full: TicketDocument = serde_json::from_str(text).expect("상세");
    assert_eq!((full.row.id.as_str(), full.links_from.as_ref().map(Vec::len), full.waits_for[0].status.as_str()), ("T-0421", Some(2), "done"));
    let mut value: serde_json::Value = serde_json::from_str(text).expect("JSON");
    value["links_to"] = serde_json::Value::Null;
    value["links_from"] = serde_json::Value::Null;
    assert_eq!(serde_json::from_value::<TicketDocument>(value).expect("적은 곳 없이").links_from, None);
}
