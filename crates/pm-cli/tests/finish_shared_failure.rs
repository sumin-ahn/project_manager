//! 두 PC 의 종결. 한쪽이 적은 전체 시험의 실패를 다른 쪽이 시험을 돌리지 않고 안다(AT-016).

use crate::common::hermetic;
use crate::finish_close::Fx;

/// 검증 명령은 부를 때마다 그 PC 홈의 파일에 한 줄을 더하고, 홈에 `green` 폴더가 없으면 실패한다.
const COMMAND: &str = "command: echo x>>\"../../ran.txt\" && cd \"../../green\"";

fn runs(pc: &Fx) -> usize {
    std::fs::read_to_string(pc.root.join("ran.txt")).unwrap_or_default().lines().count()
}

#[test]
fn a_failure_on_another_pc_stops_the_close_without_running() {
    let one = Fx::new("shared").with_code_remote();
    one.verify(COMMAND);
    let two = one.other_pc("shared-two");
    std::fs::create_dir(two.root.join("green")).unwrap();
    assert_eq!(one.close().code, 1);
    assert_eq!((runs(&one), one.cluster_text().contains("status: open\n")), (1, true));

    // 둘째 PC 에서는 통과할 명령이지만 같은 내용의 실패가 적혀 있다.
    let run = two.close();
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.contains("멈춤: 전체 시험이 실패했다: 실패: `echo x>>"), "{}", run.err);
    assert_eq!((runs(&two), two.status_of("T-0007")), (0, "claimed"));

    // 까닭을 적은 통과가 올라오면 막지 않는다. 시험은 여전히 돌리지 않는다.
    std::fs::create_dir(one.root.join("green")).unwrap();
    let slot = one.root.join("work").join("code_1");
    let output = hermetic(env!("CARGO_BIN_EXE_pm"), &one.tmp)
        .arg("--home").arg(&one.root).args(["board", "regression", "run", "--cwd"]).arg(&slot).args(["--after-failure", "폴더가 없었다"])
        .current_dir(&one.root).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let run = two.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!((runs(&one), runs(&two), two.status_of("T-0007")), (2, 0, "done"));
}
