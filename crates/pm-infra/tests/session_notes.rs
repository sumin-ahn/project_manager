//! 다음 훅이 모델에 넣을 글(`session_notes`) — 담은 차례로 한 번만 나오고, 압축 앞의 안내는 버린다 (ADR-0116).

use crate::session_rig::SessionRig;
use pm_infra::paths::{session_notes_file, sessions_dir};
use pm_infra::session_notes::{leave, take, Note, Taken};

fn text(text: &str) -> Note {
    Note::Text(text.into())
}

fn taken(compacted: bool, texts: &[&str]) -> Taken {
    Taken { compacted, texts: texts.iter().map(|text| text.to_string()).collect() }
}

#[test]
fn notes_come_out_once_in_order() {
    let rig = SessionRig::new("notes");
    let home = &rig.home;
    assert_eq!(take(home, "ses_a").unwrap(), Taken::default());
    assert!(!sessions_dir(home).exists(), "담아 둔 것이 없으면 아무것도 쓰지 않는다");
    for note in [text("첫 줄\n둘째 \"줄\""), Note::Guidance("80% 찼다".into()), text("셋째")] {
        leave(home, "ses_a", &note).unwrap();
    }
    leave(home, "ses_b", &text("다른 세션")).unwrap();
    assert_eq!(take(home, "ses_a").unwrap(), taken(false, &["첫 줄\n둘째 \"줄\"", "80% 찼다", "셋째"]));
    assert_eq!(take(home, "ses_a").unwrap(), Taken::default());
    assert_eq!(take(home, "ses_b").unwrap(), taken(false, &["다른 세션"]));
}

/// 압축 앞에 만든 "대화가 찼다" 는 버리고, 허용 안내 같은 글과 압축 뒤의 안내는 남긴다.
#[test]
fn compaction_drops_only_the_guidance_before_it() {
    let rig = SessionRig::new("notes");
    let home = &rig.home;
    for note in [Note::Guidance("앞 안내".into()), text("허용 안내"), Note::Compacted, Note::Guidance("가운데".into()), Note::Compacted, Note::Guidance("뒤 안내".into())] {
        leave(home, "s", &note).unwrap();
    }
    assert_eq!(take(home, "s").unwrap(), taken(true, &["허용 안내", "뒤 안내"]));
}

/// 함께 꺼내는 쪽이 여럿이어도 글마다 한 번만 나온다.
#[test]
fn concurrent_takers_share_nothing() {
    let rig = SessionRig::new("notes");
    let home = &rig.home;
    let expected: Vec<String> = (0..40).map(|n| format!("글 {n}")).collect();
    let start = std::sync::Barrier::new(5);
    let mut found: Vec<String> = std::thread::scope(|scope| {
        let takers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    (0..40).flat_map(|_| take(home, "s").unwrap().texts).collect::<Vec<_>>()
                })
            })
            .collect();
        start.wait();
        expected.iter().for_each(|note| leave(home, "s", &text(note)).unwrap());
        takers.into_iter().flat_map(|taker| taker.join().unwrap()).collect()
    });
    found.extend(take(home, "s").unwrap().texts);
    found.sort_by_key(|note| note.split_once(' ').unwrap().1.parse::<u32>().unwrap());
    assert_eq!(found, expected);
}

#[test]
fn unsafe_session_numbers_stay_inside_the_folder() {
    let rig = SessionRig::new("notes");
    let home = &rig.home;
    leave(home, "../../evil", &text("x")).unwrap();
    assert_eq!(session_notes_file(home, "../../evil").parent().unwrap(), sessions_dir(home));
    let names: Vec<_> = std::fs::read_dir(sessions_dir(home)).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert_eq!(take(home, "../../evil").unwrap(), taken(false, &["x"]));
}

/// 읽을 수 없는 줄은 건너뛰지 않는다. 파일이 남아 무엇이 깨졌는지 볼 수 있다.
#[test]
fn unreadable_lines_are_errors_and_stay() {
    let rig = SessionRig::new("notes");
    let home = &rig.home;
    for broken in ["깨짐\n", "{\"kind\": \"letter\", \"text\": \"x\"}\n", "{\"kind\": \"text\"}\n"] {
        leave(home, "s", &text("앞")).unwrap();
        let path = session_notes_file(home, "s");
        let good = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{good}{broken}")).unwrap();
        let error = take(home, "s").unwrap_err();
        assert!(error.detail.contains("s.notes"), "{}", error.detail);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{good}{broken}"));
        std::fs::remove_file(path).unwrap();
    }
}
