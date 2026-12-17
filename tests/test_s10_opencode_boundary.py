"""OpenCode 일반 도구 판정 경계와 native ctx 전달 계약.

OpenCode 의 등록 before 전체가 Python 을 한 번(`board.py hook-tool`)만 띄워 git·삭제·도구 입력·ctx·원칙
recall 을 판정하고, assistant 관측·압축 경계는 `board.py hook-context` 로 엔진 ctx 판정을 받는지를 실제
CLI·실제 plugin factory·marker 파일로 검증한다. 엔진은 임시 설치 사본이며 압축 한도 기록은 고정 모델
한도 fixture(사용 한도 200,000·중간 기록 권고 70%·압축 임박 경고 80%)다. 하네스·네트워크는 부르지 않고
SDK client 는 `client.session.get` 형식의 대역이다.
"""
from __future__ import annotations

import shutil

import pytest

from test_opencode_ctx_guard import CORE_DIR

NODE = shutil.which("node")
pytestmark = pytest.mark.skipif(NODE is None, reason="node 없음")
