이 PM 홈의 project_manager 엔진을 vX.Y.Z로 갱신한다.
1. 대상 vX.Y.Z의 CHANGELOG [X.Y.Z] 절에 있는 업그레이드 노트를 먼저 읽는다. pm 명령이 없는 1.x 홈이면 그 노트의 1.x 차례를 끝까지 따르고 2~4번은 하지 않는다.
2. pm config upstream show로 갱신 소스를 조회하고 로컬 경로라면 그 소스를 vX.Y.Z로 맞추고 cargo build --release --locked -p pm-cli 로 빌드한다.
3. 해당 버전 업그레이드 노트 순서에 따라 pm update로 이 PC 의 pm 을 올리고 이 PM 홈 파일을 맞춘다.
4. pm config sync-adapter-config --check의 rc=0을 확인한다. --accept가 필요하면 적용 전에 차이를 제시한다.
5. 이 PM 홈에 적용한 항목과 결과를 보고한다. 실패하면 우회하지 않고 출력을 그대로 보고한다. 하네스 세션을 다시 시작하라는 줄이 나오면 사용자에게 그대로 전한다.
6. 관리자 앱을 쓰고 있었다면 새 판의 관리자 앱은 pm desktop 으로 받는다고 사용자에게 알린다. 갱신 중에는 실행하지 않는다.
