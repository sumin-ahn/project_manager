# $pm-update 상황별 운영 상세

> 아래 절은 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.

### 2.5 변경점 미리보기 (sync 전)

이 PC 의 pm 에 든 출하 파일과 지금 홈 사이의 받을 엔진파일을 읽기만 하는 미리보기로 본다.

```bash
pm update --changes
```

- **변경 0**: `--changes` 는 미리보기일 뿐이므로 동기를 생략하지 않는다. `pm update` 를 한 번 실행해 manifest 밖 instance-owned config 일치 채널을 태운다. 두 번째 실행은 변경 0 확인이다.
- **변경 > 0**: 미리보기 목록을 PM에게 보고한 뒤 reconcile → sync.
- 이 PC 의 pm 을 받는 곳의 새 판으로 바꾸기 전에 보려면 `pm update --dry-run` 을 쓴다. 이 PC 의 pm 과 프로젝트 파일 모두 바꾸지 않는다.

### 3. manifest reconcile (pm update 전·PM 주도·사용자 개입 0)

**기본 경로 = 선-cp 없이 `pm update` 만 실행한다.** `@source` self-prop 채택자(현행 import 전원)는 엔진이 manifest 신 항목 도달을 스스로 처리한다 — 등재 행이 지워진 채택자도 sync 1회가 행 복구 + 파일 전파 + 추가 하네스 구획 재생성을 함께 수행한다(실측으로 확인해 기록).

수동 cp 는 self-prop 이 없는 옛 버전 manifest 구성에서만 쓴다:

```bash
cp <checkout>/templates/<harness>/.project_manager/engine.manifest .project_manager/engine.manifest
```

- ⚠️ **루트 manifest가 아니라 `templates/<harness>/` manifest**(`<harness>`=이 채택자의 claude_code | opencode)를 쓴다. 루트는 claude-scoped라 opencode 채택자를 clobber한다.
- ⚠️ **cp 는 파일 덮어쓰기라 add-harness 추가 하네스 절이 통째로 사라진다**(보존 로직이 읽을 절이 dest 에 없어짐). cp 를 썼고 추가 하네스가 있다면 **직후 `pm config add-harness <추가 하네스>` 재실행**으로 절을 되살린다 — sync 출력의 `미등재 하네스별 판 파일 관측` 경고가 같은 복구를 안내한다.

### 5. 맞춘 판 확인

```bash
pm config status
```

머리 줄 다음 `## 맞춘 판:` 줄이 이 PC 의 pm 과 같다고 알리면 끝이다. 옛 판이면 다음 명령이 맞추고, 새 판이면 `pm update` 로 이 PC 의 pm 을 올린다.
