//! 일 하나의 네 단계와 그 글. 판정은 `session_next` 가 하고 여기서는 파일과 git 을 읽지 않는다.

use crate::session_next::{NextItem, DEVELOP_LABEL, FIX_LABEL};
use pm_core::session_rules::SessionRole;

/// 일이 지나는 단계. 앞의 것이 먼저다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Design,
    Build,
    Review,
    Merge,
}

const STEPS: [Step; 4] = [Step::Design, Step::Build, Step::Review, Step::Merge];

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::Design => "설계",
            Step::Build => "구현",
            Step::Review => "리뷰",
            Step::Merge => "합치기",
        }
    }

    /// 이 단계에 PM 이 하는 일의 이름표.
    fn labels(self) -> &'static [&'static str] {
        match self {
            Step::Design => &["설계 맡기기", "설계 리뷰 맡기기"],
            Step::Build => &[DEVELOP_LABEL, FIX_LABEL, "직접 고치기"],
            Step::Review => &["지적 정하기", "리뷰 맡기기"],
            Step::Merge => &["종결"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Done,
    Now,
    Later,
    /// 이 일에는 없는 단계다.
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepView {
    pub state: StepState,
    pub text: String,
}

/// 티켓 하나의 자리와, 하는 세션이 있을 때와 없을 때의 글.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub step: Step,
    pub doing: &'static str,
    pub waiting: &'static str,
}

/// 일에 든 티켓 하나.
#[derive(Clone, Debug)]
pub struct Member {
    pub id: String,
    pub title: String,
    pub place: Place,
    /// 열린 일의 역할. 조사는 들지 않는다.
    pub roles: Vec<String>,
    /// 막아 둔 티켓이다.
    pub blocked: bool,
    /// 글을 적은 설계 라운드가 있다.
    pub designed: bool,
    /// 리뷰를 거치는 티켓이다.
    pub reviewed: bool,
    /// 적거나 낸 것이나 열린 일이 있다.
    pub begun: bool,
}

const DESIGN_REVIEWING: &str = "설계 확인 중";
const TESTING: &str = "시험 중";

impl Member {
    /// 지금 있는 단계와 글. 하는 세션의 역할이 티켓의 자리와 맞지 않으면 역할을 따른다.
    fn seat(&self) -> (Step, &'static str) {
        let is = |role: &str, wanted: SessionRole| role == wanted.as_str();
        let Place { step, doing, waiting } = self.place;
        match self.roles.first().map(String::as_str) {
            None => (step, waiting),
            Some(role) if is(role, SessionRole::Developer) => (Step::Build, if step == Step::Build { doing } else { "고치는 중" }),
            Some(role) if is(role, SessionRole::Architect) => (Step::Design, if step == Step::Design && doing != DESIGN_REVIEWING { doing } else { "설계 고치는 중" }),
            Some(role) if is(role, SessionRole::CodeReviewer) => if step == Step::Design { (step, DESIGN_REVIEWING) } else { (Step::Review, "리뷰 중") },
            Some(role) if is(role, SessionRole::Qa) => (Step::Review, TESTING),
            Some(_) => (step, doing),
        }
    }

    /// 펼친 줄의 말.
    pub fn text(&self) -> &'static str {
        if self.blocked { "막아 둠" } else { self.seat().1 }
    }
}

/// 묶음이 멈춘 까닭.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halt {
    Conflict,
    TestsFailed,
    Record,
}

impl Halt {
    pub fn text(self) -> &'static str {
        match self {
            Halt::Conflict => "다른 변경과 겹침",
            Halt::TestsFailed => "전체 시험 실패",
            Halt::Record => "PM 이 기록을 확인해야 함",
        }
    }
}

/// 리뷰 앞의 전체 시험이 돌면 합칠 차례인 티켓도 아직 리뷰 단계다.
fn seat(member: &Member, testing: bool) -> (Step, &'static str) {
    match member.seat() {
        (step, _) if testing && step >= Step::Review && member.roles.is_empty() => (Step::Review, TESTING),
        found => found,
    }
}

/// 지금의 단계. 티켓이 없으면 None.
pub fn step_of(members: &[Member], testing: bool) -> Option<Step> {
    members.iter().map(|member| seat(member, testing).0).min()
}

/// 네 단계. 티켓이 없으면 빈 목록. `stuck` 이면 지금 단계의 글이 `<단계> 멈춤` 이다. `by_pm` 은 맡은 세션 없이 PM 이 고치는 중인가다.
pub fn steps(members: &[Member], testing: bool, stuck: bool, by_pm: bool) -> Vec<StepView> {
    let Some(now) = step_of(members, testing) else { return Vec::new() };
    let here: Vec<&Member> = members.iter().filter(|member| seat(member, testing).0 == now).collect();
    let passed = members.len() - here.len();
    let shown = |step: Step| {
        let name = step.name();
        if step == now {
            let first = here.iter().find(|member| !member.roles.is_empty()).unwrap_or(&here[0]);
            let text = if stuck {
                format!("{name} 멈춤")
            } else if by_pm {
                first.place.doing.to_string()
            } else {
                seat(first, testing).1.to_string()
            };
            let of = if passed > 0 { format!(" ({passed}/{} 끝)", members.len()) } else { String::new() };
            return StepView { state: StepState::Now, text: text + &of };
        }
        let skipped = match step {
            Step::Design => !members.iter().any(|member| member.designed),
            Step::Review => !members.iter().any(|member| member.reviewed),
            Step::Build | Step::Merge => false,
        };
        let (state, word) = if skipped { (StepState::None, "없음") } else if step < now { (StepState::Done, "끝") } else { (StepState::Later, "전") };
        StepView { state, text: format!("{name} {word}") }
    };
    STEPS.map(shown).into()
}

/// 단계에 맞는 이름표. 없으면 `기다림` 을 뺀 첫 항목의 것이다.
pub fn label(items: &[NextItem], step: Option<Step>) -> Option<&str> {
    let labels = || items.iter().map(|item| item.label.as_str()).filter(|label| !label.is_empty() && *label != crate::session_next::WAITING_LABEL);
    step.and_then(|step| labels().find(|label| step.labels().contains(label))).or_else(|| labels().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESIGN: Place = Place { step: Step::Design, doing: "설계 중", waiting: "설계 차례" };
    const DESIGN_REVIEW: Place = Place { step: Step::Design, doing: DESIGN_REVIEWING, waiting: "설계 확인 차례" };
    const BUILD: Place = Place { step: Step::Build, doing: "구현 중", waiting: "구현 차례" };
    const REVIEW: Place = Place { step: Step::Review, doing: "리뷰 중", waiting: "리뷰 차례" };
    const MERGE: Place = Place { step: Step::Merge, doing: "리뷰 중", waiting: "합칠 차례" };

    fn member(place: Place, roles: &[&str]) -> Member {
        Member { id: "T-0001".into(), title: "쿠폰".into(), place, roles: roles.iter().map(|role| role.to_string()).collect(), blocked: false, designed: false, reviewed: true, begun: true }
    }

    fn shown(members: &[Member], testing: bool, stuck: bool) -> String {
        steps(members, testing, stuck, false).iter().map(|step| if step.state == StepState::Now { format!("[{}]", step.text) } else { step.text.clone() }).collect::<Vec<_>>().join(" > ")
    }

    #[test]
    fn steps_say_where_the_work_is() {
        let designed = |place, roles: &[&str]| Member { designed: true, ..member(place, roles) };
        let direct = |place| Member { reviewed: false, ..member(place, &[]) };
        for (members, testing, stuck, expected) in [
            (vec![member(DESIGN, &[])], false, false, "[설계 차례] > 구현 전 > 리뷰 전 > 합치기 전"),
            (vec![designed(BUILD, &["developer"])], false, false, "설계 끝 > [구현 중] > 리뷰 전 > 합치기 전"),
            (vec![member(BUILD, &[])], false, true, "설계 없음 > [구현 멈춤] > 리뷰 전 > 합치기 전"),
            (vec![member(MERGE, &[]), member(BUILD, &[])], false, false, "설계 없음 > [구현 차례 (1/2 끝)] > 리뷰 전 > 합치기 전"),
            (vec![member(BUILD, &[]), member(BUILD, &["developer"])], false, false, "설계 없음 > [구현 중] > 리뷰 전 > 합치기 전"),
            (vec![member(REVIEW, &[]), member(MERGE, &[])], true, false, "설계 없음 > 구현 끝 > [시험 중] > 합치기 전"),
            (vec![direct(BUILD)], false, false, "설계 없음 > [구현 차례] > 리뷰 없음 > 합치기 전"),
            (vec![direct(MERGE), member(MERGE, &[])], false, false, "설계 없음 > 구현 끝 > 리뷰 끝 > [합칠 차례]"),
            // 자리와 다른 역할이 하는 중이면 역할을 따른다.
            (vec![member(MERGE, &["code-reviewer"])], false, false, "설계 없음 > 구현 끝 > [리뷰 중] > 합치기 전"),
            (vec![member(MERGE, &["developer"])], false, false, "설계 없음 > [고치는 중] > 리뷰 전 > 합치기 전"),
            (vec![member(MERGE, &["qa"])], false, false, "설계 없음 > 구현 끝 > [시험 중] > 합치기 전"),
            (vec![designed(DESIGN_REVIEW, &["code-reviewer"])], false, false, "[설계 확인 중] > 구현 전 > 리뷰 전 > 합치기 전"),
            (vec![designed(BUILD, &["architect"])], false, false, "[설계 고치는 중] > 구현 전 > 리뷰 전 > 합치기 전"),
            (vec![], false, false, ""),
        ] {
            assert_eq!(shown(&members, testing, stuck), expected);
        }
        assert_eq!(steps(&[direct(BUILD)], false, false, true)[1].text, "구현 중");
        assert_eq!(Member { blocked: true, ..member(BUILD, &[]) }.text(), "막아 둠");
    }
}
