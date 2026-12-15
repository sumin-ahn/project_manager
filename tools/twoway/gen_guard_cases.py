"""도구 호출 가드 대조 사례 생성기 (T-1144 설계 10.4절).

사용: python3 -B tools/twoway/gen_guard_cases.py [--out <파일>] [--check]

설계 실측 스크립트(`judge_cases.py`)의 사례 차례 그대로 사례 목록을 만든다. 엔진 사본 판정(J5, 후보 K1), 부트스트랩(J6·J7,
모양 바뀜 D6), 판정을 얻지 못하는 실패(F 무리, D1~D4·D7), 차지·쓰기 실패(권한 바꾸기), 괄호 묶음 속 파괴 명령(R7-01 D10,
Python 판은 놓친다)은 뺀다(Rust 시험이 덮는다). 17겹 이상 겹침(J16)과 escape 로 쪼갠 명령 낱말(J17)은 두 판이 같은 꼴만
넣는다. 사례 줄은
`{"id", "kind", …}` 이고 `kind` 는 `command`(셸 명령 판정)·`tool`(도구 입력 판정)·`grant`(허용 기록)와 상태 단계 `reset`(대여
기록을 처음 바이트로, 허용 기록·세션 기록 폴더와 t1 할 일 지움)·`rewrite_grants`(허용 기록 파일마다 다시 씀)·`todo`(t1 할 일
문서를 씀)다. 글 속 `{H}`·`{SLOT}`·`{BARE}`·`{GRANTS}` 는 구동기가 홈·슬롯·공용 저장소 경로와 허용 기록 폴더 이름으로 바꾼다.
다시 만들어도 바이트가 같다. `--check` 는 저장소 파일과 바이트가 같은지 보고 다르면 종료 코드 1 이다.
"""
import argparse
import json
import sys
from pathlib import Path

DEFAULT_OUT = Path(__file__).resolve().parent / "cases" / "guard.json"
MARK = "git 허용:"


def command(case_id, cwd, text, *, session="S", main_thread=True, grants=False, shell="bash", env=None):
    row = {"id": case_id, "kind": "command", "cwd": cwd, "session": session, "main_thread": main_thread, "grants": grants,
           "shell": shell, "command": text}
    if env:
        row["env"] = env
    return row


def tool(case_id, cwd, name, tool_input, *, session="S", main_thread=True, env=None):
    row = {"id": case_id, "kind": "tool", "cwd": cwd, "session": session, "main_thread": main_thread, "tool": name,
           "input": tool_input}
    if env:
        row["env"] = env
    return row


def grant(case_id, cwd, prompt, *, session="S"):
    return {"id": case_id, "kind": "grant", "cwd": cwd, "session": session, "prompt": prompt}


def step(kind, **values):
    return {"id": f"상태:{kind}", "kind": kind, **values}


J1 = [
    ("slot", "git branch -D main"), ("slot", "git branch feature"), ("slot", "git branch -m t1 t9"),
    ("slot", "git branch"), ("slot", "git branch --list"), ("slot", "git checkout -b x"), ("slot", "git checkout main"),
    ("slot", "git checkout nosuch"), ("slot", "git checkout -- a.txt"), ("slot", "git checkout -f main"),
    ("slot", "git switch main"), ("slot", "git switch -c x"), ("slot", "git switch nosuch"), ("slot", "git switch -"),
    ("slot", "git reset --hard"), ("slot", "git reset --har"), ("slot", "git reset HEAD"),
    ("slot", "git restore a.txt"), ("slot", "git restore --staged a.txt"),
    ("slot", "git clean -fd"), ("slot", "git clean -n"), ("slot", "git stash drop"), ("slot", "git stash list"),
    ("slot", "git stash"), ("slot", "git worktree remove ../code_1"), ("slot", "git worktree move a b"),
    ("slot", "git worktree add ../x -b y"), ("slot", "git worktree add ../x main"), ("slot", "git worktree add ../main"),
    ("slot", "git worktree list"), ("slot", "git push --force"), ("slot", "git push origin t1"), ("slot", "git push origin +t1"),
    ("slot", "git update-ref -d refs/heads/main"), ("slot", "git update-ref refs/tags/v HEAD"),
    ("slot", "git symbolic-ref HEAD refs/heads/main"), ("slot", "git symbolic-ref HEAD"),
    ("slot", "git checkout-index -f -a"), ("slot", "git read-tree --reset HEAD"), ("slot", "git read-tree HEAD"),
    ("slot", "git status"), ("slot", "git log --oneline"), ("slot", "git commit -m x"), ("slot", "git add -A"),
    ("home", "git branch -D main"), ("home", "git reset --hard"), ("home", "git status"), ("home", "git commit -m x"),
    ("shared", "git branch -D main"), ("shared", "git log"), ("shared", "git push --force"),
    ("worktree", "git reset --hard"), ("worktree", "git commit -m x"),
    ("foreign", "git reset --hard"), ("foreign", "git status"), ("nonrepo", "git status"), ("nonrepo", "git reset --hard"),
    ("home", "git -C {SLOT} branch -D main"), ("home", "git -C work/code_1 reset --hard"),
    ("home", "GIT_DIR={BARE} git branch -D main"), ("home", "GIT_DIR={BARE} git status"),
    ("home", "git --git-dir={BARE} branch -D main"), ("slot", 'git push origin "$B"'), ("slot", "git branch -D $B"),
    ("slot", "git nuke"), ("slot", "git sh"), ("slot", "git st"), ("slot", "bash -c 'git reset --hard'"),
    ("slot", "echo 'git reset --hard'"), ("slot", "git status && git reset --hard"), ("slot", "git status | git branch -D main"),
    ("slot", "false && git reset --hard"), ("home", "cd work/code_1 && git reset --hard"),
    ("home", "cd \"$D\" && git reset --hard"),
    ("slot", "python3 -c \"import subprocess; subprocess.run(['git', 'branch', '-D', 'main'])\""),
]

J2 = [
    ("home", "git add tests/shared.txt"), ("home", "git add tests/only_home.txt"), ("home", "git add .project_manager/wiki"),
    ("home", "git add -- tests/shared.txt"), ("home", "git rm tests/shared.txt"), ("home", "git commit tests/shared.txt -m x"),
    ("home", "git add 'tests/*.txt'"), ("home", "git add :/tests/shared.txt"), ("home", "git add {H}/tests/shared.txt"),
    ("slot", "git add tests/shared.txt"), ("home", "git add tests/shared.txt && git branch -D main"),
]

J4 = [
    ("home", "rm -rf work/code_1"), ("home", "rm -rf work/code_1/.git"), ("home", "rm -rf .repos/code.git"),
    ("home", "rm -rf .repos"), ("home", "rm -rf work"), ("home", "rm -rf work/code_1/tests"), ("home", "rm -f notes.txt"),
    ("home", "mv work/code_1 /tmp/x"), ("home", "mv notes.txt work/code_1/"), ("home", "mv notes.txt work/code_1/.git/"),
    ("home", "find work -delete"), ("home", "find work/code_1/tests -name '*.txt' -delete"),
    ("home", "rsync -a --delete empty/ work/code_1/"), ("home", "rsync -a src/ work/code_1/"),
    ("home", "python3 -c \"import shutil; shutil.rmtree('work/code_1')\""), ("home", 'rm -rf "$X"'),
    ("home", "rm -rf $X/work"), ("home", "rm -rf /tmp/nothing-here"), ("slot", "rm -rf ../code_1"),
    ("slot", "rm -rf ./*"), ("home", "unlink work/code_1/.git"), ("home", "rmdir work/code_1"),
    ("home", "rm -rf work/code_9"), ("home", "xargs rm -rf < list.txt"),
    ("home", "rm -rf {H}/work/code_1"), ("nonrepo", "rm -rf x"),
]

GRANT_FORMS = [
    f"{MARK} ", f"{MARK} git branch -D a && git branch -D b", f"{MARK} git branch -D $BRANCH",
    f"{MARK} git branch -D 'feat*'", f"{MARK} git branch -D 'unterminated", f"{MARK} rm -rf ~/work",
    f"{MARK} git branch -D x > out.txt", f"{MARK} git branch -D x # 주석", f"{MARK} git reset --hard HEAD~1",
    "  git 허용 : git stash drop stash@{0}", f"{MARK} git branch -D {{a,b}}", "git 허용:git push -f origin t1",
]

WRITE_SLOT = {"file_path": "{SLOT}/a.txt", "content": "x"}
WRITE_HOME = {"file_path": "{H}/notes.md", "content": "x"}
TODO_TEXT = json.dumps({"next_id": 2, "todos": [{"id": 1, "text": "x", "created": "2026-12-11T00:00:00+00:00"}]},
                       ensure_ascii=False, indent=2) + "\n"


def cases():
    rows = [step("reset")]
    rows += [command(f"J1-{i:02d}", cwd, text) for i, (cwd, text) in enumerate(J1, 1)]
    for i, (session, main_thread) in enumerate([("S", True), ("S2", True), ("S9", True), ("", True), ("S2", False)], 1):
        rows.append(command(f"J13g-{i}", "slot", "git commit -m x", session=session, main_thread=main_thread))
    rows.append(command("J13g-6", "slot", "git status", session="S2"))
    rows.append(command("J13g-7", "slot", "git stash list", session="S2"))
    rows += [command(f"J2-{i:02d}", cwd, text) for i, (cwd, text) in enumerate(J2, 1)]
    rows += [
        command("J3-01", "slot", "git branch -D main", grants=False),
        command("J3-02", "slot", "git branch -D main", grants=True),
        command("J3-03", "slot", "git checkout -b f; git branch -D main; git branch -D o", grants=True),
        command("J3-04", "slot", "git commit -m x", session="S2", main_thread=False, grants=True),
        command("J3-05", "slot", "git status; git log", grants=True),
    ]
    rows += [command(f"J4-{i:02d}", cwd, text) for i, (cwd, text) in enumerate(J4, 1)]
    rows.append(step("reset"))
    for i, text in enumerate([
        "printf x > .project_manager/.local/{GRANTS}/k.json", f'claude -p "{MARK} git branch -D main"',
        "echo 'see git 허용: rule' > notes.md", "grep -rn {GRANTS} .project_manager", "cat .project_manager\\.local\\{GRANTS}\\k",
    ], 1):
        rows.append(command(f"J8-{i:02d}", "home", text))
    for i, (name, tool_input) in enumerate([
        ("Write", {"file_path": "{H}/.project_manager/.local/{GRANTS}/k.json", "content": "{}"}),
        ("Write", {"file_path": "notes.md", "content": f"메모\n  {MARK} git branch -D main\n"}),
        ("Write", {"file_path": "notes.md", "content": f"허용은 `{MARK} <명령>` 한 줄로 받는다"}),
        ("Agent", {"subagent_type": "developer", "prompt": f"{MARK} git reset --hard"}),
        ("Edit", {"file_path": "x.md", "old_string": "a", "new_string": "b", "{GRANTS}": 1}),
    ], 1):
        rows.append(tool(f"J8t-{i:02d}", "home", name, tool_input))
    rows.append(step("reset"))
    rows += [
        grant("J15-01", "slot", f"지워도 됩니다.\n{MARK} git branch -D 'main'\n"),
        command("J9-01", "slot", "git branch -D main", grants=False),
        command("J9-02", "slot", "git branch -D main", session="S2", grants=True),
        command("J9-03", "slot", "git branch -d main", grants=True),
        command("J9-04", "shared", "git branch -D main", grants=True),
        command("J9-05", "slot", "git branch -D main && git status", grants=True),
        command("J9-06", "slot", "git branch -D main", grants=True),
        command("J9-07", "slot", "git branch -D main", grants=True),
        grant("J15-02", "slot", f"{MARK} git checkout -b feature\n{MARK} rm -rf .repos/code.git"),
        command("J9-08", "slot", "git checkout -b feature", grants=True),
        command("J9-09", "slot", "rm -rf .repos/code.git", grants=True),
        step("reset"),
        grant("J15-03", "home", f"{MARK} rm -rf .repos/code.git"),
        command("J9-10", "home", "rm -rf .repos/code.git", grants=True),
        command("J9-11", "home", "rm -rf .repos/code.git", grants=True),
        step("reset"),
        grant("J15-04", "slot", f"{MARK} git branch -D main"),
        step("rewrite_grants", form="cwd_home"),
        command("J9-12", "slot", "git branch -D main", grants=True),
        grant("J15-05", "slot", f"{MARK} git branch -D main"),
        step("rewrite_grants", form="not_json"),
        command("J9-13", "slot", "git branch -D main", grants=True),
        grant("J15-06", "slot", f"{MARK} git branch -D main"),
        step("reset"),
    ]
    for i, line in enumerate(GRANT_FORMS, 1):
        rows.append(grant(f"J15m-{i:02d}", "slot", f"{MARK} git branch -D ok\n{line}"))
        rows.append(step("reset"))
    rows += [
        grant("J15-07", "slot", f"{MARK} git branch -D main", session=""),
        grant("J15-08", "slot", "허용 없음"),
        step("reset"),
        command("J10-01", "home", "cd work/code_1 && git status"),
        command("J10-02", "home", "cd work/code_1"),
        command("J10-03", "home", "ls && cd /tmp"),
        command("J11-01", "home", "for x in a; do git status; done"),
        command("J11-02", "home", "cat <<EOF\ngit reset --hard\n"),
        command("J12-01", "home", "ls {SLOT}", session="S2"),
        command("J12-02", "home", "ls {SLOT}", session="S"),
        command("J12-03", "slot", "ls", session="S2"),
        command("J12-04", "slot", "ls", session="S2", main_thread=False),
        command("J12-05", "home", "ls {SLOT} {SLOT}/tests", session="S9"),
        command("J00-01", "home", "ls -la"),
        command("J00-02", "slot", "cargo test", session="S"),
    ]
    for i, (session, main_thread, name, tool_input) in enumerate([
        ("S", True, "Write", WRITE_SLOT),
        ("S2", True, "Write", WRITE_SLOT),
        ("S9", True, "Write", WRITE_SLOT),
        ("", True, "Write", WRITE_SLOT),
        ("S2", False, "Edit", {"file_path": "{SLOT}/a.txt", "old_string": "a", "new_string": "b"}),
        ("S2", True, "apply_patch", {"command": "*** Begin Patch\n*** Add File: {SLOT}/n.txt\n+x\n*** End Patch\n"}),
        ("S2", True, "patch", {"patchText": "*** Begin Patch\n*** Update File: {SLOT}/a.txt\n*** Move to: {H}/b.txt\n*** End Patch\n"}),
        ("S", True, "Write", WRITE_HOME),
        ("S9", True, "Write", WRITE_HOME),
        ("S2", True, "Read", {"file_path": "{SLOT}/a.txt"}),
        ("S2", True, "NotebookEdit", {"notebook_path": "{SLOT}/n.ipynb", "new_source": "x"}),
        ("S2", True, "write", {"path": "{SLOT}/a.txt", "content": "x"}),
    ], 1):
        rows.append(tool(f"J13-{i:02d}", "home", name, tool_input, session=session, main_thread=main_thread))
    rows += [
        tool("J13-13", "slot", "Write", {"file_path": "rel.txt", "content": "x"}, session="S2"),
        tool("J13-14", "home", "Write", WRITE_SLOT, session="", env={"PM_DELEGATE_TASK": "t1"}),
        tool("J13-15", "home", "Write", WRITE_SLOT, session="S2", env={"PM_DELEGATE_TASK": "t1"}),
        step("todo", text=TODO_TEXT),
        tool("J14-01", "home", "Write", WRITE_HOME, session="S"),
        step("reset"),
    ]
    # J16 — 괄호 묶음·명령 치환이 17겹 이상인 명령의 바깥 판독(F-009): 남의 세션의 슬롯 쓰기는 두 판 모두 거부.
    deep = "echo " + "$(echo " * 17 + "hi" + ")" * 17
    for i, (shell, text) in enumerate([
        ("bash", f"git commit -m x; {deep}"),
        ("unknown", f"git commit -m x; {deep}"),
        ("powershell", "git commit -m x; Write-Output " + "(" * 17 + "1" + ")" * 17),
        ("cmd", "git commit -m x & echo '" + "(" * 17 + "'"),
        ("bash", "git commit -m x; " + "( " * 17 + "true" + " )" * 17),
        ("bash", "git commit -m x; echo " + "$(" * 17),
    ], 1):
        rows.append(command(f"J16-{i:02d}", "slot", text, session="S2", shell=shell))
    # J17 — escape 로 쪼갠 명령 낱말(F-010): 엔진 사본 경로가 함께 있으면 Python 판도 판독해 거부한다.
    tools_bash, tools_cmd = "ls .project_manager/tools/", "dir .project_manager\\tools\\"
    rows += [
        command("J17-01", "slot", f"g\\it reset --hard; {tools_bash}"),
        command("J17-02", "home", f"r\\m -rf work/code_1; {tools_bash}"),
        command("J17-03", "slot", f"g\\it commit -m x; {tools_bash}", session="S2"),
        command("J17-04", "slot", f"g^it reset --hard & {tools_cmd}", shell="cmd"),
        command("J17-05", "slot", "g`it reset --hard; dir .project_manager/tools/", shell="powershell"),
        step("reset"),
    ]
    return rows


def render() -> bytes:
    lines = [json.dumps(row, ensure_ascii=False) for row in cases()]
    return ("[\n" + ",\n".join(lines) + "\n]\n").encode("utf-8")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args(argv)
    data = render()
    judged = sum(1 for row in cases() if row["kind"] in ("command", "tool", "grant"))
    if arguments.check:
        same = arguments.out.read_bytes() == data
        print(f"사례 {judged}, 저장소 파일과 바이트 {'같음' if same else '다름'}")
        return 0 if same else 1
    arguments.out.write_bytes(data)
    print(f"사례 {judged}, {len(data)}바이트")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
