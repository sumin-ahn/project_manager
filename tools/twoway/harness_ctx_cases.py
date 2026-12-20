"""7단계 하네스 설정 반영과 압축 한도 기록의 두 판 대조(R7-05 설계 9.5절). 사례는 `cases/stage7-r705.json` 의 `harness_ctx`(27).

홈은 Python `pm_import.py --new <홈> --harness <h> --from <슬롯>` 으로 만든 것(하네스 all·claude, `update.make_base`)을 사례마다 두 판에 하나씩
복사한다(Rust 쪽은 설치 기록을 schema 3 꼴로 바꾼다). Python 은 홈의 엔진 `pm_config.py <하위 명령>`·`pm_update.py`, Rust 는
`pm --home <홈> config <하위 명령>`·`pm --home <홈> update` 다. 두 판은 같은 경로에서 돈다(Python 으로 돈 사례 폴더를 옆으로 옮기고
Rust 를 같은 자리에서 돌린다) — 가짜 하네스 기록의 작업 폴더와 Codex 요청의 `cwd` 가 같아진다.

가짜 하네스는 전역 가짜(`protocol_fake.py`)이고 사례·판마다 상태 폴더(`TWOWAY_FAKE_STATE`)를 따로 둔다. 준비 동작:
`@mode <하네스> <갈래>`, `@listing <목록 JSON>`, `@nolisting`(목록 조회 rc 1), `@nocache`(빈 `CODEX_HOME`), `@global <파일 이름> <글>`(사례의
opencode 전역 설정 폴더), `@path <하네스,…>`(PATH 의 가짜를 그 하네스만), `@write <경로> <글>`, `@replace <경로> <옛 글> <새 글>`,
`@append <경로> <글>`, `@crlf <경로>`(줄 끝을 CRLF 로), `@conf <줄>`(local.conf 에 한 줄 더함), `@first`(그 판으로 한 번 갱신하고 커밋, `update.prepare`), `@commit`.

비교 칸(단계마다): 종료 코드, 표준 출력, 표준 오류(홈 경로는 `{홈}`; 현황은 `conf.ctx_budget` 만), 바뀐 하네스 설정 파일 다섯·압축 한도
기록·local.conf 의 내용, 추적 설정 파일마다 어댑터 설정 기록이 그 내용을 증언하는가(Python `adapter_baseline.json`, Rust `install.json`
`shipped`), 가짜 하네스 호출 기록(인자, 작업 폴더, 받은 줄, opencode 조회 환경 두 값). 두 판에 같게 하는 정규화: 기록·현황의
`applied_at`(ISO 시각 꼴만). 알려진 차이 규칙: '명령 표기'(Python 안내의 `` `pm_config.py apply` `` 와 현황 사유 두 꼴), '갱신 조회
한 번'(Python 갱신은 전송·완료 두 프로세스가 각각 조회한다, D2). 출력은 `하네스 설정 반영 대조: 사례 N개(…)` 한 줄이다.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import board_cmd_cases
import engine_pin
import install_receipt_v3
import rules
import stage3
import protocol_fake
import stage6_adapter
import update

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
CASES_FILE = TWOWAY_DIR / "cases" / "stage7-r705.json"
RUST_PM = REPO_ROOT / "target" / "release" / f"pm{'.exe' if os.name == 'nt' else ''}"
CASE = "하네스 설정 반영"
HOME = update.HOME
PREP_PREFIX = "@"
TRACKED = (".claude/settings.json", ".codex/config.toml", ".opencode/opencode.jsonc")
LOCAL_FILES = (".claude/settings.local.json", ".opencode/opencode.json")
RECORD = ".project_manager/.local/ctx-budget.json"
LOCAL_CONF = ".project_manager/local.conf"
PY_BASELINE = ".project_manager/adapter_baseline.json"
RS_RECEIPT = ".project_manager/install.json"
STATE_ENV = "TWOWAY_FAKE_STATE"


def argv_for(side: str, home: Path, step: list[str]) -> list[str]:
    if step[0] == "update" or step[:2] == ["config", "update"]:
        return update.argv_for(side, home, step)
    if side == "py":
        return [sys.executable, "-B", str(home / ".project_manager" / "tools" / "pm_config.py"), *step[1:]]
    return [str(RUST_PM), "--home", str(home), *step]


def prepare(side: str, step: list[str], home: Path, case_dir: Path, state: Path, environment: dict[str, str]) -> None:
    kind, *rest = step
    if kind == "@mode":
        (state / f"{rest[0]}.mode").write_text(rest[1], encoding="utf-8")
    elif kind == "@listing":
        (state / "opencode.listing").write_text(rest[0], encoding="utf-8")
    elif kind == "@nolisting":
        (state / "opencode.listing").unlink()
    elif kind == "@nocache":
        empty = case_dir.with_name(case_dir.name + ".codex-empty")
        empty.mkdir(exist_ok=True)
        environment["CODEX_HOME"] = str(empty)
    elif kind == "@global":
        folder = case_dir.with_name(case_dir.name + ".xdg") / "opencode"
        folder.mkdir(parents=True, exist_ok=True)
        (folder / rest[0]).write_text(rest[1], encoding="utf-8")
        environment["XDG_CONFIG_HOME"] = str(folder.parent)
    elif kind == "@path":
        names = tuple(rest[0].split(","))
        folder = case_dir.with_name(f"{case_dir.name}.bin-{side}")
        if not folder.exists():
            protocol_fake.install(folder, names)
        rest_path = [entry for entry in environment["PATH"].split(os.pathsep) if Path(entry).name != "harness-bin"]
        environment["PATH"] = os.pathsep.join([str(folder), *rest_path])
    elif kind == "@write":
        target = stage6_adapter.place(home, rest[0])
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(rest[1].encode("utf-8"))
    elif kind == "@replace":
        target = stage6_adapter.place(home, rest[0])
        text = target.read_bytes().decode("utf-8")
        if rest[1] not in text:
            raise ValueError(f"바꿀 글이 없습니다: {rest[0]}: {rest[1]!r}")
        target.write_bytes(text.replace(rest[1], rest[2], 1).encode("utf-8"))
    elif kind == "@append":
        target = stage6_adapter.place(home, rest[0])
        target.write_bytes(target.read_bytes() + rest[1].encode("utf-8"))
    elif kind == "@crlf":
        target = stage6_adapter.place(home, rest[0])
        target.write_bytes(target.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
    elif kind == "@conf":
        target = stage6_adapter.place(home, LOCAL_CONF)
        text = target.read_bytes().decode("utf-8")
        target.write_bytes((text + ("" if text.endswith("\n") else "\n") + rest[0] + "\n").encode("utf-8"))
    elif kind in ("@first", "@commit"):
        update.prepare(side, step, home, environment)
    else:
        raise ValueError(f"모르는 준비 동작: {kind}")


def attested(side: str, home: Path, relpath: str) -> str:
    """어댑터 설정 기록이 그 추적 설정 파일의 지금 내용을 증언하는가(없음·같음·다름)."""
    path = stage6_adapter.place(home, relpath)
    record_path = stage6_adapter.place(home, PY_BASELINE if side == "py" else RS_RECEIPT)
    if not path.is_file() or not record_path.is_file():
        return "없음"
    document = json.loads(record_path.read_text(encoding="utf-8"))
    entries = document.get("files" if side == "py" else "shipped", {})
    recorded = (entries.get(relpath) or {}).get("sha256") if isinstance(entries, dict) else None
    if recorded is None:
        return "없음"
    raw = path.read_bytes()
    return "같음" if recorded in (hashlib.sha256(raw).hexdigest(), install_receipt_v3.content_sha256(raw)) else "다름"


def snapshot(side: str, home: Path) -> dict:
    """비교하는 끝 상태 — 하네스 설정 파일 다섯과 local.conf 의 글, 압축 한도 기록(정규화), 추적 설정 파일의 기록 증언."""
    found = {}
    for relpath in (*TRACKED, *LOCAL_FILES, LOCAL_CONF):
        path = stage6_adapter.place(home, relpath)
        if path.is_file():
            found[relpath] = path.read_bytes().decode("utf-8", "replace")
        elif path.exists():
            found[relpath] = "<폴더>"
    record = stage6_adapter.place(home, RECORD)
    if record.is_file():
        try:
            found[RECORD] = rules.normalized_applied_at(json.loads(record.read_text(encoding="utf-8")))
        except ValueError:
            found[RECORD] = record.read_bytes().decode("utf-8", "replace")
    for relpath in TRACKED:
        found[f"{relpath} 기록 증언"] = attested(side, home, relpath)
    return found


def calls_since(state: Path, offset: int) -> tuple[list, int]:
    path = state / "calls.jsonl"
    lines = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
    return [json.loads(line) for line in lines[offset:]], len(lines)


def run_side(side: str, base: Path, root: Path, steps: list[list[str]], environment: dict[str, str], version: str) -> list:
    """사례 하나를 한 판으로 — 단계마다 (이름, 결과, 끝 상태, 가짜 하네스 호출, 실행 직전 상태)."""
    shutil.copytree(base, root, symlinks=True)
    home = root / HOME
    if side == "rs":
        install_receipt_v3.convert(home, REPO_ROOT, version)
        engine_pin.drop_engine_copy(home)
    state = root.with_name(f"{root.name}.state-{side}")
    state.mkdir()
    (state / "opencode.listing").write_text(json.dumps(protocol_fake.OPENCODE_LISTING), encoding="utf-8")
    environment = {**environment, STATE_ENV: str(state)}
    rows, offset = [], 0
    for step in steps:
        if step[0].startswith(PREP_PREFIX):
            prepare(side, step, home, root, state, environment)
            _, offset = calls_since(state, 0)
            continue
        before = snapshot(side, home)
        completed = subprocess.run(argv_for(side, home, step), cwd=home, env=environment, capture_output=True, stdin=subprocess.DEVNULL)
        calls, offset = calls_since(state, offset)
        rows.append((" ".join(step), board_cmd_cases.mask(completed, home), snapshot(side, home), calls, before))
    return rows


def judge(case: dict, python: tuple, rust: tuple) -> dict:
    name, python_run, python_state, python_calls, _ = python
    _, rust_run, rust_state, rust_calls, rust_before = rust
    row = {"home": CASE, "case": f"{CASE}: {case['name']}: {name}", "summary": name, "rc": [python_run.returncode, rust_run.returncode]}
    python_texts, rust_texts, applied = rules.harness_ctx_outputs(name, python_run.returncode, (python_run.stdout, python_run.stderr),
                                                                  (rust_run.stdout, rust_run.stderr))
    python_calls, call_rules = rules.harness_ctx_calls(name, python_calls, rust_calls)
    python_state, rust_state, state_rules = rules.harness_ctx_state(name, python_state, rust_state, rust_before,
                                                                    python_run.stdout, rust_run.stdout)
    applied = [rule for rule in rules.RULE_NAMES if rule in {*applied, *call_rules, *state_rules}]
    differing = [label for label, left, right in (("종료 코드", python_run.returncode, rust_run.returncode),
                                                  ("표준 출력", python_texts[0], rust_texts[0]),
                                                  ("표준 오류", python_texts[1], rust_texts[1]),
                                                  ("끝 상태", python_state, rust_state),
                                                  ("가짜 하네스 호출", python_calls, rust_calls)) if left != right]
    if differing:
        detail = "다른 것: " + ", ".join(differing)
        if python_state != rust_state:
            keys = sorted({*python_state, *rust_state})
            detail += " (" + ", ".join(key for key in keys if python_state.get(key) != rust_state.get(key))[:400] + ")"
        row.update(verdict="설명 안 된 차이", detail=detail)
    else:
        row.update(verdict="알려진 차이" if applied else "같음", rules=applied)
    return row


def load_cases() -> list[dict]:
    spec = json.loads(CASES_FILE.read_text(encoding="utf-8")).get("harness_ctx", [])
    return [case for case in spec if any(not step[0].startswith(PREP_PREFIX) for step in case["steps"])]


def compare_harness_ctx(work: Path, environment: dict[str, str], comparison) -> int:
    spec = load_cases()
    if not spec:
        raise RuntimeError(f"사례 0건: {CASES_FILE.name} harness_ctx")
    if not RUST_PM.is_file():
        raise FileNotFoundError(f"빌드 뒤 실행 파일이 없습니다: {RUST_PM}")
    version = stage6_adapter.engine_rev()
    folder = work / "harness-ctx"
    folder.mkdir()
    user_home = folder / "user-home"
    user_home.mkdir()
    inherited = {name for name in os.environ if name.upper().startswith(stage3.INHERITED_PREFIX)} - set(stage3.KEPT_VARIABLES)
    fixed = {**{name: value for name, value in environment.items() if name not in inherited}, **stage3.FIXED_DATES,
             **board_cmd_cases.FIXED_IDENTITY, "HOME": str(user_home), "USERPROFILE": str(user_home)}
    bases = {}
    counts = {"같음": 0, "알려진 차이": 0, "설명 안 된 차이": 0}
    for number, case in enumerate(spec):
        harness = case["home"]
        if harness not in bases:
            bases[harness] = folder / f"base-{harness}"
            update.make_base(bases[harness], harness, fixed)
        root = folder / f"case-{number:02d}"
        python_rows = run_side("py", bases[harness], root, case["steps"], fixed, version)
        root.rename(root.with_name(root.name + ".py"))
        rust_rows = run_side("rs", bases[harness], root, case["steps"], fixed, version)
        for python, rust in zip(python_rows, rust_rows):
            row = judge(case, python, rust)
            counts[row["verdict"]] += 1
            comparison.add(row, (python[1].stdout, python[1].stderr, rust[1].stdout, rust[1].stderr))
        if len(python_rows) != len(rust_rows) or not python_rows:
            counts["설명 안 된 차이"] += 1
            comparison.add({"home": CASE, "case": f"{CASE}: {case['name']}", "summary": "단계 수",
                            "verdict": "설명 안 된 차이", "detail": f"단계 수 {len(python_rows)} 대 {len(rust_rows)}"}, None)
    comparison.require_cases(CASE, CASE, len(spec))
    steps = sum(counts.values())
    print(f"  하네스 설정 반영 대조: 사례 {len(spec)}개(단계 {steps}개 — 같음 {counts['같음']}, 알려진 차이 {counts['알려진 차이']}, "
          f"설명 안 된 차이 {counts['설명 안 된 차이']})")
    return len(spec)
