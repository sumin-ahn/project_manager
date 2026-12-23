// OpenCode 는 plugins/ 의 파일마다 플러그인 정의 하나를 default export 로 받는다. 몸통은 ../lib/pm-hook.cjs 다.
import core from "../lib/pm-hook.cjs";

export default core.PmHookPlugin;
