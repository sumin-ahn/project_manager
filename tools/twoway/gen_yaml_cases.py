"""PyYAML 대조 사례 생성 — safe_dump 바이트와 값 표기를 hex 로 적는다 (Rust `pm-pycompat` 시험 입력).

사용: python3 tools/twoway/gen_yaml_cases.py [--flow] [--out <파일>] [--count <개수>]
기본 출력은 `crates/pm-pycompat/tests/fixtures/yaml_cases.hex`, 기본 개수는 3000 이다.
`--flow` 는 흐름 꼴(`safe_dump(v, sort_keys=False, allow_unicode=True, default_flow_style=True)`, Rust `safe_dump_flow`) 사례를
`crates/pm-pycompat/tests/fixtures/yaml_flow_cases.hex` 에 쓴다(기본 개수 1500, 값은 글·글 목록 위주).
"""
import argparse
import random
import sys
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-pycompat" / "tests" / "fixtures" / "yaml_cases.hex"
DEFAULT_COUNT = 3000
RANDOM_STATE = 20261208
DEFAULT_FLOW_OUT = REPO_ROOT / "crates" / "pm-pycompat" / "tests" / "fixtures" / "yaml_flow_cases.hex"
DEFAULT_FLOW_COUNT = 1500
FLOW_RANDOM_STATE = 20261215
# 흐름 꼴 사례의 글 조각 — ADR 머리말(title·author·related·tags·개정 줄)과 초안 covers 가 쓰는 값.
FLOW_WORDS = ["ADR-0001", "T-0001", "src/**", "**/x.py", "a/*.py", "user@example.invalid/main", "internal-process",
              "결정 제목", "A: B #c 'q' \"d\"", "a,b", "[x]", "{y}", "- z", "? q", "!t", "&a", "*b", "|c", ">d", "%e", "@f", "`g"]

ALPHA = list("abcXYZ019 :#-'\",{}[]?&*!|>%@`\\\t\n가힣é~=.<") + ["\u2028", "\x85", "\x00", "\x7f", "\ufeff", "\xa0", "😀", "\r"]
WORDS = ["yes", "No", "null", "~", "", "2026-01-01", "2026-06-13T14:14:07+00:00", "1:30", "0o7", "0123",
         "123", "1.5", ".inf", "<<", "=", "---", "...", "- a", "a: b", "#x", "x #y", " lead", "trail ",
         "true", "T-0001", "1_000", "0x1F", "+1", "-.5", "1e5", "@x", "%x", "a\nb", "a \nb", "a\n b"]

def rstr(rng, maxlen):
    if rng.random() < 0.3:
        return rng.choice(WORDS)
    n = rng.randint(0, maxlen)
    if rng.random() < 0.5:   # 공백 많은 긴 글(접기 시험)
        return " ".join("".join(rng.choice("abc가나다XYZ:'\"#") for _ in range(rng.randint(1, 12))) for _ in range(n // 6 + 1))[:n]
    return "".join(rng.choice(ALPHA) for _ in range(n))

def rval(rng, depth):
    r = rng.random()
    if depth < 3 and r < 0.15:
        return [rval(rng, depth + 1) for _ in range(rng.randint(0, 4))]
    if depth < 3 and r < 0.25:
        return {rkey(rng): rval(rng, depth + 1) for _ in range(rng.randint(0, 4))}
    if r < 0.32: return rng.randint(-10**12, 10**12)
    if r < 0.36: return None
    if r < 0.40: return rng.random() < 0.5
    if r < 0.43: return rng.choice([0.5, 1e16, 1e-5, -2.25, 1e300 * 10, 0.1 + 0.2])
    return rstr(rng, 200)

def rkey(rng):
    if rng.random() < 0.05:
        return "k" * rng.randint(120, 130)
    return rstr(rng, 20)

def tag(v):
    if v is None: return "N"
    if isinstance(v, bool): return "B:" + ("1" if v else "0")
    if isinstance(v, int): return "I:" + str(v)
    if isinstance(v, float): return "F:" + repr(v)
    if isinstance(v, str): return "S:" + v.encode("utf-8").hex()
    if isinstance(v, list): return "L[" + ",".join(tag(x) for x in v) + "]"
    if isinstance(v, dict): return "M{" + ",".join(tag(k) + "=" + tag(x) for k, x in v.items()) + "}"
    raise TypeError(type(v))

def flow_str(rng):
    if rng.random() < 0.4:
        return rng.choice(FLOW_WORDS + WORDS)
    return rstr(rng, 120)

def flow_value(rng, depth):
    """흐름 꼴 사례 값 — 글, 글 목록(길이 0~14), 드물게 중첩 목록·매핑."""
    r = rng.random()
    if depth < 2 and r < 0.55:
        return [flow_value(rng, depth + 1) if rng.random() < 0.08 else flow_str(rng) for _ in range(rng.randint(0, 14))]
    if depth < 2 and r < 0.62:
        return {flow_str(rng): flow_str(rng) for _ in range(rng.randint(0, 3))}
    return flow_str(rng)

def write_flow_cases(out_path, count):
    """흐름 꼴 사례 — 한 줄에 `<dump hex>\t<값 표기 hex>`."""
    rng = random.Random(FLOW_RANDOM_STATE)
    out = [
        yaml.safe_dump(v, sort_keys=False, allow_unicode=True, default_flow_style=True).encode("utf-8").hex() + "\t" + tag(v).encode("utf-8").hex()
        for v in (flow_value(rng, 0) for _ in range(count))
    ]
    out_path.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
    print("flow cases", len(out))

def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--flow", action="store_true")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--count", type=int)
    arguments = parser.parse_args()
    if arguments.flow:
        write_flow_cases(arguments.out or DEFAULT_FLOW_OUT, arguments.count or DEFAULT_FLOW_COUNT)
        return
    arguments.out = arguments.out or DEFAULT_OUT
    arguments.count = arguments.count or DEFAULT_COUNT
    rng = random.Random(RANDOM_STATE)
    out = []
    skipped = 0
    while len(out) < arguments.count:
        v = {rkey(rng): rval(rng, 0) for _ in range(rng.randint(1, 6))}
        dumped = yaml.safe_dump(v, sort_keys=False, allow_unicode=True)
        try:
            back = yaml.safe_load(dumped)
        except yaml.YAMLError:
            skipped += 1; continue
        if tag(back) != tag(v):
            skipped += 1; continue
        out.append(dumped.encode("utf-8").hex() + "\t" + tag(v).encode("utf-8").hex())
    arguments.out.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
    print("cases", len(out), "skipped(PyYAML 자기 왕복 불가)", skipped)

if __name__ == "__main__":
    # 표준 출력·표준 오류를 UTF-8 로 다시 세운다(PC 로케일과 물려받은 PYTHONIOENCODING 에 기대지 않는다).
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    main()
