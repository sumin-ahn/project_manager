//! 위임 실행 인자와 격리 경로 연결 (Python `infra/harness/delegate_transport.py`).
//!
//! 시도 한 번의 argv·표준 입력·전달 파일·격리 폴더를 함께 준비한다. 읽기 역할은 격리 폴더 하나만 실행 권한에 연결하고(codex
//! `-s workspace-write` + `-C <격리 폴더>`, claude `--add-dir`, opencode 역할 agent 확인), 권한을 올리기 전에 쓰기 대상을 실제로
//! 만들어 보고 확인한다. 쓰기 역할 codex 는 `-C` 실경로가 작업 폴더일 때만 git 메타데이터 폴더를 `--add-dir` 로 연다. git 조회는
//! `ctx.git` 으로 한다(D10). argv·프롬프트에 넣는 경로가 UTF-8 이 아니면 `DelegateError` 다(D12).

use crate::ctx::Ctx;
use crate::fs::FsError;
use crate::harness::contract::{
    build_claude_argv, build_codex_argv, build_opencode_argv, read_codex_global_section, with_codex_workspace_dirs, CODEX_SANDBOX,
};
use crate::harness::delegate_temp::{
    assert_opencode_transport_path, assert_path_entry_not_symlink, cleanup_attempt_transport,
    create_read_role_temp, read_tmp_attempt_name, read_tmp_parent, save_opencode_transport_prompt, warn_read_tmp_cleanup_failure,
    writable_component, ReadRoleTemp, StepFailure, TransportError, TransportPrompt,
};
use crate::out::Out;
use crate::process::ChildEnv;
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_run_rules::{
    read_tmp_harness, READ_ROLES, READ_TMP_ARGV_MODE_ADD_DIR, READ_TMP_ARGV_MODE_ROLE_AGENT, READ_TMP_ARGV_MODE_WORKSPACE_ADD_DIR,
};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::shell_render::{render_shell_command, render_shell_token};
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list, py_splitlines, py_strip};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// 쓰기 확인 파일 이름(짧게 — Windows 경로 예산을 산출물보다 더 먹지 않는다).
const WRITE_PROBE_PREFIX: &str = ".pmw";
const WRITE_PROBE_SUFFIX_HEX: usize = 8;
const WRITE_PROBE_NAME_ATTEMPTS: usize = 3;
#[cfg(unix)]
const WRITE_PROBE_MODE: u32 = 0o600;
/// 원 작업공간 codex 실행에서 git 이 쓰는 메타데이터 위치 조회.
const GIT_METADATA_QUERY: [&str; 3] = ["rev-parse", "--git-common-dir", "--git-dir"];
const GIT_METADATA_LINE_COUNT: usize = 2;
const GIT_TOPLEVEL_QUERY: [&str; 2] = ["rev-parse", "--show-toplevel"];
/// 띄우기 직전 재확인을 통과한 전달 파일 결합 방식.
const LAUNCH_BINDING_LEXICAL: &str = "lexical";
/// 읽기 역할 자식 환경에 더하는 키.
const READ_TMP_ENV_TMPDIR: &str = "TMPDIR";
const READ_TMP_ENV_TMP: &str = "TMP";
const READ_TMP_ENV_TEMP: &str = "TEMP";
const BYTECODE_ENV: (&str, &str) = ("PYTHONDONTWRITEBYTECODE", "1");

/// argv·프롬프트에 싣는 경로 글. UTF-8 이 아니면 대리 문자로 싣지 않고 오류다(D12).
pub(crate) fn utf8_path(path: &Path) -> Result<&str, DelegateError> {
    path.to_str().ok_or_else(|| DelegateError::new(format!("경로가 UTF-8 이 아님: {}", crate::paths::display(path))))
}

fn contract_error(error: crate::harness::contract::HarnessContractError) -> DelegateError {
    DelegateError::new(error.to_string())
}

/// `_opencode_transport_launch_target(transport, argv)` — 띄우기 직전 글자 경로 포함과 부모·파일 항목이 링크 아님을 다시 본다.
/// 통과하면 결합 방식을 `lexical` 로 적는다.
pub fn opencode_transport_launch_target(prompt: &mut TransportPrompt, argv: &[String]) -> Result<(Vec<String>, PathBuf), DelegateError> {
    assert_opencode_transport_path(&prompt.sandbox, &prompt.path)?;
    assert_path_entry_not_symlink(prompt.path.parent().unwrap_or(&prompt.sandbox), "opencode prompt 전달 부모")?;
    assert_path_entry_not_symlink(&prompt.path, "opencode prompt 전달 사본")?;
    prompt.launch_binding_mode = Some(LAUNCH_BINDING_LEXICAL);
    Ok((argv.to_vec(), prompt.sandbox.clone()))
}

/// `_write_probe_name()` — `.pmw<16진 8자>`.
fn write_probe_name() -> Result<String, EngineError> {
    Ok(format!("{WRITE_PROBE_PREFIX}{}", &crate::random::uuid4_hex()?[..WRITE_PROBE_SUFFIX_HEX]))
}

/// `_probe_writable_target(path, label=)` — 권한을 올리기 전에 그 폴더에 실제로 파일을 만들어 본다. 실패는 read-only 로 낮추지
/// 않고 사유와 함께 오류다. 확인 파일을 지우지 못하면 경고만 쓴다(격리 폴더 정리가 함께 지운다).
fn probe_writable_target(out: &Out, path: &Path, label: &str) -> Result<(), StepFailure> {
    let shown = crate::paths::display(path);
    if !crate::fs::is_dir(path).map_err(EngineError::from)? {
        return Err(DelegateError::new(format!("{label} 쓰기 대상이 디렉터리가 아님: {shown} — 권한을 낮추지 않고 중단합니다.")).into());
    }
    let mut last_exists: Option<String> = None;
    for _ in 0..WRITE_PROBE_NAME_ATTEMPTS {
        let candidate = path.join(write_probe_name()?);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, WRITE_PROBE_MODE);
        match options.open(&candidate) {
            Ok(file) => {
                drop(file);
                if let Err(error) = std::fs::remove_file(&candidate) {
                    warn_read_tmp_cleanup_failure(out, &candidate, &FsError::io(error, &candidate).to_string());
                }
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                last_exists = Some(FsError::io(error, &candidate).to_string());
            }
            Err(error) => {
                let failure = FsError::io(error, &candidate);
                return Err(DelegateError::new(format!(
                    "{label} 쓰기 대상 실측 실패: {shown}: {}: {failure} — 권한을 read-only 로 낮추지 않고 중단합니다.",
                    failure.type_name()
                ))
                .into());
            }
        }
    }
    Err(DelegateError::new(format!(
        "{label} 쓰기 대상 실측 실패: {shown}: 프로브 이름이 {WRITE_PROBE_NAME_ATTEMPTS}회 연속 다른 쪽이 먼저 차지함: {} — 권한을 read-only 로 \
         낮추지 않고 중단합니다.",
        last_exists.unwrap_or_default()
    ))
    .into())
}

/// `_apply_read_tmp_argv` — 하네스 실측 수단으로 격리 폴더 하나만 실행 권한 범위에 연결한다.
fn apply_read_tmp_argv(
    out: &Out,
    argv: Vec<String>,
    harness: &str,
    role: &str,
    read_tmp: Option<&ReadRoleTemp>,
    cluster_run_dir: Option<&Path>,
) -> Result<Vec<String>, StepFailure> {
    let Some(read_tmp) = read_tmp.filter(|_| READ_ROLES.contains(&role)) else { return Ok(argv) };
    let Some(row) = read_tmp_harness(harness) else {
        return Err(DelegateError::new(format!("read 역할 하네스 선언 밖: {}", py_repr_str(harness))).into());
    };
    let mode = row.argv_mode;
    probe_writable_target(out, &read_tmp.writable_path, "read 역할 임시")?;
    if mode == READ_TMP_ARGV_MODE_WORKSPACE_ADD_DIR {
        if let Some(run_dir) = cluster_run_dir {
            probe_writable_target(out, run_dir, "ticket 사본")?;
        }
    }
    if cluster_run_dir.is_some() && mode != READ_TMP_ARGV_MODE_WORKSPACE_ADD_DIR {
        out.err_line(&format!(
            "경고: {harness} {role} ticket 사본은 단일-path write 격리를 보장하지 못합니다. 역할 규약과 위임 전후 git/touches 감사로 변경 범위를 \
             드러내며 선택한 {harness} target으로 계속 실행합니다."
        ));
    }
    let mut adjusted = argv;
    if mode == READ_TMP_ARGV_MODE_WORKSPACE_ADD_DIR {
        let Some(sandbox_index) = adjusted.iter().position(|token| token == "-s") else {
            return Err(DelegateError::new("codex read 역할 argv에 기대한 -s read-only 계약이 없음").into());
        };
        if adjusted.get(sandbox_index + 1).map(String::as_str) != Some("read-only") {
            return Err(DelegateError::new("codex read 역할 argv의 sandbox가 read-only가 아님 — workspace/add-dir로 안전하게 치환하지 않는다").into());
        }
        adjusted[sandbox_index + 1] = "workspace-write".to_string();
        let Some(cwd_index) = adjusted.iter().position(|token| token == "-C") else {
            return Err(DelegateError::new("codex read 역할 argv에 -C 실행 root가 없음").into());
        };
        if cwd_index + 1 >= adjusted.len() {
            return Err(DelegateError::new("codex read 역할 argv의 -C 실행 root 값이 없음").into());
        }
        adjusted[cwd_index + 1] = utf8_path(&read_tmp.path)?.to_string();
        if let Some(run_dir) = cluster_run_dir {
            adjusted = with_codex_workspace_dirs(&adjusted, &[utf8_path(run_dir)?.to_string()]).map_err(contract_error)?;
        }
    } else if mode == READ_TMP_ARGV_MODE_ADD_DIR {
        adjusted.extend(["--add-dir".to_string(), utf8_path(&read_tmp.path)?.to_string()]);
    } else if mode == READ_TMP_ARGV_MODE_ROLE_AGENT {
        let Some(agent_index) = adjusted.iter().position(|token| token == "--agent") else {
            return Err(DelegateError::new("opencode read 역할 argv에 기대한 --agent <role> 계약이 없음").into());
        };
        if adjusted.get(agent_index + 1).map(String::as_str) != Some(role) {
            return Err(DelegateError::new("opencode read 역할 argv가 custom 역할 agent와 불일치함 — default agent로 수준을 낮추지 않는다").into());
        }
    }
    Ok(adjusted)
}

/// `Path.resolve()`(엄격하지 않음) — 상대 경로는 이 프로세스 현재 폴더 기준.
fn resolved(path: &Path) -> Result<PathBuf, EngineError> {
    let absolute = std::path::absolute(path).map_err(|error| EngineError::from(FsError::io(error, path)))?;
    crate::paths::resolve_lenient(&absolute)
}

/// `_git_metadata_write_roots(cwd)` — 그 저장소의 common_dir·git_dir 실경로(같으면 하나). 조회 실패·깨진 출력·없는 경로는 원인을
/// 담은 `DelegateError` 다(빈 목록으로 이어가지 않는다).
fn git_metadata_write_roots(ctx: &Ctx, cwd: &Path) -> Result<Vec<PathBuf>, StepFailure> {
    let mut command = vec!["git".to_string(), "-C".to_string(), crate::paths::display(cwd)];
    command.extend(GIT_METADATA_QUERY.iter().map(|arg| arg.to_string()));
    let shown = command.join(" ");
    let timeout = crate::git::env_git_timeout(ctx.env, crate::git::GIT_TIMEOUT_VAR, crate::git::WORKTREE_GIT_TIMEOUT_DEFAULT)?;
    let output = ctx
        .git
        .run(cwd, &GIT_METADATA_QUERY, &[], timeout)
        .map_err(|error| DelegateError::new(format!("git 메타데이터 위치 조회 실패(호출 전 중단): {shown}: {error}")))?;
    if output.code != 0 {
        let detail = [py_strip(&output.stderr), py_strip(&output.stdout)].into_iter().find(|text| !text.is_empty()).unwrap_or("원인 미상");
        return Err(DelegateError::new(format!(
            "git 메타데이터 위치 조회 실패 rc={}(호출 전 중단): {shown}: {detail}",
            output.code
        ))
        .into());
    }
    let lines = py_splitlines(&output.stdout, false);
    if lines.len() != GIT_METADATA_LINE_COUNT || lines.iter().any(|line| py_strip(line).is_empty()) {
        return Err(DelegateError::new(format!(
            "git 메타데이터 위치 조회 출력이 두 경로가 아님(호출 전 중단): {shown}: {}",
            py_repr_str_list(&lines)
        ))
        .into());
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for line in lines {
        // git 은 상대 경로를 조회한 폴더(`-C` 값) 기준으로 답한다(같은 답 안에서도 절대·상대가 섞인다). 절대 답은 join 이 그대로 둔다.
        let candidate = cwd.join(line);
        let unresolved = |cause: String| DelegateError::new(format!("git 메타데이터 위치 해소 실패(호출 전 중단): {line}: {cause}"));
        let real = resolved(&candidate).map_err(|error| unresolved(error.detail))?;
        let meta = std::fs::metadata(&real).map_err(|error| unresolved(FsError::io(error, &real).to_string()))?;
        if !meta.is_dir() {
            return Err(DelegateError::new(format!("git 메타데이터 위치가 디렉터리가 아님(호출 전 중단): {}", crate::paths::display(&real))).into());
        }
        roots.push(real);
    }
    if roots[0] == roots[1] {
        roots.truncate(1);
    }
    Ok(roots)
}

/// `_apply_workspace_git_dirs(argv, mode, source_cwd)` — 최종 argv 가 원 작업공간을 workspace-write 로 열면 그 git 메타데이터 폴더를
/// 더한다. 판정 입력은 역할이 아니라 최종 sandbox 와 `-C` 실경로다.
pub fn apply_workspace_git_dirs(ctx: &Ctx, argv: Vec<String>, mode: &str, cwd: &Path) -> Result<Result<Vec<String>, DelegateError>, EngineError> {
    finish(apply_workspace_git_dirs_step(ctx, argv, mode, cwd))
}

fn apply_workspace_git_dirs_step(ctx: &Ctx, argv: Vec<String>, mode: &str, cwd: &Path) -> Result<Vec<String>, StepFailure> {
    if mode != READ_TMP_ARGV_MODE_WORKSPACE_ADD_DIR {
        return Ok(argv);
    }
    let (_exec_index, global) = read_codex_global_section(&argv).map_err(contract_error)?;
    let sandbox = global.iter().rev().find(|(option, _)| option == "-s").map(|(_, value)| value.as_str());
    if !sandbox.is_some_and(|value| CODEX_SANDBOX.iter().any(|(_, declared)| *declared == value)) {
        let shown = sandbox.map_or_else(|| "None".to_string(), py_repr_str);
        return Err(DelegateError::new(format!("codex argv 의 sandbox 값이 선언 밖: {shown}")).into());
    }
    let write = CODEX_SANDBOX.iter().find(|(kind, _)| *kind == "write").map(|(_, value)| *value);
    if sandbox != write {
        return Ok(argv);
    }
    let Some(cwd_index) = argv.iter().position(|token| token == "-C") else {
        return Err(DelegateError::new("codex argv 에 -C 실행 root 가 없음").into());
    };
    let Some(exec_root) = argv.get(cwd_index + 1) else {
        return Err(DelegateError::new("codex argv 의 -C 실행 root 값이 없음").into());
    };
    if resolved(Path::new(exec_root))? != resolved(cwd)? {
        return Ok(argv);
    }
    let roots = git_metadata_write_roots(ctx, cwd)?;
    let texts = roots.iter().map(|root| utf8_path(root).map(str::to_string)).collect::<Result<Vec<_>, _>>()?;
    Ok(with_codex_workspace_dirs(&argv, &texts).map_err(contract_error)?)
}

fn finish<T>(outcome: Result<T, StepFailure>) -> Result<Result<T, DelegateError>, EngineError> {
    match outcome {
        Ok(value) => Ok(Ok(value)),
        Err(StepFailure::Delegate(error)) => Ok(Err(error)),
        Err(StepFailure::Engine(error)) => Err(error),
    }
}

/// `_retarget_exec_root_preamble(cwd, exec_root, writable_path)` — 실행 root 를 다시 잡은 읽기 실행에 검토 대상·실행 root·쓰기 경로
/// 절대값과 `-C <절대경로>` 예시 명령을 싣는다.
pub fn retarget_exec_root_preamble(os: Os, cwd: &Path, exec_root: &Path, writable: &Path) -> Result<String, DelegateError> {
    let (cwd, exec_root, writable) = (utf8_path(cwd)?, utf8_path(exec_root)?, utf8_path(writable)?);
    let command = |tail: &[&str]| {
        let mut argv = vec!["git", "-C", cwd];
        argv.extend_from_slice(tail);
        render_shell_command(os, &argv)
    };
    Ok(format!(
        "[격리 실행 좌표 — 엔진 값]\n검토 대상(diff·git 상태·회귀 소스) 절대경로: {cwd}\n이 프로세스의 실행 root(-C): {exec_root} — 이 경로는 검토 \
         대상이 아니다(격리를 위해 매번 새로 만드는 빈 디렉터리다 — 검토 대상의 source·tests가 없다).\n다만 그 자리는 저장소 안의 무시되는 런타임 \
         폴더라 `-C` 없는 git 명령은 검토 대상이 아닌 저장소로 해소될 수 있다 — git 은 아래처럼 항상 `-C <절대경로>`로 실행하라.\n쓰기 가능 임시 \
         경로: {writable}\npwd를 가정하지 말고 절대경로 플래그로 명령하라 — 예:\n  {}\n  {}\n  {}\n",
        command(&["status", "--short"]),
        command(&["diff", "--cached"]),
        command(&["rev-parse", "HEAD"]),
    ))
}

/// `_predict_read_tmp_paths(home, harness)` — dry-run 전용. 만들지 않고 이름 규칙의 대표 경로(격리 폴더, 쓰기 자리)를 낸다.
pub fn predict_read_tmp_paths(home: &Home, harness: &str) -> Result<(PathBuf, PathBuf), EngineError> {
    let (temp_parent, _parent_name) = read_tmp_parent(home, harness)?;
    let attempt_path = temp_parent.join(read_tmp_attempt_name()?);
    let writable_path = match writable_component(harness) {
        Some(component) => attempt_path.join(component),
        None => attempt_path.clone(),
    };
    Ok((attempt_path, writable_path))
}

/// `_read_tmp_prompt_note(harness, cwd, read_tmp)` — 실제 경로·쓰기 자리·작업 폴더 쓰기 금지를 읽기 역할 프롬프트 앞에 싣는다.
fn read_tmp_prompt_note(os: Os, harness: &str, cwd: &Path, read_tmp: &ReadRoleTemp) -> Result<String, DelegateError> {
    let Some(row) = read_tmp_harness(harness) else {
        return Err(DelegateError::new(format!("read 역할 하네스 선언 밖: {}", py_repr_str(harness))));
    };
    let (path, writable, cwd_text) = (utf8_path(&read_tmp.path)?, utf8_path(&read_tmp.writable_path)?, utf8_path(cwd)?);
    let env_note = if row.tmp_temp_use_writable_path {
        format!("TMPDIR은 권한 glob 기준인 {path}, TMP/TEMP는 실제 쓰기 가능한 {writable}를 가리킨다")
    } else {
        format!("TMPDIR/TMP/TEMP가 모두 {path}를 가리킨다")
    };
    let (codex_note, preamble) = if row.retarget_exec_root {
        (
            format!(" Codex 실행 root도 {path}로 옮겼으므로 worktree 명령은 절대경로를 쓰거나 `cd {}` 뒤 실행하라.", render_shell_token(os, cwd_text)),
            format!("\n\n{}", retarget_exec_root_preamble(os, cwd, &read_tmp.path, &read_tmp.writable_path)?),
        )
    } else {
        (String::new(), String::new())
    };
    Ok(format!(
        "read 역할 실행용 격리 임시 디렉터리: {writable}. 실행 환경의 {env_note}. 시험·빌드가 만드는 산출물은 이 경로에만 쓰고 \
         worktree({cwd_text})에는 어떤 파일도 만들거나 수정하지 마라. PYTHONDONTWRITEBYTECODE=1도 설정되어 있다. 하네스 권한 근거: \
         {harness}.{codex_note}{preamble}"
    ))
}

/// `_preflight_codex_read_exec_root(cwd)` — codex 읽기 역할을 띄우기 전에 `--cwd` 가 저장소 최상위인지 본다. git 을 띄우지 못하는
/// 것은 엔진 오류, 저장소 아님·최상위 불일치는 안쪽 `DelegateError` 다.
pub(crate) fn preflight_codex_read_exec_root(ctx: &Ctx, cwd: &Path) -> Result<Result<(), DelegateError>, EngineError> {
    let resolved_cwd = resolved(cwd)?;
    let timeout = crate::git::env_git_timeout(ctx.env, crate::git::GIT_TIMEOUT_VAR, crate::git::WORKTREE_GIT_TIMEOUT_DEFAULT)?;
    let output = ctx.git.run(&resolved_cwd, &GIT_TOPLEVEL_QUERY, &[], timeout)?;
    let shown_cwd = crate::paths::display(&resolved_cwd);
    if output.code != 0 {
        let cause = [py_strip(&output.stderr), py_strip(&output.stdout)].into_iter().find(|text| !text.is_empty()).unwrap_or("원인 미상");
        return Ok(Err(DelegateError::new(format!(
            "codex read 역할 preflight 실패 — --cwd 가 git 저장소가 아님(호출 전 중단): cwd={shown_cwd} · {cause}"
        ))));
    }
    let toplevel = resolved(Path::new(py_strip(&output.stdout)))?;
    if toplevel != resolved_cwd {
        return Ok(Err(DelegateError::new(format!(
            "codex read 역할 preflight 실패 — 실행 root 불일치(호출 전 중단): --cwd={shown_cwd} · git toplevel={} (--cwd 는 저장소 최상위여야 \
             한다)",
            crate::paths::display(&toplevel)
        ))));
    }
    Ok(Ok(()))
}

fn set_env(env: &mut ChildEnv, key: &str, value: OsString) {
    match env.iter_mut().find(|(name, _)| name == key) {
        Some((_, slot)) => *slot = value,
        None => env.push((OsString::from(key), value)),
    }
}

/// `_apply_read_tmp_env(env, harness, read_tmp)` — 정제된 자식 환경에 격리 임시 경로와 바이트코드 끄기를 더한다.
pub(crate) fn apply_read_tmp_env(mut env: ChildEnv, harness: &str, read_tmp: Option<&ReadRoleTemp>) -> ChildEnv {
    let Some(read_tmp) = read_tmp else { return env };
    let writable = read_tmp_harness(harness).is_some_and(|row| row.tmp_temp_use_writable_path);
    let temp = if writable { &read_tmp.writable_path } else { &read_tmp.path };
    set_env(&mut env, READ_TMP_ENV_TMPDIR, read_tmp.path.clone().into_os_string());
    set_env(&mut env, READ_TMP_ENV_TMP, temp.clone().into_os_string());
    set_env(&mut env, READ_TMP_ENV_TEMP, temp.clone().into_os_string());
    set_env(&mut env, BYTECODE_ENV.0, OsString::from(BYTECODE_ENV.1));
    env
}

/// `_build_target_argv` — 하네스별 argv. opencode 는 전달 파일 경로가 있어야 한다.
pub fn build_target_argv(
    harness: &str,
    model: &str,
    reasoning: Option<&str>,
    role: &str,
    cwd: &Path,
    prompt_file: Option<&Path>,
    resume: Option<&str>,
) -> Result<Vec<String>, DelegateError> {
    let argv = match harness {
        "codex" => build_codex_argv(model, reasoning, role, Some(utf8_path(cwd)?), resume),
        "claude" => build_claude_argv(model, reasoning, role, resume),
        _ => {
            let Some(prompt_file) = prompt_file else {
                return Err(DelegateError::new(format!("{harness} 전달 파일 경로가 없음 — argv 를 만들지 않는다.")));
            };
            build_opencode_argv(model, reasoning, role, utf8_path(prompt_file)?)
        }
    };
    argv.map_err(contract_error)
}

/// 시도 한 번의 전달 준비 결과.
pub struct PreparedTransport {
    pub argv: Vec<String>,
    /// 표준 입력으로 줄 합성 프롬프트(opencode 는 없음).
    pub stdin: Option<String>,
    pub prompt: Option<TransportPrompt>,
    pub read_tmp: Option<ReadRoleTemp>,
}

/// `_prepare_attempt_transport` 의 인자.
pub struct TransportSpec<'a> {
    pub harness: &'a str,
    pub model: &'a str,
    pub reasoning: Option<&'a str>,
    pub role: &'a str,
    pub cwd: &'a Path,
    pub prompt: &'a str,
    pub resume: Option<&'a str>,
    pub cluster_run_dir: Option<&'a Path>,
}

/// `_prepare_attempt_transport` — 하네스 wire 와 격리 폴더를 시도 단위로 준비한다. 실패하면 만든 것을 지우고 실패를 돌려준다.
pub(crate) fn prepare_attempt_transport(ctx: &Ctx, spec: &TransportSpec) -> Result<PreparedTransport, StepFailure> {
    let read_role = READ_ROLES.contains(&spec.role);
    let read_tmp = if read_role {
        match create_read_role_temp(ctx, spec.harness, spec.cwd)? {
            Ok(temp) => Some(temp),
            Err(error) => return Err(error.into()),
        }
    } else {
        None
    };
    let mut prompt: Option<TransportPrompt> = None;
    let outcome = (|| -> Result<(Vec<String>, Option<String>), StepFailure> {
        let mode = read_tmp_harness(spec.harness).map_or("", |row| row.argv_mode);
        let outgoing = match &read_tmp {
            Some(temp) => format!("{}\n\n{}", read_tmp_prompt_note(Os::CURRENT, spec.harness, spec.cwd, temp)?, spec.prompt),
            None => spec.prompt.to_string(),
        };
        if spec.harness == "opencode" {
            let saved = save_opencode_transport_prompt(ctx, spec.cwd, &outgoing).map_err(transport_failure)?;
            assert_opencode_transport_path(&saved.sandbox, &saved.path)?;
            let built = build_target_argv(spec.harness, spec.model, spec.reasoning, spec.role, &saved.sandbox, Some(&saved.path), None);
            prompt = Some(saved);
            let argv = apply_read_tmp_argv(ctx.out, built?, spec.harness, spec.role, read_tmp.as_ref(), spec.cluster_run_dir)?;
            return Ok((apply_workspace_git_dirs_step(ctx, argv, mode, spec.cwd)?, None));
        }
        let built = build_target_argv(spec.harness, spec.model, spec.reasoning, spec.role, spec.cwd, None, spec.resume)?;
        let argv = apply_read_tmp_argv(ctx.out, built, spec.harness, spec.role, read_tmp.as_ref(), spec.cluster_run_dir)?;
        Ok((apply_workspace_git_dirs_step(ctx, argv, mode, spec.cwd)?, Some(outgoing)))
    })();
    match outcome {
        Ok((argv, stdin)) => Ok(PreparedTransport { argv, stdin, prompt, read_tmp }),
        Err(failure) => {
            cleanup_attempt_transport(prompt, read_tmp, ctx.out);
            Err(failure)
        }
    }
}

/// 전달 폴더 준비 실패 → 단계 실패. 이미 있는 시도 폴더와 쓰기 실패는 Python 처럼 OS 오류(엔진 오류)다.
fn transport_failure(error: TransportError) -> StepFailure {
    match error {
        TransportError::Exists(error, path) => StepFailure::Engine(FsError::io(error, &path).into()),
        TransportError::Delegate(error) => StepFailure::Delegate(error),
        TransportError::Write(error) => StepFailure::Engine(error.into()),
        TransportError::Engine(error) => StepFailure::Engine(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::sh;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::{GitError, GitOutput, RealGit};
    use crate::harness::delegate_fixture::Fixture;
    use crate::harness::delegate_temp::cleanup_attempt_transport;

    const SESSION_ID: &str = "11111111-2222-3333-4444-555555555555";
    const NETWORK_OVERRIDE: &str = "sandbox_workspace_write.network_access=true";

    fn committed_repo(fixture: &Fixture, path: &Path) -> PathBuf {
        std::fs::create_dir_all(path).unwrap();
        sh(&fixture.env, path, &["init", "-q"]);
        std::fs::write(path.join("README"), "x\n").unwrap();
        sh(&fixture.env, path, &["add", "README"]);
        sh(&fixture.env, path, &["commit", "-q", "-m", "init"]);
        path.to_path_buf()
    }

    fn real(path: &Path) -> PathBuf {
        crate::paths::resolve_lenient(path).unwrap()
    }

    fn text(path: &Path) -> String {
        crate::paths::display(path)
    }

    /// exec 앞 전역 구간의 `--add-dir` 값.
    fn global_added_dirs(argv: &[String]) -> Vec<String> {
        let exec = argv.iter().position(|token| token == "exec").unwrap();
        argv[..exec].windows(2).filter(|pair| pair[0] == "--add-dir").map(|pair| pair[1].clone()).collect()
    }

    fn network_override_count(argv: &[String]) -> usize {
        argv.iter().filter(|token| *token == NETWORK_OVERRIDE).count()
    }

    fn roots(fixture: &Fixture, git: &dyn crate::git::GitRunner, cwd: &Path) -> Result<Vec<PathBuf>, DelegateError> {
        match git_metadata_write_roots(&fixture.ctx(git), cwd) {
            Ok(roots) => Ok(roots),
            Err(StepFailure::Delegate(error)) => Err(error),
            Err(StepFailure::Engine(error)) => panic!("{error:?}"),
        }
    }

    fn scripted(stdout: &'static str, code: i32, stderr: &'static str) -> ScriptedGit {
        ScriptedGit::new().answer(&GIT_METADATA_QUERY, move || ok(code, stdout, stderr))
    }

    /// Python `test_reanchor_preamble_carries_three_absolute_values_and_declaration`.
    #[test]
    fn reanchor_preamble_carries_three_absolute_values() {
        let (cwd, exec_root) = (Path::new("/w/repo"), Path::new("/w/isolated-tmp"));
        for os in [Os::Other, Os::Windows] {
            let text = retarget_exec_root_preamble(os, cwd, exec_root, exec_root).unwrap();
            assert!(text.contains("/w/repo") && text.contains("/w/isolated-tmp") && text.contains("검토 대상이 아니다"));
            for tail in ["diff --cached", "rev-parse HEAD", "status --short"] {
                assert!(text.contains(&format!("git -C {} {tail}", render_shell_token(os, "/w/repo"))), "{tail}");
            }
            assert!(!text.contains("pytest"));
        }
    }

    /// Python `test_predict_read_tmp_paths_has_no_side_effects`.
    #[test]
    fn predict_read_tmp_paths_has_no_side_effects() {
        let fixture = Fixture::new();
        for harness in ["codex", "opencode"] {
            let (path, writable) = predict_read_tmp_paths(&fixture.home, harness).unwrap();
            assert!(path.file_name().unwrap().to_string_lossy().starts_with("pm_delegate_read_"));
            assert!(!path.exists() && !writable.exists());
        }
    }

    /// Python `test_unresolved_write_target_is_loud_not_read_only_degrade`·`test_unresolved_ticket_copy_write_target_is_loud`.
    #[test]
    fn unresolved_write_target_is_loud() {
        let fixture = Fixture::new();
        let missing = fixture.dir.path().join("gone");
        let temp = ReadRoleTemp::detached(&missing, &missing);
        for (harness, argv) in [
            ("codex", build_codex_argv("m", None, "code-reviewer", Some("/w"), None).unwrap()),
            ("claude", build_claude_argv("m", None, "code-reviewer", None).unwrap()),
            ("opencode", build_opencode_argv("m", None, "code-reviewer", "/p").unwrap()),
        ] {
            match apply_read_tmp_argv(&fixture.out, argv, harness, "code-reviewer", Some(&temp), None) {
                Err(StepFailure::Delegate(error)) => assert!(error.message().contains("낮추지 않고"), "{}", error.message()),
                _ => panic!("{harness}"),
            }
        }
        let attempt = fixture.dir.path().join("attempt");
        std::fs::create_dir(&attempt).unwrap();
        let temp = ReadRoleTemp::detached(&attempt, &attempt);
        let copy = fixture.dir.path().join("gone/ticket-T-1.md");
        let argv = build_codex_argv("m", None, "code-reviewer", Some("/w"), None).unwrap();
        match apply_read_tmp_argv(&fixture.out, argv, "codex", "code-reviewer", Some(&temp), Some(&copy)) {
            Err(StepFailure::Delegate(error)) => assert!(error.message().contains("ticket 사본 쓰기 대상"), "{}", error.message()),
            _ => panic!(),
        }
    }

    /// Python `test_write_probe_name_stays_within_engine_artifact_budget`·`test_write_probe_fits_wherever_engine_artifacts_fit` 의
    /// 이름 예산과 남은 것 0.
    #[test]
    fn write_probe_name_is_short_and_leaves_nothing() {
        let budget = "01-code-reviewer.md".len();
        let (first, second) = (write_probe_name().unwrap(), write_probe_name().unwrap());
        assert!(first.len() <= budget && first != second && first.starts_with(WRITE_PROBE_PREFIX));
        let fixture = Fixture::new();
        let deep = fixture.dir.path().join("deep");
        std::fs::create_dir(&deep).unwrap();
        assert!(probe_writable_target(&fixture.out, &deep, "ticket 사본").is_ok());
        assert_eq!(std::fs::read_dir(&deep).unwrap().count(), 0);
    }

    /// Python `test_write_target_probe_measures_actual_write_not_existence`.
    #[cfg(unix)]
    #[test]
    fn write_target_probe_measures_actual_write() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        let target = fixture.dir.path().join("read-only-dir");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o500)).unwrap();
        let outcome = probe_writable_target(&fixture.out, &target, "read 역할 임시");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        match outcome {
            Err(StepFailure::Delegate(error)) => assert!(error.message().contains("쓰기 대상 실측 실패"), "{}", error.message()),
            _ => panic!("읽기 전용 폴더가 통과했다(root 환경?)"),
        }
    }

    /// Python `test_read_tmp_preamble_assumes_no_project_language` — Os 인자.
    #[test]
    fn read_tmp_preamble_assumes_no_project_language() {
        let fixture = Fixture::new();
        let attempt = fixture.dir.path().join("attempt");
        std::fs::create_dir(&attempt).unwrap();
        let temp = ReadRoleTemp::detached(&attempt, &attempt.join("opencode"));
        for os in [Os::Other, Os::Windows] {
            for harness in ["codex", "claude", "opencode"] {
                let note = read_tmp_prompt_note(os, harness, &fixture.dir.path().join("worktree"), &temp).unwrap();
                assert!(note.contains(&text(&temp.writable_path)) && note.contains("PYTHONDONTWRITEBYTECODE=1"));
                let without = note.replace(&text(fixture.dir.path()), "<경로>");
                assert!(!without.contains("pytest") && !without.contains("--basetemp") && !without.contains("cacheprovider"));
            }
        }
    }

    /// 두 판 대조 `note` 묶음 — 읽기 역할 안내 글과 실행 root 다시 잡기 안내(`Os` 둘).
    #[test]
    fn note_rows_match_python() {
        use crate::harness::delegate_fixture::check_dexec_bundle;
        use pm_pycompat::pyjson::JValue;
        let fixture = Fixture::new();
        check_dexec_bundle("note", &|name, a| {
            let os = if matches!(a[0], JValue::Bool(true)) { Os::Windows } else { Os::Other };
            let text = |index: usize| a[index].as_str().unwrap();
            match name {
                "delegate_transport::read_tmp_prompt_note" => {
                    // 값만 세운 격리 폴더(기술자는 이 시험의 홈).
                    let temp = ReadRoleTemp::detached_at(Path::new(text(3)), Path::new(text(4)), fixture.root());
                    JValue::Str(read_tmp_prompt_note(os, text(1), Path::new(text(2)), &temp).unwrap())
                }
                "delegate_transport::retarget_exec_root_preamble" => {
                    JValue::Str(retarget_exec_root_preamble(os, Path::new(text(1)), Path::new(text(2)), Path::new(text(3))).unwrap())
                }
                other => panic!("모르는 이름 {other}"),
            }
        });
    }

    /// D12: 작업 폴더 경로가 UTF-8 이 아니면 argv·프롬프트에 대리 문자로 싣지 않고 오류다.
    #[cfg(unix)]
    #[test]
    fn non_utf8_cwd_is_an_error() {
        use std::os::unix::ffi::OsStrExt;
        let cwd = PathBuf::from(std::ffi::OsStr::from_bytes(b"/w/\xff"));
        let error = build_target_argv("codex", "m", None, "developer", &cwd, None, None).unwrap_err();
        assert!(error.message().starts_with("경로가 UTF-8 이 아님: /w/"));
        assert!(retarget_exec_root_preamble(Os::Other, &cwd, Path::new("/t"), Path::new("/t")).is_err());
    }

    /// Python `test_metadata_worktree_opens_common_and_worktree_dirs`·`test_metadata_plain_clone_keeps_in_workspace_dot_git`·
    /// `test_metadata_subdirectory_cwd_resolves_to_repo_metadata`·`test_metadata_relative_gitdir_pointer`·
    /// `test_metadata_submodule_opens_only_its_module_dir`(실제 git).
    #[test]
    fn metadata_roots_follow_the_real_repository_shape() {
        let fixture = Fixture::new();
        let git = RealGit::new(&fixture.env).unwrap();
        let base = fixture.dir.path();
        let main = committed_repo(&fixture, &base.join("주 저장소 공백"));
        let worktree = base.join("작업 슬롯 1");
        sh(&fixture.env, &main, &["worktree", "add", "-q", "-b", "slot-branch", &text(&worktree)]);
        let worktree_git_dir = std::fs::read_dir(main.join(".git/worktrees")).unwrap().next().unwrap().unwrap().path();
        assert_eq!(roots(&fixture, &git, &worktree).unwrap(), [real(&main.join(".git")), real(&worktree_git_dir)]);
        let plain = committed_repo(&fixture, &base.join("plain"));
        assert_eq!(roots(&fixture, &git, &plain).unwrap(), [real(&plain.join(".git"))]);
        let sub = plain.join("pkg/inner");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(roots(&fixture, &git, &sub).unwrap(), [real(&plain.join(".git"))]);
        let work = base.join("work");
        let separate = base.join("meta/repo.git");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(separate.parent().unwrap()).unwrap();
        sh(&fixture.env, base, &["init", "-q", "--separate-git-dir", &text(&separate), &text(&work)]);
        std::fs::remove_file(work.join(".git")).unwrap();
        std::fs::write(work.join(".git"), "gitdir: ../meta/repo.git\n").unwrap();
        assert_eq!(roots(&fixture, &git, &work).unwrap(), [real(&separate)]);
        let upstream = committed_repo(&fixture, &base.join("upstream"));
        let parent = committed_repo(&fixture, &base.join("parent"));
        sh(&fixture.env, &parent, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &text(&upstream), "child"]);
        let child_roots = roots(&fixture, &git, &parent.join("child")).unwrap();
        assert_eq!(child_roots, [real(&parent.join(".git/modules/child"))]);
    }

    /// Python `test_metadata_minimal_root_set` — 가짜 GitRunner.
    #[test]
    fn metadata_minimal_root_set() {
        let fixture = Fixture::new();
        let base = fixture.dir.path();
        for (shape, expected_two) in [("same", false), ("git_inside_common", true), ("common_inside_git", true), ("independent", true)] {
            let root = base.join(shape);
            let (common, git_dir) = match shape {
                "same" => (root.join("common"), root.join("common")),
                "git_inside_common" => (root.join("common"), root.join("common/worktrees/slot")),
                "common_inside_git" => (root.join("gitdir/common"), root.join("gitdir")),
                _ => (root.join("common"), root.join("elsewhere/gitdir")),
            };
            std::fs::create_dir_all(&common).unwrap();
            std::fs::create_dir_all(&git_dir).unwrap();
            let stdout: &'static str = Box::leak(format!("{}\n{}\n", text(&common), text(&git_dir)).into_boxed_str());
            let git = scripted(stdout, 0, "");
            let found = roots(&fixture, &git, &root).unwrap();
            let expected = if expected_two { vec![real(&common), real(&git_dir)] } else { vec![real(&common)] };
            assert_eq!(found, expected, "{shape}");
            assert!(!found.contains(&real(&root)));
            assert_eq!(git.calls.borrow()[0].0, root);
        }
    }

    /// Python `test_failure_runner_exception_is_loud`·`test_failure_nonzero_exit_carries_code_and_diagnostic`·
    /// `test_failure_malformed_output_is_not_empty_roots`·`test_failure_missing_directory`·`test_failure_not_a_directory`.
    #[test]
    fn metadata_failures_are_loud() {
        let fixture = Fixture::new();
        let base = fixture.dir.path();
        let failures: [fn() -> Result<GitOutput, GitError>; 3] = [
            || Err(GitError::Missing),
            || Err(GitError::Timeout { argv: vec!["git".into()], after: std::time::Duration::from_secs(5) }),
            || Err(GitError::Io(std::io::Error::other("read failed"))),
        ];
        for failure in failures {
            let git = ScriptedGit::new().answer(&GIT_METADATA_QUERY, failure);
            assert!(roots(&fixture, &git, base).unwrap_err().message().contains("git 메타데이터 위치 조회 실패(호출 전 중단)"));
        }
        let error = roots(&fixture, &scripted("", 128, "fatal: not a git repository"), base).unwrap_err();
        assert!(error.message().contains("rc=128") && error.message().contains("not a git repository"));
        for stdout in ["", "\n", "/only/one\n", "/a\n/b\n/c\n", "/a\n\n"] {
            assert!(roots(&fixture, &scripted(stdout, 0, ""), base).unwrap_err().message().contains("두 경로가 아님"), "{stdout:?}");
        }
        let missing: &'static str = Box::leak(format!("{}\n{}\n", text(&base.join("gone")), text(base)).into_boxed_str());
        assert!(roots(&fixture, &scripted(missing, 0, ""), base).unwrap_err().message().contains("해소 실패"));
        std::fs::write(base.join("file"), "x").unwrap();
        let not_dir: &'static str = Box::leak(format!("{}\n{}\n", text(base), text(&base.join("file"))).into_boxed_str());
        assert!(roots(&fixture, &scripted(not_dir, 0, ""), base).unwrap_err().message().contains("디렉터리가 아님"));
    }

    /// Python `test_failure_relative_path` 를 바꿔 옮김: 상대 답은 오류가 아니라 조회한 폴더 기준으로 푼다(git 2.31 미만에는
    /// 절대 경로로 답하게 하는 옵션이 없어 하위 폴더에서 상대 답이 온다). 같은 답 안에 절대·상대가 섞여도 같은 폴더는 하나로 줄고,
    /// 풀어서 없는 경로는 여전히 해소 실패다.
    #[test]
    fn metadata_relative_answers_resolve_against_the_query_folder() {
        let fixture = Fixture::new();
        let root = fixture.dir.path().join("relative-answers");
        let inner = root.join("pkg").join("inner");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(&inner).unwrap();
        assert_eq!(roots(&fixture, &scripted(".git\n.git\n", 0, ""), &root).unwrap(), [real(&root.join(".git"))]);
        let mixed: &'static str = Box::leak(format!("../../.git\n{}\n", text(&root.join(".git"))).into_boxed_str());
        assert_eq!(roots(&fixture, &scripted(mixed, 0, ""), &inner).unwrap(), [real(&root.join(".git"))]);
        let error = roots(&fixture, &scripted("gone\n.git\n", 0, ""), &root).unwrap_err();
        assert!(error.message().contains("git 메타데이터 위치 해소 실패(호출 전 중단)"), "{}", error.message());
    }

    /// D10: git 출력이 UTF-8 이 아니면(손실 디코드로 대리 문자가 든 경로) 여전히 오류다.
    #[test]
    fn non_utf8_metadata_output_is_still_an_error() {
        let fixture = Fixture::new();
        let lossy: &'static str = Box::leak(format!("{}\n{}/\u{FFFD}git\n", text(fixture.dir.path()), text(fixture.dir.path())).into_boxed_str());
        let error = roots(&fixture, &scripted(lossy, 0, ""), fixture.dir.path()).unwrap_err();
        assert!(error.message().contains("git 메타데이터 위치 해소 실패(호출 전 중단)"), "{}", error.message());
    }

    fn apply(fixture: &Fixture, git: &dyn crate::git::GitRunner, argv: &[&str], cwd: &Path) -> Result<Vec<String>, DelegateError> {
        apply_workspace_git_dirs(&fixture.ctx(git), argv.iter().map(|token| token.to_string()).collect(), READ_TMP_ARGV_MODE_WORKSPACE_ADD_DIR, cwd).unwrap()
    }

    /// Python `test_failure_corrupt_argv`.
    #[test]
    fn corrupt_argv_is_loud() {
        let fixture = Fixture::new();
        let git = ScriptedGit::new();
        for (argv, expected) in [
            (vec!["codex", "-a", "never", "-s", "danger-full-access", "exec", "-C", "/w"], "선언 밖"),
            (vec!["codex", "-a", "never", "-s", "workspace-write", "exec", "--json"], "-C 실행 root"),
            (vec!["codex", "-a", "never", "-s", "workspace-write", "-C", "/w"], "exec"),
            (vec!["codex", "-a", "never", "-s"], "값이 없음"),
            (vec!["codex", "--json", "x", "-s", "read-only", "exec", "-C", "/w"], "손상"),
        ] {
            assert!(apply(&fixture, &git, &argv, fixture.dir.path()).unwrap_err().message().contains(expected), "{expected}");
        }
    }

    /// Python `test_metadata_write_argv_adds_global_root_and_network`·`test_resume_write_argv_keeps_add_dir_global_and_positionals_last`·
    /// `test_scope_write_role_with_other_exec_root_skips_lookup`(S14).
    #[test]
    fn write_argv_adds_git_roots_only_for_the_workspace() {
        let fixture = Fixture::new();
        let git = RealGit::new(&fixture.env).unwrap();
        let main = committed_repo(&fixture, &fixture.dir.path().join("main"));
        let worktree = fixture.dir.path().join("slot");
        sh(&fixture.env, &main, &["worktree", "add", "-q", "-b", "slot-branch", &text(&worktree)]);
        let worktree_git_dir = std::fs::read_dir(main.join(".git/worktrees")).unwrap().next().unwrap().unwrap().path();
        for role in ["architect", "developer"] {
            let argv = build_codex_argv("gpt-x", None, role, Some(&text(&worktree)), None).unwrap();
            let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
            let argv = apply(&fixture, &git, &refs, &worktree).unwrap();
            assert_eq!(global_added_dirs(&argv), [text(&real(&main.join(".git"))), text(&real(&worktree_git_dir))]);
            assert_eq!(network_override_count(&argv), 1);
            assert_eq!(argv[argv.iter().position(|t| t == "-C").unwrap() + 1], text(&worktree));
        }
        let resume = build_codex_argv("gpt-x", None, "developer", Some(&text(&main)), Some(SESSION_ID)).unwrap();
        let refs: Vec<&str> = resume.iter().map(String::as_str).collect();
        let argv = apply(&fixture, &git, &refs, &main).unwrap();
        assert_eq!(global_added_dirs(&argv), [text(&real(&main.join(".git")))]);
        let exec = argv.iter().position(|t| t == "exec").unwrap();
        assert_eq!(&argv[exec..exec + 2], ["exec", "resume"]);
        assert_eq!(&argv[argv.len() - 2..], [SESSION_ID, "-"]);
        // `-C` 가 작업 폴더가 아니면 git 을 부르지 않는다.
        let other = fixture.dir.path().join("other");
        std::fs::create_dir(&other).unwrap();
        let argv = build_codex_argv("gpt-x", None, "developer", Some(&text(&other)), None).unwrap();
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        assert_eq!(apply(&fixture, &ScriptedGit::new(), &refs, fixture.dir.path()).unwrap(), argv);
    }

    /// Python `test_cli_formats_claude_and_opencode_argv_unchanged`·`test_cli_formats_codex_mode_comes_from_existing_declaration`.
    #[test]
    fn claude_and_opencode_argv_are_unchanged() {
        let fixture = Fixture::new();
        let git = ScriptedGit::new();
        let ctx = fixture.ctx(&git);
        let modes: Vec<(&str, &str)> = ["codex", "claude", "opencode"].iter().map(|h| (*h, read_tmp_harness(h).unwrap().argv_mode)).collect();
        assert_eq!(modes, [("codex", "workspace-add-dir"), ("claude", "add-dir"), ("opencode", "role-agent")]);
        for role in ["architect", "developer", "code-reviewer", "researcher"] {
            let claude = build_claude_argv("opus", Some("high"), role, None).unwrap();
            let opencode = build_opencode_argv("prov/m", Some("high"), role, "/p.md").unwrap();
            assert_eq!(apply_workspace_git_dirs(&ctx, claude.clone(), READ_TMP_ARGV_MODE_ADD_DIR, fixture.root()).unwrap().unwrap(), claude);
            assert_eq!(apply_workspace_git_dirs(&ctx, opencode.clone(), READ_TMP_ARGV_MODE_ROLE_AGENT, fixture.root()).unwrap().unwrap(), opencode);
            assert!(!claude.contains(&"--add-dir".to_string()) && !opencode.contains(&NETWORK_OVERRIDE.to_string()));
        }
    }

    fn prepare(fixture: &Fixture, git: &dyn crate::git::GitRunner, spec: &TransportSpec) -> Result<PreparedTransport, StepFailure> {
        prepare_attempt_transport(&fixture.ctx(git), spec)
    }

    fn spec<'a>(harness: &'a str, role: &'a str, cwd: &'a Path, resume: Option<&'a str>, run_dir: Option<&'a Path>) -> TransportSpec<'a> {
        TransportSpec { harness, model: "gpt-x", reasoning: None, role, cwd, prompt: "review", resume, cluster_run_dir: run_dir }
    }

    /// Python `test_metadata_write_attempt_transport_adds_git_root`·`test_cli_formats_no_legacy_mode_knob`.
    #[test]
    fn write_attempt_transport_adds_git_root() {
        let fixture = Fixture::new();
        let git = RealGit::new(&fixture.env).unwrap();
        let repo = committed_repo(&fixture, &fixture.dir.path().join("repo"));
        let prepared = prepare(&fixture, &git, &spec("codex", "developer", &repo, None, None)).ok().unwrap();
        assert!(prepared.read_tmp.is_none() && prepared.prompt.is_none());
        assert_eq!(global_added_dirs(&prepared.argv), [text(&real(&repo.join(".git")))]);
        assert_eq!(network_override_count(&prepared.argv), 1);
        assert_eq!(prepared.stdin.as_deref(), Some("review"));
    }

    /// Python `test_scope_read_reanchor_never_opens_source_git`(역할 2 × 재개 2 × 사본 폴더 2)·
    /// `test_resume_read_run_dir_is_global_not_resume_option` — git 을 부르면 실패하는 가짜 GitRunner.
    #[test]
    fn read_reanchor_never_opens_source_git() {
        let fixture = Fixture::new();
        let forbid = ScriptedGit::new();
        let source = fixture.root().join("work/slot");
        std::fs::create_dir_all(source.join(".git")).unwrap();
        let run_dir = fixture.dir.path().join("run");
        std::fs::create_dir(&run_dir).unwrap();
        for role in ["code-reviewer", "researcher"] {
            for resume in [None, Some(SESSION_ID)] {
                for with_run_dir in [false, true] {
                    let run = with_run_dir.then_some(run_dir.as_path());
                    let prepared = prepare(&fixture, &forbid, &spec("codex", role, &source, resume, run)).ok().unwrap();
                    let temp = prepared.read_tmp.as_ref().unwrap();
                    let argv = &prepared.argv;
                    assert_eq!(argv[argv.iter().position(|t| t == "-s").unwrap() + 1], "workspace-write");
                    assert_eq!(argv[argv.iter().position(|t| t == "-C").unwrap() + 1], text(&temp.path));
                    let added = global_added_dirs(argv);
                    assert_eq!(added, if with_run_dir { vec![text(&run_dir)] } else { Vec::new() });
                    assert_eq!(network_override_count(argv), 1);
                    if resume.is_some() {
                        assert_eq!(&argv[argv.len() - 2..], [SESSION_ID, "-"]);
                        let resume_index = argv.iter().position(|t| t == "resume").unwrap();
                        assert!(!argv[resume_index..].contains(&"--add-dir".to_string()));
                    }
                    let stdin = prepared.stdin.clone().unwrap();
                    assert!(stdin.starts_with("read 역할 실행용 격리 임시 디렉터리: ") && stdin.ends_with("\n\nreview"));
                    assert!(stdin.contains("[격리 실행 좌표 — 엔진 값]"));
                    cleanup_attempt_transport(prepared.prompt, prepared.read_tmp, &fixture.out);
                }
            }
        }
        assert!(forbid.calls.borrow().is_empty());
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
    }

    /// Python `test_failure_after_read_tmp_cleans_the_attempt_tmp` — 없는 사본 폴더로 준비 뒤 단계를 실제로 실패시킨다.
    #[test]
    fn failure_after_read_tmp_cleans_the_attempt_tmp() {
        let fixture = Fixture::new();
        let source = fixture.root().join("work/slot");
        std::fs::create_dir_all(&source).unwrap();
        let missing = fixture.dir.path().join("gone");
        let outcome = prepare(&fixture, &ScriptedGit::new(), &spec("codex", "code-reviewer", &source, None, Some(&missing)));
        assert!(matches!(outcome, Err(StepFailure::Delegate(_))));
        assert_eq!(fixture.temp_leftovers(), Vec::<String>::new());
    }

    /// `non_codex_reviewer_warns_and_keeps_selected_target`(Python `test_pm_delegate_rounds.py`) — claude·opencode 리뷰어는 사본 폴더
    /// 쓰기 격리를 보장하지 못한다는 경고를 쓰고 고른 하네스로 계속한다.
    #[test]
    fn non_codex_reviewer_warns_and_keeps_selected_target() {
        let fixture = Fixture::new();
        let worktree = fixture.dir.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        let run_dir = fixture.dir.path().join("run");
        std::fs::create_dir(&run_dir).unwrap();
        let temp_root = crate::harness::delegate_temp::read_tmp_root(&fixture.home).unwrap();
        for (harness, model) in [("claude", "sonnet"), ("opencode", "prov/m")] {
            let spec = TransportSpec { harness, model, reasoning: None, role: "code-reviewer", cwd: &worktree, prompt: "review", resume: None, cluster_run_dir: Some(&run_dir) };
            let prepared = prepare(&fixture, &ScriptedGit::new(), &spec).ok().unwrap();
            assert_eq!(prepared.argv[0], harness);
            assert!(prepared.read_tmp.as_ref().unwrap().path.starts_with(&temp_root));
            if harness == "opencode" {
                let agent = prepared.argv.iter().position(|t| t == "--agent").unwrap();
                assert_eq!(prepared.argv[agent + 1], "code-reviewer");
            }
            assert!(fixture.stderr().contains("단일-path write 격리"));
            cleanup_attempt_transport(prepared.prompt, prepared.read_tmp, &fixture.out);
        }
    }
}
