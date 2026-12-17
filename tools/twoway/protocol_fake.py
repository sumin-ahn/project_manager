"""두 판 대조의 전역 가짜 하네스(R7-05 설계 9.4·9.5절). `install(폴더)` 가 감싼 실행 파일을 만들고, 그 파일이
`python protocol_fake.py <상태 폴더> <하네스 이름> [하네스 인자…]` 로 이 파일을 부른다.

하네스 설정 반영의 모델 한도 조회에만 답한다 — claude 는 `--autocompact <값>` 이 든 무턴 조회(줄마다 초기화·사용량 응답), codex 는
`app-server --stdio`(initialize·config/read·model/list), opencode 는 `OPENCODE_DISABLE_PROJECT_CONFIG=1` 인 `api GET /api/model --standalone`
(상태 폴더의 목록). 그 밖의 부름은 바로 91 로 끝난다(실제 하네스·네트워크를 쓰지 않는다, 대조의 다른 묶음은 이전처럼 하네스 실패를 본다).

상태 폴더는 환경 변수 `TWOWAY_FAKE_STATE` 가 있으면 그것, 없으면 감싼 파일에 박힌 폴더다. 그 안의 파일:
- `claude.mode`: 빈 값(정상)·answer(답변 시작 줄)·garbage(JSON 아닌 줄)·exit(응답 전 3 으로 끝남)·refuse(사용량 요청 거부)·shift(확인 조회의
  압축 예약을 30,000 으로).
- `codex.mode`: 빈 값(설정의 모델 gpt-fixture)·exit·default(설정에 모델이 없고 목록의 기본 행이 gpt-fixture).
- `opencode.listing`: 모델 목록 JSON(없으면 표준 오류 `boom` 과 1).
- `calls.jsonl`: 부름마다 한 줄(하네스, 인자, 작업 폴더, 받은 표준 입력 줄(끝의 `\\r` 은 뗀다), opencode 조회 환경 두 값).
"""
import json
import os
import sys
from pathlib import Path

REFUSE_EXIT = 91
EARLY_EXIT = 3
LISTING_FAILURE_EXIT = 1
CLAUDE_AUTO_WINDOW = 1000000
CLAUDE_AUTO_THRESHOLD = 967000
CLAUDE_RESERVE = 33000
CLAUDE_SHIFTED_RESERVE = 30000
CODEX_MODEL = "gpt-fixture"
OPENCODE_QUERY = ["api", "GET", "/api/model", "--standalone"]
HARNESSES = ("claude", "codex", "opencode")
# 가짜 Codex 모델 캐시(창 272,000 · 최대 872,000 · 95% → C 258,400)와 가짜 opencode 모델 목록(출하 opencode.jsonc 의 모델).
CODEX_MODEL_CACHE = {"models": [{"slug": "gpt-fixture", "context_window": 272000, "max_context_window": 872000,
                                 "effective_context_window_percent": 95}]}
OPENCODE_LISTING = {"data": [{"providerID": "ollama", "id": "glm-5.3:cloud", "variants": [],
                              "limit": {"context": 200000, "output": 32768}}]}
CLAUDE_INIT = {"type": "control_response", "response": {"subtype": "success", "request_id": "ctx-init",
                                                        "response": {"account": {"apiProvider": "firstParty"}}}}


def mode(state: Path, harness: str) -> str:
    path = state / f"{harness}.mode"
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def record(state: Path, harness: str, args: list[str], lines: list[str]) -> None:
    entry = {"harness": harness, "args": args, "cwd": os.getcwd(), "stdin": lines,
             "OPENCODE_DISABLE_PROJECT_CONFIG": os.environ.get("OPENCODE_DISABLE_PROJECT_CONFIG"),
             "OPENCODE_CONFIG_CONTENT": os.environ.get("OPENCODE_CONFIG_CONTENT")}
    with (state / "calls.jsonl").open("a", encoding="utf-8", newline="\n") as calls:
        calls.write(json.dumps(entry, ensure_ascii=False) + "\n")


def send(value) -> None:
    sys.stdout.write((value if isinstance(value, str) else json.dumps(value, separators=(",", ":"))) + "\n")
    sys.stdout.flush()


def received():
    """표준 입력 줄(끝의 줄바꿈과 `\\r` 을 뗀 글)과 그 JSON(아니면 None)."""
    for raw in sys.stdin:
        line = raw.rstrip("\n").rstrip("\r")
        try:
            message = json.loads(line)
        except ValueError:
            message = None
        yield line, message if isinstance(message, dict) else None


def claude(state: Path, args: list[str]) -> int:
    if "--autocompact" not in args or args.index("--autocompact") + 1 >= len(args):
        return REFUSE_EXIT
    window = args[args.index("--autocompact") + 1]
    chosen = mode(state, "claude")
    if window == "auto":
        raw, threshold = CLAUDE_AUTO_WINDOW, CLAUDE_AUTO_THRESHOLD
    else:
        raw = int(window)
        threshold = raw - (CLAUDE_SHIFTED_RESERVE if chosen == "shift" else CLAUDE_RESERVE)
    lines = []
    try:
        if chosen == "exit":
            return EARLY_EXIT
        for line, message in received():
            lines.append(line)
            request_id = (message or {}).get("request_id")
            if request_id == "ctx-init":
                if chosen == "answer":
                    send({"type": "assistant", "message": {}})
                elif chosen == "garbage":
                    send("not json")
                send(CLAUDE_INIT)
            elif request_id == "ctx-context":
                if chosen == "refuse":
                    send({"type": "control_response", "response": {"subtype": "error", "request_id": "ctx-context", "error": "no"}})
                else:
                    send({"type": "control_response", "response": {"subtype": "success", "request_id": "ctx-context", "response": {
                        "model": "claude-fixture", "rawMaxTokens": raw, "autoCompactThreshold": threshold}}})
        return 0
    finally:
        record(state, "claude", args, lines)


def codex(state: Path, args: list[str]) -> int:
    if args[:2] != ["app-server", "--stdio"]:
        return REFUSE_EXIT
    chosen = mode(state, "codex")
    lines = []
    try:
        if chosen == "exit":
            return EARLY_EXIT
        for line, message in received():
            lines.append(line)
            method = (message or {}).get("method")
            if method == "initialize":
                send({"id": message.get("id"), "result": {"userAgent": "fake"}})
            elif method == "config/read":
                config = {"model": None} if chosen == "default" else {"model": CODEX_MODEL}
                send({"id": message.get("id"), "result": {"config": config}})
            elif method == "model/list":
                data = [{"model": "other"}, {"model": CODEX_MODEL, "isDefault": True}] if chosen == "default" else []
                send({"id": message.get("id"), "result": {"data": data}})
        return 0
    finally:
        record(state, "codex", args, lines)


def opencode(state: Path, args: list[str]) -> int:
    if args != OPENCODE_QUERY or os.environ.get("OPENCODE_DISABLE_PROJECT_CONFIG") != "1":
        return REFUSE_EXIT
    record(state, "opencode", args, [])
    listing = state / "opencode.listing"
    if not listing.exists():
        sys.stderr.write("boom\n")
        return LISTING_FAILURE_EXIT
    sys.stdout.write(listing.read_text(encoding="utf-8"))
    sys.stdout.flush()
    return 0


def install(folder: Path, harnesses=HARNESSES) -> Path:
    """`harnesses` 자리에 이 가짜를 부르는 감싼 실행 파일(POSIX sh, Windows `.cmd`)을 만든다. 상태 폴더 `<folder>/state` 에 기본 opencode
    모델 목록을 둔다(환경 변수 `TWOWAY_FAKE_STATE` 가 있으면 가짜가 그 폴더를 쓴다)."""
    folder.mkdir()
    state = folder / "state"
    state.mkdir()
    (state / "opencode.listing").write_text(json.dumps(OPENCODE_LISTING), encoding="utf-8", newline="\n")
    script = Path(__file__).resolve()
    for harness in harnesses:
        if os.name == "nt":
            (folder / f"{harness}.cmd").write_text(f'@"{sys.executable}" -B "{script}" "{state}" {harness} %*\r\n', encoding="utf-8")
        else:
            command = folder / harness
            command.write_text(f"#!/bin/sh\nexec '{sys.executable}' -B '{script}' '{state}' {harness} \"$@\"\n", encoding="utf-8")
            command.chmod(0o755)
    return folder


def main(argv: list[str]) -> int:
    state = Path(os.environ.get("TWOWAY_FAKE_STATE") or argv[0])
    harness, args = argv[1], argv[2:]
    return {"claude": claude, "codex": codex, "opencode": opencode}[harness](state, args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
