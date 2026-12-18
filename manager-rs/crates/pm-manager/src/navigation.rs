//! 창 웹뷰가 옮겨 가도 되는 주소 (T-1169). 창은 같은 프로세스의 뒤쪽 서버 손님이라 그 서버 주소 밖으로 최상위 이동하지 않는다.

/// 서버 주소(`http://127.0.0.1:<포트>`, `Server::url`) 뒤에 `/` 를 붙인 머리로 시작하는 주소만 참이다. 웹뷰는 기본 포트를 주소에서
/// 빼고 넘기므로(`http://127.0.0.1:80/` 이 `http://127.0.0.1/`) 포트가 80 이면 그 꼴도 같은 서버다.
pub(crate) fn navigable(server_url: &str, url: &str) -> bool {
    let default_port_form = server_url.strip_suffix(":80");
    [Some(server_url), default_port_form].into_iter().flatten().any(|origin| url.strip_prefix(origin).is_some_and(|rest| rest.starts_with('/')))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 서버 주소 머리 뒤가 `/` 인 주소만 옮겨 갈 수 있다. 포트 80 은 웹뷰가 포트를 뺀 꼴로 넘긴다.
    #[test]
    fn only_this_server_address_is_navigable() {
        let server = "http://127.0.0.1:4321";
        for allowed in ["http://127.0.0.1:4321/", "http://127.0.0.1:4321/?client=window", "http://127.0.0.1:4321/index.html#top"] {
            assert!(navigable(server, allowed), "{allowed}");
        }
        for refused in ["http://127.0.0.1:4321", "http://127.0.0.1:43210/", "http://127.0.0.1:4321.evil.example/", "http://127.0.0.1:4321@evil.example/",
                        "https://127.0.0.1:4321/", "http://localhost:4321/", "http://127.0.0.1/", "https://example.com/", "file:///etc/passwd",
                        "about:blank", "data:text/html,x", "blob:http://127.0.0.1:4321/x", ""] {
            assert!(!navigable(server, refused), "{refused}");
        }
        assert!(navigable("http://127.0.0.1:80", "http://127.0.0.1/?client=window"));
        assert!(navigable("http://127.0.0.1:80", "http://127.0.0.1:80/"));
        assert!(!navigable("http://127.0.0.1:80", "http://127.0.0.1:8080/"));
        assert!(!navigable("http://127.0.0.1:8080", "http://127.0.0.1/"));
    }
}
