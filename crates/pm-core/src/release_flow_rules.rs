//! 릴리즈의 규칙 — 판의 글자, 릴리즈 커밋 찾기, 올릴 보호 브랜치, 사용자가 적을 줄, 확인 기록, 확인 글 (ADR-0117).
//!
//! 파일과 프로세스를 모르는 규칙만 둔다. git 과 기록은 `pm-infra` 의 `release_run`, 명령은 `pm-cli` 의 `release_cmd` 가 한다.

use crate::regression_rules::{short, Verdict};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use pm_pycompat::width::pad_display;

/// 판 이름의 글자 수 상한.
const VERSION_LIMIT: usize = 100;
/// 확인 글의 이름 칸 너비.
const EVIDENCE_WIDTH: usize = 25;
const NONE: &str = "없음";

/// 판으로 쓸 수 없는 까닭. 판은 셸 명령, ref, 파일 이름에 그대로 들어간다.
pub fn version_problem(version: &str) -> Option<String> {
    let allowed = |character: char| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '+' | '-');
    let fits = version.starts_with(|character: char| character.is_ascii_alphanumeric())
        && version.chars().all(allowed)
        && version.len() <= VERSION_LIMIT
        && !version.contains("..")
        && !version.ends_with('.')
        && !version.ends_with(".lock");
    (!fits).then(|| {
        format!("판 {version:?} 을 쓸 수 없다. 영문자나 숫자로 시작하고 영문자, 숫자, `.`, `_`, `+`, `-` 만 든 {VERSION_LIMIT}자까지의 이름이다. `..`, 끝의 `.` 과 `.lock` 은 쓰지 않는다")
    })
}

/// 릴리즈 커밋의 제목.
pub fn release_title(version: &str) -> String {
    format!("{RELEASE_TITLE_HEAD}{version}")
}

/// 릴리즈 커밋의 제목 앞부분.
pub const RELEASE_TITLE_HEAD: &str = "release: ";

/// `git log --format=%H%x00%s` 의 줄에서 제목이 꼭 같은 첫 커밋.
pub fn titled_commit(log: &str, title: &str) -> Option<String> {
    log.lines().filter_map(|line| line.split_once('\0')).find(|(_, subject)| *subject == title).map(|(commit, _)| commit.to_string())
}

/// 올릴 보호 브랜치. 목록에서 원격에 있는 첫 이름이다. 통합 브랜치가 목록에 있고 그 이름과 다르면 그 뒤에 더한다. 원격에 없는 이름은 통합 브랜치일 때만
/// 대상이다.
pub fn protected_targets(listed: &[String], on_remote: &dyn Fn(&str) -> bool, branch: &str) -> Vec<String> {
    let first = listed.iter().find(|name| on_remote(name));
    let own = listed.iter().find(|name| *name == branch).filter(|own| Some(*own) != first);
    first.into_iter().chain(own).cloned().collect()
}

// ── 사용자가 적을 줄 ─────────────────────────────────────────────────────

fn line(words: &[&str], repo: Option<&str>) -> Vec<String> {
    ["pm", "release"].iter().chain(words).copied().chain(repo.iter().flat_map(|repo| ["--repo", repo])).map(str::to_string).collect()
}

/// 릴리즈 하나를 확인하는 줄. 저장소가 하나뿐인 홈이면 `repo` 는 None 이다.
pub fn go_line(version: &str, repo: Option<&str>, commit: &str) -> Vec<String> {
    [line(&[version], repo), vec!["--commit".into(), short(commit)]].concat()
}

/// 태그나 보호 브랜치 하나를 올리는 것을 확인하는 줄.
pub fn push_line(target: &str, repo: &str, commit: &str) -> Vec<String> {
    [line(&["push", target], Some(repo)), vec!["--commit".into(), short(commit)]].concat()
}

/// 명령 하나를 돌리는 것을 확인하는 줄.
pub fn run_line(repo: &str, command: &[String]) -> Vec<String> {
    [line(&["run"], Some(repo)), vec!["--".into()], command.to_vec()].concat()
}

// ── 확인 기록 ────────────────────────────────────────────────────────────

/// 사용자의 확인 하나. 저장소, 판, 커밋, 릴리즈 명령이 모두 같을 때만 맞는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    pub repo: String,
    pub version: String,
    pub commit: String,
    /// `release` 칸의 글. 비었으면 빈 글이다.
    pub command: String,
    pub at: String,
    /// 사용자가 터미널에서 실제 환경 시험 없이 내도록 허락했다.
    pub without_live_test: bool,
}

impl Confirmation {
    /// 꼴이 다르면 None. 다음 확인이 덮어쓴다.
    pub fn from_text(text: &str) -> Option<Confirmation> {
        let row = loads(text).ok()?;
        let text = |key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string);
        let Some(JValue::Bool(without_live_test)) = row.get("without_live_test") else { return None };
        Some(Confirmation {
            repo: text("repo")?,
            version: text("version")?,
            commit: text("commit")?,
            command: text("command")?,
            at: text("at")?,
            without_live_test: *without_live_test,
        })
    }

    pub fn to_text(&self) -> String {
        let text = |key: &str, value: &str| (key.to_string(), JValue::Str(value.to_string()));
        let row = JValue::Obj(vec![
            text("repo", &self.repo),
            text("version", &self.version),
            text("commit", &self.commit),
            text("command", &self.command),
            text("at", &self.at),
            ("without_live_test".into(), JValue::Bool(self.without_live_test)),
        ]);
        dumps(&row, JsonLayout::OneLine) + "\n"
    }

    pub fn covers(&self, repo: &str, version: &str, commit: &str, command: &str) -> bool {
        (self.repo.as_str(), self.version.as_str(), self.commit.as_str(), self.command.as_str()) == (repo, version, commit, command)
    }
}

// ── 근거와 까닭 ──────────────────────────────────────────────────────────

/// 그 커밋의 실제 환경 시험.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveState {
    /// 실제 환경 시험을 적지 않은 홈이다.
    NotUsed,
    /// 걸린 초의 합.
    Passed { seconds: u64 },
    /// 실패한 시험 하나의 글.
    Failed(String),
    /// 기록이 없는 명령들.
    Missing(Vec<String>),
}

/// 그 커밋의 CI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CiState {
    NoCommand,
    /// 원격의 통합 브랜치에 아직 없다.
    NotPushed,
    Passed,
    Running,
    /// 출력 파일.
    Failed(String),
}

/// 실제 환경 시험을 한 QA 라운드의 티켓. 확인 글에만 쓰고 막지 않는다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseTicket {
    pub id: String,
    pub review: Option<String>,
    pub promise: Option<String>,
    pub unchecked: Option<String>,
}

/// 커밋 하나를 올려도 되는지의 근거.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub tests: Verdict,
    /// 전체 시험을 돌릴 폴더. 명령에 그대로 적는 글이고, 통합 슬롯이 없으면 `<작업 폴더>` 다.
    pub folder: String,
    pub live: LiveState,
    pub ci: CiState,
    pub ticket: Option<ReleaseTicket>,
}

/// 멈추는 까닭 하나와 다음에 할 일.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    pub why: String,
    pub next: Vec<String>,
}

impl Stop {
    pub fn new(why: impl Into<String>, next: &[&str]) -> Stop {
        Stop { why: why.into(), next: next.iter().map(|line| line.to_string()).collect() }
    }

    /// 화면의 줄들.
    pub fn lines(&self) -> Vec<String> {
        std::iter::once(format!("멈춤: {}", self.why)).chain(self.next.iter().map(|line| format!("  {line}"))).collect()
    }
}

fn duration_text(seconds: u64) -> String {
    if seconds < 60 * 10 { format!("{seconds}초") } else { format!("{}분", seconds / 60) }
}

fn tests_text(tests: &Verdict) -> String {
    match tests {
        Verdict::Passed(row) => format!("통과 ({}초)", row.seconds),
        Verdict::Failed(row) => format!("실패 (종료 {})", row.rc),
        Verdict::Missing => NONE.into(),
        Verdict::NoTests => "검증하지 않기로 한 저장소".into(),
    }
}

fn live_text(live: &LiveState, ticket: Option<&ReleaseTicket>) -> String {
    match live {
        LiveState::NotUsed => "실제 환경 시험을 적지 않은 홈".into(),
        LiveState::Passed { seconds } => format!("통과 ({}{})", ticket.map(|ticket| format!("{}, ", ticket.id)).unwrap_or_default(), duration_text(*seconds)),
        LiveState::Failed(_) => "실패".into(),
        LiveState::Missing(_) => NONE.into(),
    }
}

fn ci_text(ci: &CiState) -> &'static str {
    match ci {
        CiState::NoCommand => "CI 없음",
        CiState::NotPushed => "아직 올리지 않은 커밋",
        CiState::Passed => "통과",
        CiState::Running => "도는 중",
        CiState::Failed(_) => "실패",
    }
}

/// 3단계의 한 줄.
pub fn evidence_summary(evidence: &Evidence) -> String {
    let ci = ci_text(&evidence.ci);
    let ci = if evidence.ci == CiState::NoCommand { ci.to_string() } else { format!("CI {ci}") };
    let live = live_text(&evidence.live, None);
    let live = if evidence.live == LiveState::NotUsed { live } else { format!("실제 환경 시험 {live}") };
    format!("전체 시험 {}, {ci}, {live}", tests_text(&evidence.tests))
}

/// 확인 글의 한 줄.
pub fn evidence_line(name: &str, value: &str) -> String {
    format!("  {} {value}", pad_display(name, EVIDENCE_WIDTH))
}

/// 사용자에게 보이는 근거. 막지 않는 셋은 없으면 "없음" 이다.
pub fn evidence_lines(commit: &str, branch: &str, evidence: &Evidence) -> Vec<String> {
    let ticket = evidence.ticket.as_ref();
    let of = |field: fn(&ReleaseTicket) -> &Option<String>| ticket.and_then(|ticket| field(ticket).clone()).unwrap_or_else(|| NONE.into());
    [
        ("커밋", format!("{} (통합 브랜치 {branch})", short(commit))),
        ("전체 시험", tests_text(&evidence.tests)),
        ("실제 환경 시험", live_text(&evidence.live, ticket)),
        ("CI", ci_text(&evidence.ci).to_string()),
        ("지난 태그 뒤의 전체 리뷰", of(|ticket| &ticket.review)),
        ("이전 판과의 약속 확인", of(|ticket| &ticket.promise)),
        ("확인하지 못한 것", of(|ticket| &ticket.unchecked)),
    ]
    .iter()
    .map(|(name, value)| evidence_line(name, value))
    .collect()
}

/// 이 근거로 올릴 수 없는 까닭 전부. `what` 은 QA 에게 맡길 글에 넣는 판이나 브랜치, `again` 은 고친 뒤에 다시 준비하는 줄이다(판을 내는 중이
/// 아니면 None). `live_needed` 가 거짓이면 실제 환경 시험은 보이기만 한다.
pub fn evidence_stops(what: &str, repo: &str, commit: &str, evidence: &Evidence, live_needed: bool, again: Option<&str>) -> Vec<Stop> {
    let mut stops = Vec::new();
    let fixed = again.map_or_else(|| "고쳐 합친 뒤 새 커밋으로 다시 한다".to_string(), |again| format!("고쳐 합친 뒤 `{again}`"));
    let run = format!("pm board regression run --cwd {}", evidence.folder);
    match &evidence.tests {
        Verdict::Passed(_) | Verdict::NoTests => {}
        Verdict::Missing => {
            let mut next = vec![format!("그 커밋에 둔 작업 폴더에서 `{run}`")];
            next.extend(again.map(|again| format!("뒤에 합친 것까지 넣으려면 `{again}`")));
            stops.push(Stop { why: format!("커밋 {} 의 전체 시험 기록이 없다", short(commit)), next });
        }
        Verdict::Failed(row) => stops.push(Stop::new(
            format!("전체 시험이 실패했다 (`{}` 종료 {}, {})", row.command, row.rc, row.at),
            &[&fixed, &format!("코드 밖의 원인이면 `pm session assign qa <묶음> '<글>'` 로 맡기거나 `{run} --after-failure '<까닭>'`")],
        )),
    }
    let qa = [
        format!("`pm worktree rebase <그 티켓의 작업 폴더> --onto {}`", short(commit)),
        format!("`pm session assign qa <티켓> '{what} 의 실제 환경 시험' --user-ack {repo}`"),
    ];
    match &evidence.live {
        _ if !live_needed => {}
        LiveState::NotUsed | LiveState::Passed { .. } => {}
        LiveState::Missing(commands) => {
            let missing = format!("기록이 없는 명령: {}", commands.iter().map(|command| format!("`{command}`")).collect::<Vec<_>>().join(", "));
            let why = "실제 환경 시험의 기록이 없다. 계정 사용량을 쓰므로 사용자에게 먼저 묻고 QA 에게 맡긴다. QA 의 작업 폴더는 이 커밋에 있어야 한다";
            stops.push(Stop::new(why, &[&missing, &qa[0], &qa[1]]));
        }
        LiveState::Failed(text) => stops.push(Stop::new(format!("실제 환경 시험이 실패했다. {text}"), &[&fixed, "환경의 탓이면 QA 에게 다시 맡긴다", &qa[0], &qa[1]])),
    }
    match &evidence.ci {
        CiState::NoCommand | CiState::NotPushed | CiState::Passed => {}
        CiState::Running => stops.push(Stop::new("CI 가 도는 중이다. 끝나면 알림이 온다", &[])),
        CiState::Failed(log) => stops.push(Stop::new(
            format!("커밋 {} 의 CI 가 실패했다. 출력 {log}", short(commit)),
            &[&fixed, "러너의 탓이면 그 서버에서 CI 를 다시 돌리고 같은 줄을 부른다"],
        )),
    }
    stops
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regression_rules::TestRow;

    const COMMIT: &str = "8d64c1bc6a0d3f7e5b1c2d4e6f8091a2b3c4d5e6";

    /// 셸, ref, 파일 이름에 그대로 넣을 수 있는 이름만 판이다.
    #[test]
    fn a_version_is_a_plain_name() {
        for version in ["v2.0.0", "1", "2026.12_1", "v1.0.0-rc.1+build", &"a".repeat(100)] {
            assert_eq!(version_problem(version), None, "{version}");
        }
        for version in ["", "-x", ".v1", "a b", "v1..2", "v1.", "v1.lock", "v1;x", "v1/2", "v1@2", "v1$x", "v1\n", "판", &"a".repeat(101)] {
            assert!(version_problem(version).is_some(), "{version:?}");
        }
    }

    #[test]
    fn only_the_exact_title_is_the_release_commit() {
        let log = "aaa\0release: v2.0.0-rc1\nbbb\0글 release: v2.0.0\nccc\0release: v2.0.0\nddd\0release: v2.0.0\n";
        assert_eq!(titled_commit(log, &release_title("v2.0.0")).as_deref(), Some("ccc"));
        assert_eq!(titled_commit(log, &release_title("v2.0")), None);
        assert_eq!(titled_commit("", "x"), None);
    }

    /// 목록의 차례로 원격에 있는 첫 이름이고, 통합 브랜치는 목록에 있을 때만 끝에 온다.
    #[test]
    fn protected_targets_follow_the_list() {
        let listed: Vec<String> = ["main", "master", "develop"].map(String::from).to_vec();
        let targets = |remote: &[&str], branch: &str| protected_targets(&listed, &|name| remote.contains(&name), branch);
        assert_eq!(targets(&["develop", "main"], "release/2.0"), ["main"]);
        assert_eq!(targets(&["develop"], "release/2.0"), ["develop"]);
        assert_eq!(targets(&["main"], "main"), ["main"]);
        assert_eq!(targets(&["main", "master"], "develop"), ["main", "develop"]);
        assert_eq!(targets(&["develop", "main"], "main"), ["main"], "통합 브랜치가 아닌 develop 은 움직이지 않는다");
        assert_eq!(targets(&["develop", "main"], "develop"), ["main", "develop"]);
        assert_eq!(targets(&["develop", "main"], "task/x"), ["main"]);
        assert_eq!(targets(&["develop"], "main"), ["develop", "main"], "처음 올리는 통합 브랜치");
        assert!(targets(&["other"], "release/2.0").is_empty());
    }

    #[test]
    fn the_lines_name_the_first_eight_characters() {
        assert_eq!(go_line("v2.0.0", None, COMMIT).join(" "), "pm release v2.0.0 --commit 8d64c1bc");
        assert_eq!(go_line("v2.0.0", Some("shop"), COMMIT).join(" "), "pm release v2.0.0 --repo shop --commit 8d64c1bc");
        assert_eq!(push_line("main", "shop", COMMIT).join(" "), "pm release push main --repo shop --commit 8d64c1bc");
        assert_eq!(run_line("shop", &["npm".into(), "publish".into()]).join(" "), "pm release run --repo shop -- npm publish");
    }

    fn confirmation() -> Confirmation {
        Confirmation { repo: "shop".into(), version: "v2.0.0".into(), commit: COMMIT.into(), command: "tool".into(), at: "2026-12-24T15:02:11+09:00".into(), without_live_test: false }
    }

    /// 네 값 가운데 하나만 달라도 확인이 아니다. 읽을 수 없는 기록은 없는 것이다.
    #[test]
    fn a_confirmation_covers_only_its_own_release() {
        let given = confirmation();
        assert_eq!(
            given.to_text(),
            format!("{{\"repo\": \"shop\", \"version\": \"v2.0.0\", \"commit\": \"{COMMIT}\", \"command\": \"tool\", \"at\": \"2026-12-24T15:02:11+09:00\", \"without_live_test\": false}}\n")
        );
        assert_eq!(Confirmation::from_text(&given.to_text()), Some(given.clone()));
        assert!(given.covers("shop", "v2.0.0", COMMIT, "tool"));
        for (repo, version, commit, command) in [("other", "v2.0.0", COMMIT, "tool"), ("shop", "v2.0.1", COMMIT, "tool"), ("shop", "v2.0.0", &COMMIT[..8], "tool"), ("shop", "v2.0.0", COMMIT, "")] {
            assert!(!given.covers(repo, version, commit, command), "{repo} {version} {commit} {command}");
        }
        for key in ["repo", "version", "commit", "command", "at", "without_live_test"] {
            assert_eq!(Confirmation::from_text(&given.to_text().replace(&format!("\"{key}\""), "\"x\"")), None, "{key}");
        }
        for broken in ["", "{", "[]", "3", &"[".repeat(100_000), &given.to_text().replace("false", "\"false\"")] {
            assert_eq!(Confirmation::from_text(broken), None);
        }
    }

    fn row(passed: bool) -> TestRow {
        TestRow { tree: "t".into(), head: COMMIT.into(), command: "npm test".into(), passed, rc: i64::from(!passed), seconds: 124, place: "work/shop_1".into(), after_failure: None, at: "2026".into(), approved: None }
    }

    fn evidence() -> Evidence {
        let ticket = ReleaseTicket { id: "T-0030".into(), review: Some("T-0030, 남은 지적 없음".into()), promise: None, unchecked: Some("Windows (T-0030)".into()) };
        Evidence { tests: Verdict::Passed(row(true)), folder: "work/shop_1".into(), live: LiveState::Passed { seconds: 5_760 }, ci: CiState::Passed, ticket: Some(ticket) }
    }

    #[test]
    fn the_evidence_is_shown_with_what_is_missing() {
        assert_eq!(
            evidence_lines(COMMIT, "release/2.0", &evidence()),
            [
                "  커밋                      8d64c1bc (통합 브랜치 release/2.0)",
                "  전체 시험                 통과 (124초)",
                "  실제 환경 시험            통과 (T-0030, 96분)",
                "  CI                        통과",
                "  지난 태그 뒤의 전체 리뷰  T-0030, 남은 지적 없음",
                "  이전 판과의 약속 확인     없음",
                "  확인하지 못한 것          Windows (T-0030)",
            ]
        );
        assert_eq!(evidence_summary(&evidence()), "전체 시험 통과 (124초), CI 통과, 실제 환경 시험 통과 (96분)");
        let bare = Evidence { tests: Verdict::NoTests, live: LiveState::NotUsed, ci: CiState::NoCommand, ticket: None, ..evidence() };
        assert_eq!(evidence_summary(&bare), "전체 시험 검증하지 않기로 한 저장소, CI 없음, 실제 환경 시험을 적지 않은 홈");
    }

    /// 막는 까닭은 모두 모인다. 원격에 없는 커밋과 CI 가 없는 저장소는 막지 않는다. `live_needed` 가 거짓이면 실제 환경 시험은 막지 않는다.
    #[test]
    fn every_missing_proof_stops() {
        let stops = |evidence: &Evidence, live| evidence_stops("v2", "shop", COMMIT, evidence, live, Some("pm release v2 --again")).iter().map(|stop| stop.lines().join("\n")).collect::<Vec<_>>();
        assert!(stops(&evidence(), true).is_empty());
        for ci in [CiState::NoCommand, CiState::NotPushed] {
            assert!(stops(&Evidence { ci, ..evidence() }, true).is_empty());
        }
        let none = Evidence { tests: Verdict::Missing, live: LiveState::Missing(vec!["live".into()]), ci: CiState::Running, ..evidence() };
        let found = stops(&none, true);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found[0].contains("`pm board regression run --cwd work/shop_1`"), "{found:?}");
        assert!(found[1].contains("기록이 없는 명령: `live`") && found[1].contains("--onto 8d64c1bc") && found[1].contains("`pm session assign qa <티켓> 'v2 의 실제 환경 시험' --user-ack shop`"), "{found:?}");
        assert_eq!(stops(&none, false).len(), 2);
        let failed = Evidence { tests: Verdict::Failed(row(false)), live: LiveState::Failed("x".into()), ci: CiState::Failed("log".into()), ..evidence() };
        let found = stops(&failed, true);
        assert!(found.len() == 3 && found.iter().all(|text| text.contains("고쳐 합친 뒤 `pm release v2 --again`")), "{found:?}");
        assert!(found[0].contains("--after-failure '<까닭>'"), "{found:?}");
    }
}
