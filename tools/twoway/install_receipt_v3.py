"""Python 판 홈의 설치 기록을 Rust 판 꼴(설치 기록 schema 3, R6-03 설계 6장)로 바꾼다 — 두 판 대조에서 Rust 쪽 사본 준비용.

`convert(home, slot, version)` 는 홈의 `install.json`(schema 2)과 `adapter_baseline.json`(설정 항목 `sha256`)에서 출하 파일 기록
(`shipped`)을 만든다. 채널 설정은 기준 기록이 있는 것만 `sha256`·`template`·`template_sha256`·`version` 네 칸, 진입 문서는 `template`·
`template_sha256`·`version` 세 칸이다. `template_sha256` 은 슬롯 출하본의 내용 해시(UTF-8 이면 CRLF 를 접는다), `version` 은 Rust 실행
파일의 판(`ENGINE_REV`)이다. 다른 칸은 그대로 두고 `instance_owned_templates` 칸과 `adapter_baseline.json` 을 지운다. 기록은 Rust 판과
같은 꼴(키 정렬, 들여쓰기 2, 끝 줄바꿈 하나)로 쓴다.

사용: python3 -B tools/twoway/install_receipt_v3.py <홈> <슬롯> <판>
"""
import hashlib
import json
import sys
from pathlib import Path

RECEIPT = Path(".project_manager") / "install.json"
BASELINE = Path(".project_manager") / "adapter_baseline.json"
COORDINATES_KEY = "instance_owned_templates"
SCHEMA = 3
CHANNEL_CONFIGS = frozenset({".claude/settings.json", ".opencode/opencode.jsonc", ".codex/config.toml", ".codex/hooks.json"})


def content_sha256(raw: bytes) -> str:
    """Rust `adapter_judgment::content_sha256` 와 같다 — UTF-8 이면 CRLF 를 LF 로 접어 해시한다."""
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        return hashlib.sha256(raw).hexdigest()
    return hashlib.sha256(text.replace("\r\n", "\n").encode("utf-8")).hexdigest()


def render(document: dict) -> str:
    return json.dumps(document, ensure_ascii=False, indent=2, sort_keys=True) + "\n"


def convert_document(receipt: dict, baseline: dict | None, template_sha256, version: str) -> dict:
    """Python 기록 한 벌(`install.json` 문서와 `adapter_baseline.json` 문서, 없으면 None)을 새 꼴 문서로 바꾼다(파일을 쓰지 않는다).
    `template_sha256(출하 키)` 는 그 출하본의 내용 해시다. 두 판 대조 규칙 '출하 파일 기록' 도 이 함수로 Python 끝 상태를 바꾼다."""
    document = {key: value for key, value in receipt.items() if key != COORDINATES_KEY}
    recorded_files = (baseline or {}).get("files", {})
    shipped = {}
    for relpath, coordinate in sorted(receipt.get(COORDINATES_KEY, {}).items()):
        template = coordinate["source"]
        entry = {"template": template, "template_sha256": template_sha256(template), "version": version}
        if relpath in CHANNEL_CONFIGS:
            recorded = recorded_files.get(relpath)
            if recorded is None:
                continue
            entry["sha256"] = recorded["sha256"]
        shipped[relpath] = entry
    document.update(schema=SCHEMA, shipped=shipped)
    return document


def convert(home: Path, slot: Path, version: str) -> dict:
    """기록을 바꿔 쓰고 새 문서를 돌려준다."""
    receipt_path = home / RECEIPT
    baseline_path = home / BASELINE
    baseline = json.loads(baseline_path.read_text(encoding="utf-8")) if baseline_path.exists() else None
    document = convert_document(json.loads(receipt_path.read_text(encoding="utf-8")), baseline,
                                lambda template: content_sha256((slot / template).read_bytes()), version)
    receipt_path.write_text(render(document), encoding="utf-8", newline="\n")
    if baseline_path.exists():
        baseline_path.unlink()
    return document

if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.stderr.write("사용: install_receipt_v3.py <홈> <슬롯> <판>\n")
        sys.exit(2)
    convert(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3])
