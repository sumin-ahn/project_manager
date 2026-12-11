//! OS 난수 (Python `uuid.uuid4()` 가 쓰는 `os.urandom` 대응).
//!
//! Unix 는 `/dev/urandom` 을 std 로 읽고, Windows 는 `bcrypt` 의 `BCryptGenRandom`(시스템 기본 생성기)을 부른다. 원천을 바꿔
//! 끼우는 자리는 두지 않는다(두 판 대조는 uuid 를 정규화로 맞춘다). 실패는 엔진 오류다.

use pm_core::exit::EngineError;

/// uuid4 의 바이트 수.
const UUID_BYTES: usize = 16;
/// 판 표시(6번째 바이트 위 4비트 0100).
const UUID_VERSION_BYTE: usize = 6;
const UUID_VERSION_MASK: u8 = 0x0f;
const UUID_VERSION_BITS: u8 = 0x40;
/// 변형 표시(8번째 바이트 위 2비트 10).
const UUID_VARIANT_BYTE: usize = 8;
const UUID_VARIANT_MASK: u8 = 0x3f;
const UUID_VARIANT_BITS: u8 = 0x80;

/// `buffer` 를 OS 난수로 채운다.
pub fn fill_random(buffer: &mut [u8]) -> Result<(), EngineError> {
    if buffer.is_empty() {
        return Ok(());
    }
    fill_from_os(buffer)
}

#[cfg(unix)]
fn fill_from_os(buffer: &mut [u8]) -> Result<(), EngineError> {
    use std::io::Read;
    const SOURCE: &str = "/dev/urandom";
    let source = std::path::Path::new(SOURCE);
    let mut file = std::fs::File::open(source).map_err(|error| EngineError::from(crate::fs::FsError::io(error, source)))?;
    file.read_exact(buffer).map_err(|error| EngineError::from(crate::fs::FsError::io(error, source)))
}

#[cfg(windows)]
fn fill_from_os(buffer: &mut [u8]) -> Result<(), EngineError> {
    // 손으로 적은 bcrypt 선언(의존 없음). 알고리즘 핸들 없이 시스템 기본 생성기를 쓴다.
    use std::ffi::c_void;
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(algorithm: *mut c_void, buffer: *mut u8, length: u32, flags: u32) -> i32;
    }
    for chunk in buffer.chunks_mut(u32::MAX as usize) {
        // SAFETY: chunk 는 길이 chunk.len() 의 쓰기 가능한 바이트이고, 그 길이는 u32 안이다. 알고리즘 핸들은 NULL 이 허용된다
        // (BCRYPT_USE_SYSTEM_PREFERRED_RNG).
        let status = unsafe {
            BCryptGenRandom(std::ptr::null_mut(), chunk.as_mut_ptr(), chunk.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
        };
        if status != 0 {
            return Err(EngineError::new("OSError", format!("BCryptGenRandom 실패: NTSTATUS 0x{:08x}", status as u32)));
        }
    }
    Ok(())
}

/// `uuid.uuid4().hex` — 소문자 16진 32자. 13번째 글자는 `4`, 17번째 글자는 `8`~`b` 다.
pub fn uuid4_hex() -> Result<String, EngineError> {
    let mut bytes = [0u8; UUID_BYTES];
    fill_random(&mut bytes)?;
    bytes[UUID_VERSION_BYTE] = (bytes[UUID_VERSION_BYTE] & UUID_VERSION_MASK) | UUID_VERSION_BITS;
    bytes[UUID_VARIANT_BYTE] = (bytes[UUID_VARIANT_BYTE] & UUID_VARIANT_MASK) | UUID_VARIANT_BITS;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn uuid4_hex_has_version_and_variant_marks() {
        for _ in 0..200 {
            let text = uuid4_hex().unwrap();
            assert_eq!(text.len(), 32);
            assert!(text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{text}");
            assert_eq!(&text[12..13], "4", "{text}");
            assert!(matches!(&text[16..17], "8" | "9" | "a" | "b"), "{text}");
        }
    }

    #[test]
    fn uuid4_hex_thousand_values_are_distinct() {
        let values: HashSet<String> = (0..1000).map(|_| uuid4_hex().unwrap()).collect();
        assert_eq!(values.len(), 1000);
    }

    #[test]
    fn fill_random_fills_every_length() {
        for length in [0usize, 1, 16, 4096] {
            let mut buffer = vec![0u8; length];
            fill_random(&mut buffer).unwrap();
            assert_eq!(buffer.len(), length);
        }
        // 16바이트가 모두 0 일 확률은 2^-128 이다.
        let mut buffer = [0u8; 16];
        fill_random(&mut buffer).unwrap();
        assert_ne!(buffer, [0u8; 16]);
    }

    #[test]
    fn fill_random_is_not_a_constant_source() {
        let mut first = vec![0u8; 4096];
        let mut second = vec![0u8; 4096];
        fill_random(&mut first).unwrap();
        fill_random(&mut second).unwrap();
        assert_ne!(first, second);
        // 바이트 값 256개 가운데 200개 넘게 나온다(4096바이트 고른 분포의 기대 값은 약 256).
        let seen: HashSet<u8> = first.iter().copied().collect();
        assert!(seen.len() > 200, "{}", seen.len());
    }
}
