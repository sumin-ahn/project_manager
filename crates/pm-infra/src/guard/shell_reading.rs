//! 셸 명령 글의 추상 실행 (Python `app/hooks.py` 의 `_shell_reading`·`_shell_simple_command`·`_git_invocations_from_shell`,
//! `_GIT_COMMAND_PREFILTER`).
//!
//! 판독 규칙(낱말·이음 기호·heredoc·리다이렉션·명령 낱말)은 R7-01 의 pm-core 함수다. 여기서는 그 결과로 이음 판정과 `cd`
//! 추적을 하고 git·`pm`·파일 삭제 호출의 실행 위치를 정한다. 괄호 묶음·명령 치환 속 글(`nested_commands`)은 같은 차례로
//! 읽고 거기서 나온 호출은 위치를 정하지 못한 호출로 더한다(D10, R7-01 PM 판단).

use super::git_check::indirect_git_destructive_argvs;
use super::{expand_user, Guard};
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::shell_command::{
    command_word_index, cwd_change_kind, engine_invocations, indirect_executor, pm_runs, pm_word_present, runs_text, shell_git_command,
    unexpanded_parameters, CwdChange,
};
use pm_core::shell_read::{
    git_bash_drive_path, git_prefilter_text, hidden_target_change, merge_shell_readings, nested_commands, normalize_line_continuations,
    normalize_path_notation, persistent_cd_prefilter, shell_check, shell_segments, strip_heredoc_bodies, without_redirections, Operator,
    ShellGitInvocation, ShellName, ShellParseResult, Syntax,
};
use pm_core::shell_removal::{indirect_file_removal_argvs, indirect_words, is_file_removal_word, shell_removal_calls};
use pm_pycompat::pyfmt::py_isspace;
use std::path::PathBuf;

/// 판독이 지원하지 않는 제어 구문 머리 낱말(루프·case·묶음).
const UNSUPPORTED_CONTROL: &[&str] = &["while", "until", "for", "select", "case", "do", "done", "{", "}"];
/// 지원하지 않는 제어 구문 가운데 머리 낱말을 떼고 몸 명령을 읽는 것.
const CONTROL_BODY_HEADS: &[&str] = &["while", "until", "do", "{"];
/// 상태를 참으로 증명하는 셸 내장 명령.
const SUCCESS_BUILTINS: &[&str] = &["true", "echo", "printf", ":"];
const FAILURE_BUILTIN: &str = "false";
/// 앞 거르기의 git 낱말과 Windows 실행 파일 꼬리(D7: 이름 비교는 대소문자를 가리지 않고 끝 `.exe` 를 뗀다).
const GIT_WORD: &str = "git";
/// 문법별 escape 글자(R7-01 판독 규칙과 같은 표: bash 역슬래시, PowerShell 백틱, cmd `^`).
fn escape_char(syntax: Syntax) -> char {
    match syntax {
        Syntax::Bash => '\\',
        Syntax::PowerShell => '`',
        Syntax::Cmd => '^',
    }
}

/// 앞 거르기 글 — 따옴표와 그 문법의 escape 글자를 지운다. escape·따옴표로 쪼갠 명령 낱말(`g\it`·`g^it`·`r\m`)도 판독에
/// 닿게 한다(앞 거르기는 판독이 git·삭제·pm 호출로 읽는 명령에 음성이 없어야 한다).
fn prefilter_text(command: &str, syntax: Syntax) -> String {
    let escape = escape_char(syntax);
    git_prefilter_text(command).chars().filter(|c| *c != escape).collect()
}
const EXECUTABLE_SUFFIX: &str = ".exe";

const HEREDOC_UNCERTAIN_REASON: &str = "shell heredoc을 정적으로 완전히 소비할 수 없음";
const UNPARSABLE_REASON: &str = "shell 구문을 정적으로 해석할 수 없음";
const UNCERTAIN_REASON: &str = "shell 구문/cwd를 정적으로 단일 증명할 수 없음";

/// 실행 위치 후보(글 차례로 정렬, 겹침 없음 — Python `sorted(set, key=str)`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct RepoSet(Vec<PathBuf>);

impl RepoSet {
    fn one(path: PathBuf) -> RepoSet {
        RepoSet(vec![path])
    }

    fn from_paths(paths: impl IntoIterator<Item = PathBuf>) -> RepoSet {
        let mut set = RepoSet(Vec::new());
        for path in paths {
            set.insert(path);
        }
        set
    }

    fn insert(&mut self, path: PathBuf) {
        let key = path.to_string_lossy().into_owned();
        match self.0.binary_search_by(|item| item.to_string_lossy().as_ref().cmp(key.as_str())) {
            Ok(_) => {}
            Err(at) => self.0.insert(at, path),
        }
    }

    fn union(&self, other: &RepoSet) -> RepoSet {
        RepoSet::from_paths(self.0.iter().chain(other.0.iter()).cloned())
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn paths(&self) -> &[PathBuf] {
        &self.0
    }
}

/// 간단 명령 하나의 결과 — (다음 실행 위치, 위치 확실성, 상태, git 호출, 엔진 호출).
struct SimpleOutcome {
    repos: RepoSet,
    cwd_certain: bool,
    status: Option<bool>,
    calls: Vec<ShellGitInvocation>,
    engine_calls: Vec<ShellGitInvocation>,
}

/// 한 판독(문법) 안에서 바뀌지 않는 확실성.
#[derive(Clone, Copy)]
struct Certainty {
    /// 셸 펼침·괄호 묶음·지원 밖 제어 구문이 없다.
    globally: bool,
    /// 파서가 좌표에 반영하지 못하는 대상 바꿈과 루프가 없다.
    structure: bool,
}

/// `_GIT_COMMAND_PREFILTER.search(text)` — 앞 거르기 글(따옴표를 지운 글)에 git 낱말이 있는가. 앞 글자가 ASCII 낱말 글자·`.`·`-`
/// 가 아니고, 뒤가 글 끝·공백·`<`·`>`·`,` 인 `git`. 이름은 대소문자를 가리지 않고 끝 `.exe` 하나를 받는다(D7 을 앞 거르기에도,
/// Python 은 소문자 `git` 만).
fn git_word_present(text: &str) -> bool {
    let bytes = text.as_bytes();
    let boundary_before = |at: usize| {
        text[..at].chars().next_back().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-'))
    };
    let boundary_after = |rest: &str| rest.chars().next().is_none_or(|c| py_isspace(c) || matches!(c, '<' | '>' | ','));
    (0..bytes.len()).any(|at| {
        if !text.is_char_boundary(at) || !bytes[at..].get(..GIT_WORD.len()).is_some_and(|head| head.eq_ignore_ascii_case(GIT_WORD.as_bytes())) {
            return false;
        }
        if !boundary_before(at) {
            return false;
        }
        let rest = &text[at + GIT_WORD.len()..];
        if boundary_after(rest) {
            return true;
        }
        rest.as_bytes().get(..EXECUTABLE_SUFFIX.len()).is_some_and(|tail| tail.eq_ignore_ascii_case(EXECUTABLE_SUFFIX.as_bytes()))
            && boundary_after(&rest[EXECUTABLE_SUFFIX.len()..])
    })
}

impl Guard<'_> {
    /// `_git_invocations_from_shell(cwd, command, shell)` — 셸 이름의 문법마다 읽어 합친다(셸을 모르면 셋 모두, 가장 엄한 판정).
    pub(crate) fn git_invocations_from_shell(&self, command: &str, shell: ShellName) -> Result<ShellParseResult, EngineError> {
        let mut readings = Vec::new();
        for syntax in shell.readings() {
            readings.push(self.shell_reading(command, *syntax)?);
        }
        let first = readings.remove(0);
        Ok(merge_shell_readings(first, readings))
    }

    /// `_shell_reading(cwd, command, syntax)` — 문법 하나로 읽은 호출 좌표.
    fn shell_reading(&self, command: &str, syntax: Syntax) -> Result<ShellParseResult, EngineError> {
        let (executable, heredoc_uncertain) = strip_heredoc_bodies(command);
        let mut reading = self.executable_reading(&executable, heredoc_uncertain, syntax)?;
        // 셸이 표준 입력으로 받아 실행하는 글이다.
        let has_body = executable.trim_end() != command.trim_end();
        if has_body && shell_segments(&executable, syntax).is_none_or(|parsed| parsed.segments.iter().any(|segment| runs_text(segment, self.site.os))) {
            reading.pm_runs.extend(self.pm_texts(command));
        }
        Ok(reading)
    }

    /// 글 안에서 `pm` 으로 읽히는 모든 호출의 인자.
    fn pm_texts(&self, text: &str) -> Vec<Vec<String>> {
        engine_invocations(&indirect_words(text), self.site.os).into_iter().map(|call| call.args).collect()
    }

    /// heredoc 본문을 뺀 글의 판독.
    fn executable_reading(&self, executable: &str, heredoc_uncertain: bool, syntax: Syntax) -> Result<ShellParseResult, EngineError> {
        let command = normalize_line_continuations(executable, syntax);
        let (git_or_engine_candidate, removal_candidate) = self.prefilter_candidates(&command, syntax);
        if !git_or_engine_candidate && !removal_candidate {
            let reason = if heredoc_uncertain { HEREDOC_UNCERTAIN_REASON.to_string() } else { String::new() };
            return Ok(ShellParseResult { uncertain: heredoc_uncertain, reason, ..ShellParseResult::default() });
        }
        self.full_reading(&command, syntax, git_or_engine_candidate, heredoc_uncertain)
    }

    /// 앞 거르기 — (git·엔진 호출 후보, 파일 삭제 후보). 구문 불확실 경고는 git·엔진 호출 후보가 있을 때만 뜻이 있다(파일
    /// 명령은 거부 판정이 따로 본다).
    fn prefilter_candidates(&self, command: &str, syntax: Syntax) -> (bool, bool) {
        let prefilter = prefilter_text(command, syntax);
        let engine_candidate = pm_word_present(&prefilter, self.site.os) || persistent_cd_prefilter(&prefilter);
        let removal_candidate = indirect_words(&prefilter).iter().any(|word| is_file_removal_word(word, self.site.os));
        (git_word_present(&prefilter) || engine_candidate, removal_candidate)
    }

    /// 앞 거르기 뒤의 판독 — 바깥 판독과 괄호 묶음·명령 치환 속 판독. 바깥 판독이 실패하면 정규식 판독(heredoc 불확실은
    /// 바깥 판독이 된 때만 더한다).
    fn full_reading(&self, command: &str, syntax: Syntax, git_or_engine_candidate: bool, heredoc_uncertain: bool) -> Result<ShellParseResult, EngineError> {
        let Some(mut result) = self.segmented_reading(command, syntax, git_or_engine_candidate)? else {
            return Ok(self.unparsable_reading(command, git_or_engine_candidate));
        };
        let nested = match nested_commands(command, syntax) {
            Ok(nested) => nested,
            Err(_) => {
                // 겹침이 너무 깊으면 바깥 판독은 지키고, 글 속 숨은 파괴 호출·삭제를 위치를 정하지 못한 호출로 덧붙인다.
                let hidden = self.unparsable_reading(command, git_or_engine_candidate);
                result.invocations.extend(hidden.invocations);
                result.removal_invocations.extend(hidden.removal_invocations);
                result.pm_runs.extend(hidden.pm_runs);
                result.uncertain = true;
                Vec::new()
            }
        };
        result.uncertain |= heredoc_uncertain;
        if result.uncertain {
            result.reason = UNCERTAIN_REASON.to_string();
        }
        // 괄호 묶음·명령 치환 속 호출은 실행 위치·조건을 정적으로 정할 수 없다(D10).
        for inner in nested {
            let reading = match self.segmented_reading(&inner, syntax, git_or_engine_candidate)? {
                Some(reading) => reading,
                None => self.unparsable_reading(&inner, git_or_engine_candidate),
            };
            let unproven = |calls: Vec<ShellGitInvocation>| {
                calls.into_iter().map(|call| ShellGitInvocation { certain: false, target_repo_certain: false, ..call }).collect::<Vec<_>>()
            };
            result.invocations.extend(unproven(reading.invocations));
            result.engine_invocations.extend(unproven(reading.engine_invocations));
            result.removal_invocations.extend(unproven(reading.removal_invocations));
            result.pm_runs.extend(reading.pm_runs);
        }
        Ok(result)
    }

    /// 구문을 못 푼 명령 — 그 글 속 git 파괴 호출·파일 삭제를 위치를 정하지 못한 호출로 올린다(판정 불가를 통과로 두지 않는다).
    fn unparsable_reading(&self, command: &str, git_or_engine_candidate: bool) -> ShellParseResult {
        let target = self.directory.clone();
        let hidden = |argv: Vec<String>| ShellGitInvocation { cwd: target.clone(), argv, certain: false, target_repo_certain: false };
        ShellParseResult {
            invocations: indirect_git_destructive_argvs(command, self.site.os).into_iter().map(hidden).collect(),
            engine_invocations: Vec::new(),
            removal_invocations: indirect_file_removal_argvs(command, false, self.site.os).into_iter().map(hidden).collect(),
            pm_runs: self.pm_texts(command),
            persistent_cd: false,
            uncertain: git_or_engine_candidate,
            reason: if git_or_engine_candidate { UNPARSABLE_REASON.to_string() } else { String::new() },
        }
    }

    /// 명령 나누기부터의 판독. 나누지 못하면 None.
    fn segmented_reading(&self, command: &str, syntax: Syntax, git_or_engine_candidate: bool) -> Result<Option<ShellParseResult>, EngineError> {
        let Some(mut parsed) = shell_segments(command, syntax) else { return Ok(None) };
        if syntax == Syntax::Bash && self.site.os == Os::Windows {
            // Windows 의 bash 는 Git Bash 다. 드라이브 꼴 `/c/…` 낱말을 `C:/…` 로 읽는다.
            for segment in &mut parsed.segments {
                for word in segment.iter_mut() {
                    *word = git_bash_drive_path(word);
                }
            }
        }
        let segments = parsed.segments;
        let operators = parsed.operators;
        let shell_words: Vec<String> = segments.iter().flatten().cloned().collect();
        let unsupported_control =
            segments.iter().any(|segment| segment.first().is_some_and(|head| UNSUPPORTED_CONTROL.contains(&head.as_str())));
        let has_grouping = shell_words.iter().any(|word| (word.starts_with('(') || word.ends_with(')')) && !word.starts_with(":("));
        let certainty = Certainty {
            globally: !command.contains(syntax.expansion_chars()) && !has_grouping && !unsupported_control,
            // 실행 위치만의 확실성은 괄호 속 데이터(`echo "(done)"`)로는 흐려지지 않는다.
            structure: !unsupported_control && !hidden_target_change(&shell_words),
        };

        let mut persistent_cd = false;
        let mut target_repos = RepoSet::one(self.directory.clone());
        let mut cwd_certain = true;
        let mut found: Vec<ShellGitInvocation> = Vec::new();
        let mut engine_found: Vec<ShellGitInvocation> = Vec::new();
        let mut removal_found: Vec<ShellGitInvocation> = Vec::new();
        let mut pm_found: Vec<Vec<String>> = Vec::new();
        let mut last_status: Option<bool> = None;
        let mut in_if_condition = false;
        let mut if_status: Option<bool> = None;
        let mut if_body_check: Option<bool> = Some(true);

        let mut i = 0;
        while i < segments.len() {
            // 파이프라인 전체는 같은 바깥 위치의 하위 셸에서 돌고 cd 가 밖으로 퍼지지 않는다.
            let mut end = i;
            while end < operators.len() && operators[end] == Operator::Pipe {
                end += 1;
            }
            let previous = if i > 0 { operators.get(i - 1).copied() } else { None };
            let mut check = shell_check(previous, last_status);
            let pipeline = end > i;
            let base_repos = target_repos.clone();
            let base_cwd_certain = cwd_certain;
            let mut group_status: Option<bool> = None;
            // 이어진 명령 가운데 하나가 받은 글을 실행하면 앞 명령의 인자도 도는 글이다.
            if pipeline && segments[i..=end].iter().any(|segment| runs_text(segment, self.site.os)) {
                pm_found.extend(segments[i..=end].iter().flat_map(|segment| engine_invocations(segment, self.site.os)).map(|call| call.args));
            }

            for segment in &segments[i..=end] {
                let mut segment: &[String] = segment;
                if unsupported_control && segment.first().is_some_and(|head| CONTROL_BODY_HEADS.contains(&head.as_str())) {
                    segment = &segment[1..];
                }
                let head = segment.first().map(String::as_str);
                let starts_if = head == Some("if");
                let starts_then = head == Some("then");
                let starts_else = head == Some("else");
                let starts_fi = head == Some("fi");
                if starts_if {
                    in_if_condition = true;
                    segment = &segment[1..];
                }
                if starts_then {
                    in_if_condition = false;
                    if_body_check = if_status;
                    segment = &segment[1..];
                    check = if_body_check;
                }
                if starts_else {
                    in_if_condition = false;
                    if_body_check = if_status.map(|status| !status);
                    segment = &segment[1..];
                    check = if_body_check;
                }
                if starts_fi {
                    in_if_condition = false;
                    if_body_check = Some(true);
                    segment = &segment[1..];
                }
                if !in_if_condition && !starts_then && !starts_else && if_body_check != Some(true) && check == Some(true) {
                    check = if_body_check;
                }

                let command_repos = if pipeline { &base_repos } else { &target_repos };
                let command_cwd_certain = if pipeline { base_cwd_certain } else { cwd_certain };
                let outcome = self.simple_command(command_repos, command_cwd_certain, segment, check, certainty)?;
                let (without, _redirected) = without_redirections(segment);
                let words: Vec<String> = without.iter().map(|word| normalize_path_notation(word)).collect();
                pm_found.extend(pm_runs(&words, self.site.os));
                let mut calls = outcome.calls;
                if calls.is_empty() && check != Some(false) {
                    // 간접 실행 명령 인자 속 git 파괴 호출은 호출 좌표를 풀 수 없다.
                    for argv in shell_indirect_git_argvs(&without, self.site.os) {
                        for repo in command_repos.paths() {
                            calls.push(ShellGitInvocation { cwd: repo.clone(), argv: argv.clone(), certain: false, target_repo_certain: false });
                        }
                    }
                }
                if check != Some(false) {
                    let certain = certainty.structure && command_cwd_certain && command_repos.len() == 1;
                    removal_found.extend(shell_removal_calls(command_repos.paths(), certain, &without, self.site.os));
                }
                let changes_directory = without.first().and_then(|word| cwd_change_kind(word)) == Some(CwdChange::Change);
                if !pipeline && !starts_if && check != Some(false) && outcome.status != Some(false) && changes_directory {
                    persistent_cd = true;
                }
                found.extend(calls);
                engine_found.extend(outcome.engine_calls);
                group_status = outcome.status;
                if !pipeline && check != Some(false) {
                    target_repos = outcome.repos;
                    cwd_certain = outcome.cwd_certain;
                }
                if in_if_condition {
                    if_status = outcome.status;
                }
            }

            if pipeline {
                target_repos = base_repos;
                cwd_certain = base_cwd_certain;
            }
            if check != Some(false) {
                last_status = group_status;
            }
            i = end + 1;
        }
        let uncertain = unsupported_control && git_or_engine_candidate;
        Ok(Some(ShellParseResult {
            invocations: found,
            engine_invocations: engine_found,
            removal_invocations: removal_found,
            pm_runs: pm_found,
            persistent_cd,
            uncertain,
            reason: if uncertain { UNCERTAIN_REASON.to_string() } else { String::new() },
        }))
    }

    /// `_shell_simple_command` — 간단 명령 하나의 위치·상태를 추상 실행한다. `execute` 가 None 이면 조건부 실행이다.
    fn simple_command(
        &self,
        repos: &RepoSet,
        cwd_certain: bool,
        segment: &[String],
        execute: Option<bool>,
        certainty: Certainty,
    ) -> Result<SimpleOutcome, EngineError> {
        let unchanged = |status: Option<bool>, engine_calls: Vec<ShellGitInvocation>, cwd_certain: bool| SimpleOutcome {
            repos: repos.clone(),
            cwd_certain,
            status,
            calls: Vec::new(),
            engine_calls,
        };
        if execute == Some(false) || segment.is_empty() {
            return Ok(unchanged(None, Vec::new(), cwd_certain));
        }
        let (command, redirected) = without_redirections(segment);
        if command.is_empty() {
            return Ok(unchanged(None, Vec::new(), cwd_certain));
        }
        // 셸 문법의 따옴표·escape 뜻을 먼저 정한 뒤 경로 구분자 표지가 든 낱말을 판정용 표기로 바꾼다.
        let command: Vec<String> = command.iter().map(|word| normalize_path_notation(word)).collect();
        if let Some(git) = shell_git_command(&command, self.site.os) {
            // 조건부 실행 여부와 위치 확실성은 별개다. 늘 거짓인 조건은 위에서 호출 자체를 지웠다.
            let target_repo_certain =
                certainty.structure && cwd_certain && repos.len() == 1 && git.certain && !git.target_repo_env_override;
            let certain = certainty.globally && target_repo_certain;
            let calls = repos
                .paths()
                .iter()
                .map(|repo| ShellGitInvocation { cwd: repo.clone(), argv: command[git.index..].to_vec(), certain, target_repo_certain })
                .collect();
            return Ok(SimpleOutcome { repos: repos.clone(), cwd_certain, status: None, calls, engine_calls: Vec::new() });
        }

        let mut engine_calls = Vec::new();
        for details in engine_invocations(&command, self.site.os) {
            let unresolved_program = !unexpanded_parameters(&details.program).is_empty();
            let certain = !details.quoted && (certainty.globally || unresolved_program) && cwd_certain && repos.len() == 1;
            let runs = certain && command.len() - 1 - details.args.len() == command_word_index(&command, self.site.os);
            let mut argv = vec![details.program.clone()];
            argv.extend(details.args.iter().cloned());
            for repo in repos.paths() {
                engine_calls.push(ShellGitInvocation { cwd: repo.clone(), argv: argv.clone(), certain, target_repo_certain: runs });
            }
        }

        let name = command[0].as_str();
        let proven = |value: bool| if execute == Some(true) { Some(value) } else { None };
        if name == FAILURE_BUILTIN {
            return Ok(unchanged(proven(false), engine_calls, cwd_certain));
        }
        if SUCCESS_BUILTINS.contains(&name) {
            // 셸 내장 명령의 정상 간단 명령 꼴은 상태 0 이다(`echo … && git …` 의 실행 경로를 불필요하게 낮추지 않는다).
            return Ok(unchanged(proven(true), engine_calls, cwd_certain));
        }
        match cwd_change_kind(name) {
            // 폴더 쌓기를 본뜨지 않는다. 실행될 수 있으면 뒤의 위치는 모른다.
            Some(CwdChange::Push | CwdChange::Pop) => return Ok(unchanged(None, engine_calls, false)),
            Some(CwdChange::Change) => {}
            None => return Ok(unchanged(None, engine_calls, cwd_certain)),
        }

        let operands: Vec<&String> = command[1..].iter().filter(|value| value.as_str() != "--").collect();
        if redirected || operands.len() != 1 || operands[0].starts_with('-') || operands[0].contains(['$', '`']) {
            // cd 가 실행될 수 있으나 지원 문법으로 대상을 하나로 증명하지 못했다.
            return Ok(unchanged(None, engine_calls, false));
        }
        let target_arg = PathBuf::from(expand_user(self.ctx, self.site, operands[0])?);
        let mut successes = RepoSet(Vec::new());
        let mut failures = RepoSet(Vec::new());
        for repo in repos.paths() {
            let target = crate::paths::resolve_lenient(&if target_arg.is_absolute() { target_arg.clone() } else { repo.join(&target_arg) })?;
            if crate::fs::is_dir(&target)? {
                successes.insert(target);
            } else {
                failures.insert(repo.clone());
            }
        }
        let outcome = |repos: RepoSet, cwd_certain: bool, status: Option<bool>| SimpleOutcome {
            repos,
            cwd_certain,
            status,
            calls: Vec::new(),
            engine_calls: engine_calls.clone(),
        };
        if execute.is_none() {
            return Ok(outcome(repos.union(&successes).union(&failures), false, None));
        }
        Ok(match (successes.len(), failures.len()) {
            (_, 0) if successes.len() > 0 => outcome(successes, cwd_certain, Some(true)),
            (0, _) if failures.len() > 0 => outcome(failures, cwd_certain, Some(false)),
            _ => outcome(successes.union(&failures), false, None),
        })
    }
}

/// `_shell_indirect_git_argvs(command)` — 간접 실행 명령(`bash -c`·`eval`·`xargs`·`alias` 등)의 인자 속 git 파괴 호출 argv.
fn shell_indirect_git_argvs(values: &[String], os: Os) -> Vec<Vec<String>> {
    let index = command_word_index(values, os);
    let Some(word) = values.get(index) else { return Vec::new() };
    // 괄호 하위 셸·명령 치환이 명령 낱말에 붙은 git(`(git …`·`$(git …`)은 파서가 git 으로 읽지 못한다.
    if word.starts_with(['$', '(', '`']) && pm_core::shell_command::command_name(word.trim_start_matches(['$', '(', '`']), os) == GIT_WORD {
        return indirect_git_destructive_argvs(&values[index..].join(" "), os);
    }
    match indirect_executor(values, index, os) {
        Some((_, arguments)) => indirect_git_destructive_argvs(&arguments.join(" "), os),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 앞 거르기는 Python `_GIT_COMMAND_PREFILTER` 의 경계를 따르고, 이름은 대소문자를 가리지 않으며 끝 `.exe` 를 받는다(D7).
    #[test]
    fn git_word_prefilter_follows_python_boundaries() {
        for (text, expected) in [
            ("git status", true),
            ("ls && git", true),
            ("x=1 git<in", true),
            ("[git, branch]", true),
            ("echo git,", true),
            ("/usr/bin/git reset", true),
            ("C:\\x\\git.exe reset", true),
            ("GIT.EXE reset", true),
            ("Git reset", true),
            ("github.com", false),
            ("legit stuff", false),
            ("my-git x", false),
            (".git/config", false),
            ("gitk", false),
            ("git.exes", false),
            ("cargo test", false),
            ("", false),
        ] {
            assert_eq!(git_word_present(text), expected, "{text:?}");
        }
    }

    /// 앞 거르기가 판독보다 약하지 않다 — 시험 입력 목록(Python 시험 목록 자료, 두 판 대조 사례, escape·따옴표로 쪼갠 낱말)의
    /// 모든 명령을 문법 셋으로 읽어, 앞 거르기가 음성인데 판독이 git·`pm`·삭제 호출이나 잔존 `cd` 를 찾는 명령이 0개다. git 을
    /// 부르면 가짜 실행기가 멈춘다(판독은 git 을 부르지 않는다).
    #[test]
    fn prefilter_has_no_negative_for_commands_the_reading_reads() {
        use crate::clock::SystemClock;
        use crate::ctx::Ctx;
        use crate::git::scripted::ScriptedGit;
        use crate::out::{Encoding, Out, Sink};
        use crate::user_home::SystemPasswd;
        use pm_pycompat::pyjson::{loads, JValue};

        fn strings(value: &JValue, found: &mut Vec<String>) {
            match value {
                JValue::Str(text) => found.push(text.clone()),
                JValue::Arr(items) => items.iter().for_each(|item| strings(item, found)),
                JValue::Obj(pairs) => pairs.iter().for_each(|(_, item)| strings(item, found)),
                _ => {}
            }
        }
        let mut commands: Vec<String> = Vec::new();
        let lists = loads(include_str!("../../tests/fixtures/guard_python_lists.json")).unwrap();
        let JValue::Obj(pairs) = &lists else { panic!() };
        for (key, value) in pairs {
            let JValue::Arr(rows) = value else { continue };
            for row in rows {
                let mut words = Vec::new();
                strings(row, &mut words);
                if matches!(key.as_str(), "slot_destructive" | "slot_allowed" | "slot_write_forms") {
                    // 인자 목록 — git 명령으로 이어 붙인 꼴과 글 하나하나.
                    commands.push(format!("git {}", words.join(" ")));
                }
                commands.extend(words);
            }
        }
        let cases = loads(include_str!("../../tests/fixtures/guard_cases.json")).unwrap();
        let JValue::Arr(cases) = &cases else { panic!() };
        for case in cases {
            for key in ["command", "prompt"] {
                if let Some(text) = case.get(key).and_then(JValue::as_str) {
                    commands.push(text.to_string());
                }
            }
            if let Some(input) = case.get("input") {
                strings(input, &mut commands);
            }
        }
        for text in [
            "g\\it reset --hard", "g^it reset --hard", "g`it reset --hard", "r\\m -rf work/code_1", "\"g\"it status", "g''it status",
            "p\\m bootstrap --task t", "p^m bootstrap --task t", "\\cd work && git status", "c\\d work; ls", "G\\IT.exe reset --hard",
            "echo x; g\\it commit -m x", "x & g^it reset --hard", "Remove-I`tem -Recurse work", "rm\\dir work", "un\\link x",
        ] {
            commands.push(text.to_string());
        }
        assert!(commands.len() > 800, "{}", commands.len());

        let dir = crate::tempdir::TempDir::new();
        let home = crate::paths::home_at(dir.path(), None, Some(dir.path())).unwrap();
        let env = crate::env::Env::from_pairs(Vec::<(String, String)>::new());
        let git = ScriptedGit::new();
        let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(), sink());
        let ctx = Ctx { home, cwd: dir.path(), env: &env, git: &git, out: &out, clock: &SystemClock };
        let passwd = SystemPasswd;
        let mut missed = Vec::new();
        for os in [Os::Other, Os::Windows] {
            let site = super::super::GuardSite { session: "S", cwd: dir.path(), main_thread: true, harness: "claude", permission: None, os, passwd: &passwd };
            let guard = Guard::new(&ctx, &site).unwrap();
            for command in &commands {
                for syntax in [Syntax::Bash, Syntax::PowerShell, Syntax::Cmd] {
                    let (executable, _) = strip_heredoc_bodies(command);
                    let text = normalize_line_continuations(&executable, syntax);
                    if guard.prefilter_candidates(&text, syntax) != (false, false) {
                        continue;
                    }
                    let read = guard.full_reading(&text, syntax, true, false).unwrap();
                    let found = !read.invocations.is_empty() || !read.engine_invocations.is_empty() || !read.removal_invocations.is_empty();
                    if found || read.persistent_cd {
                        missed.push(format!("{os:?} {syntax:?}: {command}"));
                    }
                }
            }
        }
        assert!(missed.is_empty(), "앞 거르기 음성인데 판독이 찾은 명령 {}개: {missed:#?}", missed.len());
    }

    #[test]
    fn repo_set_keeps_text_order_without_repeats() {
        let set = RepoSet::from_paths([PathBuf::from("/a/b"), PathBuf::from("/a-b"), PathBuf::from("/a/b")]);
        assert_eq!(set.paths(), [PathBuf::from("/a-b"), PathBuf::from("/a/b")]);
    }
}
