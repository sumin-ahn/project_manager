//! 담아 둔 글(`session_notes`) — 담은 차례로 한 번만 나오고, 함께 꺼내도 겹치지 않고, 읽을 수 없으면 남는다.

use crate::session_rig::SessionRig;
use pm_infra::paths::session_notes_file;
use pm_infra::session_notes::{leave, take, Note};

fn text(value: &str) -> Note {
    Note::Text(value.into())
}

#[test]
fn notes_come_out_once_in_order_and_stay_when_unreadable() {
    let rig = SessionRig::new("notes");
    let home = rig.home.clone();
    assert!(take(&home, "a").unwrap().texts.is_empty());
    leave(&home, "a", &text("하나\n둘째 줄")).unwrap();
    leave(&home, "a", &text("둘")).unwrap();
    leave(&home, "b", &text("다른 세션")).unwrap();
    assert_eq!(take(&home, "a").unwrap().texts, ["하나\n둘째 줄", "둘"]);
    assert!(take(&home, "a").unwrap().texts.is_empty());
    assert_eq!(take(&home, "b").unwrap().texts, ["다른 세션"]);

    // 세션 번호가 폴더를 벗어나지 않는다.
    leave(&home, "../../out", &text("x")).unwrap();
    assert_eq!(session_notes_file(&home, "../../out").parent(), session_notes_file(&home, "a").parent());

    // 둘이 함께 담고 꺼내도 글마다 한 번이다.
    let taken: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|worker| {
                let home = &home;
                scope.spawn(move || {
                    let mut taken = Vec::new();
                    for number in 0..10 {
                        leave(home, "c", &text(&format!("{worker}-{number}"))).unwrap();
                        taken.extend(take(home, "c").unwrap().texts);
                    }
                    taken
                })
            })
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
    });
    assert_eq!((taken.len(), taken.iter().collect::<std::collections::BTreeSet<_>>().len()), (40, 40));

    leave(&home, "d", &text("남는 글")).unwrap();
    let path = session_notes_file(&home, "d");
    let kept = std::fs::read_to_string(&path).unwrap() + "{깨진 줄\n";
    std::fs::write(&path, &kept).unwrap();
    assert!(take(&home, "d").is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), kept);
}
