"""두 판 대조 "위임 채널 훅"(R7-03) — Python 진입 파일 `delegate_channel_guard.py` 와 Rust 예제 `hook_channel_drive`.

두 쪽 폴더(`<작업 폴더>/hook-channel/{py,rs}/H`)에 같은 꼴의 홈을 따로 만든다(py 홈에만 슬롯의 `.project_manager/tools` 사본). 사례마다 두
홈에 같은 `local.conf`, 카드(model 줄 `opus`·`sonnet`·주석·architect 카드 없음), 관측 폴더 상태(없음, 그대로, 자리가 파일, 채운 크기의
본 파일·돌린 파일, 돌린 자리나 본 자리가 폴더)를 놓고, 같은 인자(Python 진입 인자 꼴: 없음, `codex-hook`, `codex-subagent-observe`,
`decide --role … --harness … [--tier …] [--cwd …]`)와 같은 표준 입력 바이트로 Python 판을 먼저, Rust 판을 다음에 돌린다.

맞대는 것: 종료 코드, 표준 출력 바이트, 표준 오류, 관측 폴더(정렬한 이름, 크기, Unix 모드, 폴더 여부, 8 KiB 이하 파일의 줄과 큰 파일의
끝 줄). 두 판에 똑같이 하는 바꾸기: 홈 경로 → `{홈}`, 이 실행이 돌린 파일 이름의 `<19자리 ns>.<pid>` → `<ns>.<pid>`. 차이 설명은
기존 규칙만 쓴다: 표준 오류는 `rules.explain`(엔진 오류 줄), 관측 줄의 `recorded_at` 은 두 값이 시각 꼴이고 오프셋이 같으며 차가 10초
안일 때만 규칙 '기록 시각'(Python 값을 Rust 값으로)이다. 새 알려진 차이 규칙은 없다.

빼는 입력(설계 14장): Python 판과 다른 동작 D1(스위치 모르는 값)·D2~D4(UTF-8 아님, 짝 없는 대리 코드, 겹침 200), R7-07 이 받는 인자
해석 사례(argparse 고유, `--cwd rel`, 추가 인자), 권한 바꾸기 사례(Windows 에서 뜻이 없음), D5·D6(읽기 권한 없는 관측 폴더, 자기 꼴이
아닌 돌린 이름).
"""
import json
import os
import re
import shutil
import stat
import subprocess
import sys
from pathlib import Path

CASE_NAME = "위임 채널 훅"
TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
FIXTURE = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "codex_0_166_0_spawn_hook_payloads.json"
OBS_RELATIVE = Path(".project_manager") / ".local" / "delegate-channel"
TARGET_NAME = "codex-observations.jsonl"
CARD_STEMS = ("developer", "code-reviewer", "researcher", "architect", "developer-hard")
ROLES = ("developer", "code-reviewer", "researcher", "architect")
SEGMENT_MAX_BYTES = 256 * 1024
SMALL_FILE_BYTES = 8192
ROTATED_RE = re.compile(r"^codex-observations\.\d{19}\.\d+\.jsonl$")
ROTATED_MASK = "codex-observations.<ns>.<pid>.jsonl"
RECORDED_AT_RE = re.compile(r'"recorded_at":"([^"]*)"')
RECORDED_AT_FORM_RE = re.compile(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\+00:00$")
HOME_MARK = "{홈}"
FIXED_CWD_TAIL = ("fixture", "work tree")
FIXED_CWD_NO_SPACE = ("fixture", "worktree")


def os_root() -> str:
    """고정 cwd 의 OS 뿌리(POSIX `/`, Windows `C:\\`)."""
    return "C:\\" if os.name == "nt" else "/"


def fixed_cwd(parts=FIXED_CWD_TAIL) -> str:
    return os_root() + ("\\" if os.name == "nt" else "/").join(parts)


def all_roles(harness: str, model: str) -> dict[str, str]:
    conf = {}
    for role in ROLES:
        conf[f"delegate.{role}.harness"] = harness
        conf[f"delegate.{role}.model"] = model
    conf["delegate.developer.hard.harness"] = harness
    conf["delegate.developer.hard.model"] = model
    return conf


CONFS = {
    "none": {},
    "claude": all_roles("claude", "opus"),
    "codex": all_roles("codex", "gpt-x"),
    "opencode": all_roles("opencode", "qwen"),
    "off": {"delegate.enabled": "false"},
    "blank": {"delegate.enabled": ""},
    "partial": {"delegate.developer.harness": "claude"},
    "unknown_harness": {"delegate.developer.harness": "gemini", "delegate.developer.model": "x"},
    "normal_only_codex": {"delegate.developer.harness": "codex", "delegate.developer.model": "gpt-x"},
    "claude_sonnet": all_roles("claude", "sonnet"),
}


def card_text(stem: str, state: str) -> str:
    token = "{{DELEGATE_MODEL_" + stem.upper().replace("-", "_") + "}}"
    if state == "opus":
        model_line = 'model: "opus"'
    else:
        model_line = f'# model: "{token}" # TODO: 설정에 모델이 없어 주석으로 둔다'
    return f"---\nname: {stem}\ndescription: 대조용 카드\n{model_line}\n---\n\n본문\n"


def payloads() -> dict:
    return json.loads(FIXTURE.read_text(encoding="utf-8"))["tool_sets"]


def claude_payload(agent, tool="Agent", cwd="FIXED", tool_input="obj") -> dict:
    payload = {"hook_event_name": "PreToolUse", "session_id": "s-1", "tool_name": tool}
    if tool_input == "obj":
        payload["tool_input"] = {"subagent_type": agent, "description": "d", "prompt": "p"}
    elif tool_input != "absent":
        payload["tool_input"] = tool_input
    if cwd == "FIXED":
        payload["cwd"] = fixed_cwd()
    elif cwd is not None:
        payload["cwd"] = cwd
    return payload


def spawn(tool_set="v2", agent="developer", cwd="FIXED_NOSPACE") -> dict:
    payload = json.loads(json.dumps(payloads()[tool_set]["events"][0]))
    if agent is None:
        payload["tool_input"].pop("agent_type")
    else:
        payload["tool_input"]["agent_type"] = agent
    if cwd is None:
        payload.pop("cwd")
    elif cwd == "FIXED_NOSPACE":
        payload["cwd"] = fixed_cwd(FIXED_CWD_NO_SPACE)
    elif cwd == "FIXED":
        payload["cwd"] = fixed_cwd()
    else:
        payload["cwd"] = cwd
    return payload


def start(tool_set="v2") -> dict:
    return json.loads(json.dumps(payloads()[tool_set]["events"][2]))


def case(group, label, args, stdin, conf="none", cards="opus", env=None, obs="reset", conf_bytes=None):
    """사례 하나. `stdin` 은 JSON 으로 쓸 값이나 바이트, `obs` 는 관측 폴더 준비(이름이나 함수)."""
    raw = stdin if isinstance(stdin, bytes) else json.dumps(stdin, ensure_ascii=False).encode("utf-8")
    return {"group": group, "label": label, "args": args, "stdin": raw, "conf": CONFS[conf] if isinstance(conf, str) else conf,
            "conf_bytes": conf_bytes, "cards": cards, "env": env or {}, "obs": obs}


# ── 관측 폴더 준비 (두 홈에 똑같이) ─────────────────────────────────────

def fill_line(reason_size: int) -> str:
    return json.dumps({"recorded_at": "2026-01-01T00:00:00+00:00", "hook_event_name": "SubagentStart", "status": "observed",
                       "reason": "r" * reason_size, "session_id": "s", "turn_id": "t", "agent_id": "a", "role": ""},
                      ensure_ascii=False, separators=(",", ":")) + "\n"


def fill(path: Path, size: int, mtime_s: int) -> None:
    """`size` 바이트 이하로 줄을 채운다(측정 `measure_rotate.py` 의 꼴, 마지막 줄의 사유 길이로 맞춘다)."""
    unit = fill_line(0)
    lines, total = [], 0
    while total + len(unit) <= size:
        lines.append(unit)
        total += len(unit)
    pad = size - total
    if pad:
        last = fill_line(max(0, pad - len(unit)))
        if total + len(last) <= size and last != unit:
            lines.append(last)
    path.write_bytes("".join(lines).encode("utf-8"))
    set_mtime(path, mtime_s)


def set_mtime(path: Path, seconds: int) -> None:
    os.utime(path, ns=(seconds * 1_000_000_000, seconds * 1_000_000_000))


def scenario(rotated_sizes, active_size):
    def prepare(obs: Path) -> None:
        obs.mkdir(parents=True)
        for index, size in enumerate(rotated_sizes, start=1):
            fill(obs / f"codex-observations.{1000 + index}.1.jsonl", size, index)
        if active_size is not None:
            fill(obs / TARGET_NAME, active_size, 100)
    return prepare


def full_plus_three(oldest_is_dir: bool):
    """측정 `measure_r703.py` E 묶음: 본 파일과 돌린 셋을 900자 사유 줄로 한도 가까이 채운다(가장 오래된 돌린 자리가 폴더인 변형)."""
    def prepare(obs: Path) -> None:
        obs.mkdir(parents=True)
        line = fill_line(900)
        count = (SEGMENT_MAX_BYTES - 100) // len(line.encode("utf-8"))
        (obs / TARGET_NAME).write_bytes((line * count).encode("utf-8"))
        if oldest_is_dir:
            (obs / "codex-observations.0.0.jsonl").mkdir()
            set_mtime(obs / "codex-observations.0.0.jsonl", 1)
        for index in range(1, 4):
            rotated = obs / f"codex-observations.10000000000000000{index:02d}.1.jsonl"
            rotated.write_bytes((line * count).encode("utf-8"))
            set_mtime(rotated, index)
    return prepare


def active_is_dir(obs: Path) -> None:
    obs.mkdir(parents=True)
    (obs / TARGET_NAME).mkdir()


def obs_is_file(obs: Path) -> None:
    obs.parent.mkdir(parents=True, exist_ok=True)
    obs.write_bytes(b"not a dir")


def build_cases() -> list[dict]:
    cases = []
    # A. Claude 훅(인자 없음) 53
    for conf in ("none", "claude", "codex", "opencode", "off", "blank", "partial", "unknown_harness", "normal_only_codex"):
        for agent in ("developer", "code-reviewer", "developer-hard", "general-purpose"):
            cases.append(case("claude", f"{conf}/{agent}", [], claude_payload(agent), conf))
    cases += [
        case("claude", "claude/developer/cards-commented", [], claude_payload("developer"), "claude", cards="commented"),
        case("claude", "claude-sonnet/developer/mismatch", [], claude_payload("developer"), "claude_sonnet"),
        case("claude", "codex/developer/no-cwd", [], claude_payload("developer", cwd=None), "codex"),
        case("claude", "codex/developer/relative-cwd", [], claude_payload("developer", cwd="rel/x"), "codex"),
        case("claude", "codex/developer/CODEX_CI", [], claude_payload("developer"), "codex", env={"CODEX_CI": "1"}),
        case("claude", "codex/code-reviewer/quote", [], claude_payload("code-reviewer", cwd=os_root() + "a'b c"), "codex"),
        case("claude", "codex/Bash", [], claude_payload("developer", tool="Bash"), "codex"),
        case("claude", "codex/tool_input-str", [], claude_payload("developer", tool_input="developer"), "codex"),
        case("claude", "codex/tool_input-missing", [], claude_payload("developer", tool_input="absent"), "codex"),
        case("claude", "codex/subagent_type-int", [], claude_payload("developer", tool_input={"subagent_type": 5}), "codex"),
        case("claude", "codex/subagent_type-spaces", [], claude_payload(" developer "), "codex"),
        case("claude", "raw/invalid-json", [], b"{x"),
        case("claude", "raw/empty", [], b""),
        case("claude", "raw/array", [], b"[]"),
        case("claude", "claude/architect/card-missing", [], claude_payload("architect"), "claude", cards="missing-architect"),
        case("claude", "conf-not-utf8/developer", [], claude_payload("developer"), conf_bytes=b"delegate.enabled=\xff\n"),
        case("claude", "conf-not-utf8/Bash", [], claude_payload("developer", tool="Bash"), conf_bytes=b"delegate.enabled=\xff\n"),
    ]
    # B. decide 20
    cwd = fixed_cwd()
    decide = [
        ("none", ["--role", "developer", "--harness", "opencode"]),
        ("codex", ["--role", "developer", "--harness", "opencode", "--cwd", cwd]),
        ("codex", ["--role", "developer", "--harness", "opencode"]),
        ("codex", ["--role", "code-reviewer", "--harness", "opencode", "--cwd", cwd]),
        ("opencode", ["--role", "developer", "--harness", "opencode", "--cwd", cwd]),
        ("opencode", ["--role", "developer", "--harness", "opencode", "--tier", "hard"]),
        ("opencode", ["--role", "developer-hard", "--harness", "opencode"]),
        ("opencode", ["--role", "developer-hard", "--harness", "opencode", "--tier", "normal"]),
        ("opencode", ["--role", "architect", "--harness", "opencode", "--tier", "hard"]),
        ("opencode", ["--role", "developer", "--harness", "opencode", "--tier", "HARD"]),
        ("opencode", ["--role", "general", "--harness", "opencode"]),
        ("opencode", ["--role", "general", "--harness", "gemini"]),
        ("opencode", ["--role", "developer", "--harness", "gemini"]),
        ("opencode", ["--role", "developer", "--harness", " OpenCode "]),
        ("claude", ["--role", "developer", "--harness", "claude"]),
        ("off", ["--role", "developer", "--harness", "opencode"]),
        ("partial", ["--role", "developer", "--harness", "opencode"]),
        ("opencode", ["--role", "", "--harness", "opencode"]),
        ("opencode", ["--role", "developer", "--harness", "opencode", "--cwd", ""]),
    ]
    for conf, args in decide:
        cases.append(case("decide", f"{conf}/{' '.join(args)}", ["decide", *args], b"", conf))
    cases.append(case("decide", "claude/developer/cards-commented", ["decide", "--role", "developer", "--harness", "claude"], b"",
                      "claude", cards="commented"))
    # C. Codex PreToolUse 43
    for conf in ("none", "claude", "codex", "opencode", "off", "partial", "normal_only_codex"):
        for agent in ("developer", "developer-hard", "default", None):
            cases.append(case("codex-hook", f"{conf}/{agent}", ["codex-hook"], spawn(agent=agent), conf))
    string_input = spawn()
    string_input["tool_input"] = "developer"
    number_agent = spawn()
    number_agent["tool_input"]["agent_type"] = 7
    odd_ids = spawn()
    odd_ids["session_id"], odd_ids["turn_id"] = 42, None
    long_ids = spawn()
    long_ids["session_id"], long_ids["turn_id"], long_ids["agent_id"] = "  s  ", "t" * 600, "a"
    cases += [
        case("codex-hook", "opencode/v1/developer", ["codex-hook"], spawn("v1"), "opencode"),
        case("codex-hook", "opencode/space-cwd/CODEX_CI", ["codex-hook"], spawn(cwd="FIXED"), "opencode", env={"CODEX_CI": "1"}),
        case("codex-hook", "opencode/no-cwd", ["codex-hook"], spawn(cwd=None), "opencode"),
        case("codex-hook", "opencode/rel-cwd", ["codex-hook"], spawn(cwd="rel/x"), "opencode"),
        case("codex-hook", "opencode/blank-cwd", ["codex-hook"], spawn(cwd="   "), "opencode"),
        case("codex-hook", "opencode/int-cwd", ["codex-hook"], spawn(cwd=5), "opencode"),
        case("codex-hook", "opencode/foreign-cwd", ["codex-hook"], spawn(cwd="/x" if os.name == "nt" else "C:\\x"), "opencode"),
        case("codex-hook", "opencode/tool_input-str", ["codex-hook"], string_input, "opencode"),
        case("codex-hook", "opencode/agent_type-int", ["codex-hook"], number_agent, "opencode"),
        case("codex-hook", "none/ids-nonstring", ["codex-hook"], odd_ids, "none"),
        case("codex-hook", "none/ids-strip-trunc", ["codex-hook"], long_ids, "none"),
        case("codex-hook", "none/role-300", ["codex-hook"], spawn(agent="x" * 300), "none"),
        case("codex-hook", "raw/array", ["codex-hook"], b"[]"),
        case("codex-hook", "raw/invalid", ["codex-hook"], b"{"),
        case("codex-hook", "obs-fail-file/opencode-deny", ["codex-hook"], spawn(), "opencode", obs=obs_is_file),
        case("codex-hook", "obs-fail-file/codex-allow", ["codex-hook"], spawn(), "codex", obs=obs_is_file),
    ]
    # D. SubagentStart 7
    no_agent = start()
    no_agent.pop("agent_id")
    korean = start()
    korean["agent_id"] = "가" * 600
    cases += [
        case("subagent", "obs-fail-file", ["codex-subagent-observe"], start(), obs=obs_is_file),
        case("subagent", "v2", ["codex-subagent-observe"], start()),
        case("subagent", "v1/conf-off", ["codex-subagent-observe"], start("v1"), "off"),
        case("subagent", "no-agent-id", ["codex-subagent-observe"], no_agent),
        case("subagent", "raw/array", ["codex-subagent-observe"], b"[]"),
        case("subagent", "raw/empty", ["codex-subagent-observe"], b""),
        case("subagent", "agent-id-600-korean", ["codex-subagent-observe"], korean),
    ]
    # E. 돌리기·줄이기 10
    observe = ["codex-subagent-observe"]
    cases += [
        case("rotate", "full-active-plus-3", observe, start(), obs=full_plus_three(False)),
        case("rotate", "dir-as-oldest-rotated", observe, start(), obs=full_plus_three(True)),
        case("rotate", "active-is-dir", observe, start(), obs=active_is_dir),
        case("rotate", "active-near-full", observe, start(), obs=scenario([], SEGMENT_MAX_BYTES - 100)),
        case("rotate", "active-near-full-plus-3-rotated", observe, start(), obs=scenario([SEGMENT_MAX_BYTES - 50] * 3, SEGMENT_MAX_BYTES - 100)),
        case("rotate", "five-rotated-small", observe, start(), obs=scenario([1000] * 5, 1000)),
        case("rotate", "three-rotated-full-active-small", observe, start(), obs=scenario([SEGMENT_MAX_BYTES] * 3, 2000)),
        case("rotate", "active-empty-file", observe, start(), obs=scenario([], 0)),
        case("rotate", "no-active-two-rotated", observe, start(), obs=scenario([SEGMENT_MAX_BYTES - 10] * 2, None)),
        case("rotate", "two-big-rotated-over-total", observe, start(), obs=scenario([600_000, 600_000], 1000)),
    ]
    # F. 짝 2(관측 폴더 유지)
    cases += [
        case("pair", "spawn-allow", ["codex-hook"], spawn(), "codex"),
        case("pair", "start", observe, start(), "codex", obs="keep"),
    ]
    return cases


# ── 홈과 실행 ───────────────────────────────────────────────────────────

def remove_tree(path: Path) -> None:
    def make_writable_and_retry(function, target, _error):
        os.chmod(target, stat.S_IWRITE)
        function(target)

    if path.is_dir() and not path.is_symlink():
        if sys.version_info >= (3, 12):
            shutil.rmtree(path, onexc=make_writable_and_retry)
        else:
            shutil.rmtree(path, onerror=make_writable_and_retry)
    elif path.exists() or path.is_symlink():
        path.unlink()


def make_home(folder: Path, with_tools: bool) -> Path:
    home = folder / "H"
    (home / ".project_manager").mkdir(parents=True)
    (home / ".claude" / "agents").mkdir(parents=True)
    if with_tools:
        shutil.copytree(REPO_ROOT / ".project_manager" / "tools", home / ".project_manager" / "tools",
                        ignore=shutil.ignore_patterns("__pycache__"))
    return home.resolve()


def prepare(home: Path, spec: dict) -> None:
    conf_path = home / ".project_manager" / "local.conf"
    if spec["conf_bytes"] is not None:
        conf_path.write_bytes(spec["conf_bytes"])
    else:
        conf_path.write_bytes("".join(f"{key}={value}\n" for key, value in spec["conf"].items()).encode("utf-8"))
    cards = home / ".claude" / "agents"
    for stem in CARD_STEMS:
        state = "opus" if spec["cards"] == "missing-architect" else spec["cards"]
        (cards / f"{stem}.md").write_bytes(card_text(stem, state).encode("utf-8"))
    if spec["cards"] == "missing-architect":
        (cards / "architect.md").unlink()
    obs = home / OBS_RELATIVE
    if spec["obs"] == "keep":
        return
    remove_tree(obs)
    if callable(spec["obs"]):
        spec["obs"](obs)


def masked(text: str, home: Path) -> str:
    # 경로가 출력에 실리는 꼴: repr 뒤 JSON 글(`\\` 네 겹), JSON 글(두 겹), 그대로. 긴 것부터 바꾼다.
    for form in (str(home).replace("\\", "\\" * 4), str(home).replace("\\", "\\" * 2), str(home)):
        text = text.replace(form, HOME_MARK)
    return text


def obs_state(home: Path) -> list | dict | None:
    obs = home / OBS_RELATIVE
    if not obs.exists():
        return None
    if not obs.is_dir():
        return {"not_dir": True, "size": obs.stat().st_size}
    rows = []
    for path in sorted(obs.iterdir(), key=lambda item: item.name):
        info = path.lstat()
        name = ROTATED_MASK if ROTATED_RE.match(path.name) else path.name
        row = {"name": name, "size": info.st_size if not stat.S_ISDIR(info.st_mode) else None, "dir": stat.S_ISDIR(info.st_mode)}
        if os.name != "nt":
            row["mode"] = oct(stat.S_IMODE(info.st_mode))
        if stat.S_ISREG(info.st_mode) and path.name.endswith(".jsonl"):
            lines = path.read_bytes().decode("utf-8").splitlines()
            row["lines" if info.st_size <= SMALL_FILE_BYTES else "last"] = lines if info.st_size <= SMALL_FILE_BYTES else lines[-1:]
        rows.append(row)
    return json.loads(masked(json.dumps(rows, ensure_ascii=False), home))


def run_side(argv: list[str], home: Path, spec: dict, environment: dict[str, str]) -> dict:
    env = dict(environment)
    env.update(spec["env"])
    completed = subprocess.run(argv, input=spec["stdin"], capture_output=True, env=env, cwd=str(home))
    return {"rc": completed.returncode, "stdout": masked(completed.stdout.decode("utf-8", "replace"), home).encode("utf-8"),
            "stderr": masked(completed.stderr.decode("utf-8", "replace"), home).encode("utf-8"), "obs": obs_state(home)}


def record_times(python_obs, rust_obs, recorded_close) -> tuple[object, bool]:
    """관측 줄의 `recorded_at` 이 두 판에서 다르고 모두 시각 꼴이며 가까우면 Python 값을 Rust 값으로 바꾼다(규칙 '기록 시각')."""
    if not isinstance(python_obs, list) or not isinstance(rust_obs, list) or len(python_obs) != len(rust_obs):
        return python_obs, False
    applied = False
    rewritten = []
    for python_row, rust_row in zip(python_obs, rust_obs):
        row = dict(python_row)
        for key in ("lines", "last"):
            if key in row and key in rust_row and len(row[key]) == len(rust_row[key]):
                lines = []
                for python_line, rust_line in zip(row[key], rust_row[key]):
                    python_time, rust_time = RECORDED_AT_RE.search(python_line), RECORDED_AT_RE.search(rust_line)
                    if (python_time and rust_time and python_time.group(1) != rust_time.group(1)
                            and RECORDED_AT_FORM_RE.match(python_time.group(1)) and RECORDED_AT_FORM_RE.match(rust_time.group(1))
                            and recorded_close(python_time.group(1), rust_time.group(1))
                            and python_line.replace(python_time.group(1), rust_time.group(1), 1) == rust_line):
                        python_line = rust_line
                        applied = True
                    lines.append(python_line)
                row[key] = lines
        rewritten.append(row)
    return rewritten, applied


def check_time_form(state) -> list[str]:
    """관측 줄 `recorded_at` 이 모두 `YYYY-MM-DDTHH:MM:SS+00:00` 꼴인가(아니면 그 값 목록)."""
    bad = []
    for row in state if isinstance(state, list) else []:
        for line in row.get("lines", []) + row.get("last", []):
            found = RECORDED_AT_RE.search(line)
            if found and not RECORDED_AT_FORM_RE.match(found.group(1)):
                bad.append(found.group(1))
    return bad


def compare_hook_channel(work: Path, rust_drive: Path, environment: dict[str, str], explain, recorded_close, record_rule: str,
                         row_for) -> int:
    """사례마다 두 판을 돌려 `row_for(이름, 판정, 규칙, 자세히, 출력 넷)` 을 부른다. 맞댄 사례 수를 돌려준다."""
    folder = work / "hook-channel"
    homes = {"py": make_home(folder / "py", True), "rs": make_home(folder / "rs", False)}
    entry = homes["py"] / ".project_manager" / "tools" / "delegate_channel_guard.py"
    total = 0
    for spec in build_cases():
        results = {}
        for side, home in homes.items():
            prepare(home, spec)
            argv = [sys.executable, "-B", str(entry), *spec["args"]] if side == "py" else [str(rust_drive), *spec["args"], "--home", str(home)]
            results[side] = run_side(argv, home, spec, environment)
        python, rust = results["py"], results["rs"]
        bad_times = check_time_form(python["obs"]) + check_time_form(rust["obs"])
        python_obs, timed = record_times(python["obs"], rust["obs"], recorded_close)
        applied = [record_rule] if timed else []
        detail = None
        if bad_times:
            verdict, detail = "설명 안 된 차이", f"recorded_at 꼴 아님 {bad_times}"
        elif python["rc"] != rust["rc"]:
            verdict, detail = "설명 안 된 차이", f"종료 코드 {python['rc']} != {rust['rc']}"
        elif python_obs != rust["obs"]:
            verdict, detail = "설명 안 된 차이", "관측 폴더 다름"
        elif python["stdout"] == rust["stdout"] and python["stderr"] == rust["stderr"]:
            verdict = "알려진 차이" if applied else "같음"
        else:
            rules_applied = explain(python["stdout"], python["stderr"], rust["stdout"], rust["stderr"], python["rc"])
            if rules_applied is None:
                verdict, detail = "설명 안 된 차이", "표준 출력이나 표준 오류 다름"
            else:
                verdict, applied = "알려진 차이", applied + rules_applied
        outputs = (python["stdout"], python["stderr"] + json.dumps(python["obs"], ensure_ascii=False, indent=1).encode("utf-8"),
                   rust["stdout"], rust["stderr"] + json.dumps(rust["obs"], ensure_ascii=False, indent=1).encode("utf-8"))
        row_for(f"{spec['group']}/{spec['label']}", verdict, applied or None, detail, outputs)
        total += 1
    remove_tree(folder)
    return total
