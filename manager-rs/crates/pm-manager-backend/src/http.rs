//! HTTP 층 — 표준 라이브러리 `TcpListener` 위에 직접 짰다(새 crate 없음). 연결 하나에 요청 하나이고 모든 응답에
//! `Connection: close` 를 싣는다. 바깥 입력(거짓 Content-Length, 잘린 요청, 큰 머리, 느린 요청, 엉뚱한 꼴)이 무엇이든 그 연결만
//! 닫거나 오류 응답을 내고 서버는 계속 돈다.
//!
//! 모든 요청은 Host 확인을 먼저 지난다(DNS rebinding 막기). 어느 응답에도 `Access-Control-*` 머리가 없다.

use crate::assets::Assets;
use crate::calls::{api, Backend, Body, BODY_LIMIT, CLIENT_HEADER};
use crate::events::Notice;
use crate::server::CallObserver;
use std::io::{ErrorKind as IoKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 요청 하나(머리와 본문)를 다 받는 시간 상한과 머리 바이트 상한.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HttpLimits {
    pub deadline: Duration,
    pub head_max: usize,
}

pub(crate) const HTTP_LIMITS: HttpLimits = HttpLimits { deadline: Duration::from_secs(10), head_max: 16_384 };
/// 응답 쓰기 한 번의 시간 상한(받지 않는 손님에 매이지 않는다).
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// 알림 스트림의 keep-alive 간격.
pub(crate) const STREAM_INTERVAL: Duration = Duration::from_millis(500);
/// 읽기 한 번의 바이트.
const READ_CHUNK: usize = 4096;
/// 상한을 넘은 본문에 답한 뒤 버리며 읽는 최대 바이트(손님이 응답을 받기 전에 연결이 재설정되지 않게).
const DRAIN_LIMIT: usize = BODY_LIMIT;
const HEAD_END: &[u8] = b"\r\n\r\n";
const LINE_END: &str = "\r\n";
const API_PREFIX: &str = "/api/";
const EVENTS_PATH: &str = "/events";
const HTTP_VERSION_PREFIX: &str = "HTTP/1.";
const LOOPBACK_NAMES: [&str; 2] = ["127.0.0.1", "localhost"];
/// 포트 없는 Host 꼴이 뜻하는 포트.
const DEFAULT_HTTP_PORT: u16 = 80;
const JSON_TYPE: &str = "application/json; charset=utf-8";
const TEXT_TYPE: &str = "text/plain; charset=utf-8";
const STREAM_HEAD: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
const KEEP_ALIVE: &[u8] = b": keep-alive\n\n";
/// 표준 오류 한 줄의 머리.
pub(crate) const LOG_PREFIX: &str = "관리자 서버: ";

/// 표준 오류에 한 줄. 표준 오류마저 쓰지 못하면 알릴 자리가 없어 버린다(서버를 멈추지 않는다).
pub(crate) fn log_line(message: &str) {
    let _unreportable = writeln!(std::io::stderr(), "{LOG_PREFIX}{message}");
}

/// 손님이 끊은 연결의 쓰기 실패 — 정상 끝이라 기록하지 않는다.
fn is_hang_up(error: &std::io::Error) -> bool {
    matches!(error.kind(), IoKind::BrokenPipe | IoKind::ConnectionAborted | IoKind::ConnectionReset)
}

fn write_all(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), ()> {
    match stream.write_all(bytes).and_then(|()| stream.flush()) {
        Ok(()) => Ok(()),
        Err(error) => {
            if !is_hang_up(&error) {
                log_line(&format!("응답을 쓰지 못했다 ({error})"));
            }
            Err(())
        }
    }
}

/// Host 머리 값이 이 서버 주소인가 — `127.0.0.1:<포트>`·`localhost:<포트>`(이름은 ASCII 대소문자 무시), 포트가 80 이면 포트 없는 꼴도.
pub(crate) fn host_allowed(value: &str, port: u16) -> bool {
    let (name, given) = match value.rsplit_once(':') {
        Some((name, given)) => (name, Some(given)),
        None => (value, None),
    };
    let port_matches = match given {
        Some(given) => given == port.to_string(),
        None => port == DEFAULT_HTTP_PORT,
    };
    port_matches && LOOPBACK_NAMES.iter().any(|loopback| name.eq_ignore_ascii_case(loopback))
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers.iter().filter(move |(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

/// 요청을 다 받지 못하고 연결을 닫는 까닭(손님 쪽 일이라 기록하지 않는다)과 오류 응답.
enum Stop {
    Gone,
    Reply(u16, String),
}

/// 요청 하나를 받는 시계 — 머리와 본문을 합쳐 상한 안에서만 읽는다.
struct Reader<'a> {
    stream: &'a mut TcpStream,
    until: Instant,
}

impl Reader<'_> {
    fn read_some(&mut self, buffer: &mut [u8]) -> Result<usize, Stop> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Stop::Gone);
        }
        self.stream.set_read_timeout(Some(left)).map_err(|_| Stop::Gone)?;
        match self.stream.read(buffer) {
            Ok(0) | Err(_) => Err(Stop::Gone),
            Ok(count) => Ok(count),
        }
    }

    /// 빈 줄까지의 머리와 그 뒤에 이미 받은 바이트.
    fn head(&mut self, head_max: usize) -> Result<(Vec<u8>, Vec<u8>), Stop> {
        let mut received = Vec::new();
        let mut chunk = [0u8; READ_CHUNK];
        loop {
            if let Some(end) = received.windows(HEAD_END.len()).position(|window| window == HEAD_END) {
                if end > head_max {
                    return Err(Stop::Reply(431, format!("요청 머리가 {head_max} 바이트를 넘었다.")));
                }
                let rest = received.split_off(end + HEAD_END.len());
                received.truncate(end);
                return Ok((received, rest));
            }
            if received.len() > head_max {
                return Err(Stop::Reply(431, format!("요청 머리가 {head_max} 바이트를 넘었다.")));
            }
            let count = self.read_some(&mut chunk)?;
            received.extend_from_slice(&chunk[..count]);
        }
    }

    /// 머리 뒤에 받은 `rest` 를 포함해 정확히 `length` 바이트.
    fn body(&mut self, mut rest: Vec<u8>, length: usize) -> Result<Vec<u8>, Stop> {
        let mut chunk = [0u8; READ_CHUNK];
        while rest.len() < length {
            let count = self.read_some(&mut chunk)?;
            rest.extend_from_slice(&chunk[..count]);
        }
        rest.truncate(length);
        Ok(rest)
    }

    /// 답을 쓴 뒤 남은 본문을 버리며 읽는다(상한·시간 안에서만).
    fn drain(&mut self) {
        let mut chunk = [0u8; READ_CHUNK];
        let mut drained = 0usize;
        while drained < DRAIN_LIMIT {
            match self.read_some(&mut chunk) {
                Ok(count) => drained += count,
                Err(_) => return,
            }
        }
    }
}

fn bad_request(reason: &str) -> Stop {
    Stop::Reply(400, format!("요청을 읽지 못했다: {reason}"))
}

fn parse_head(head: &[u8]) -> Result<Request, Stop> {
    let text = std::str::from_utf8(head).map_err(|_| bad_request("머리가 UTF-8 이 아니다"))?;
    let mut lines = text.split(LINE_END);
    let line = lines.next().unwrap_or_default();
    let parts: Vec<&str> = line.split(' ').collect();
    let [method, target, version] = parts[..] else {
        return Err(bad_request("요청 줄이 방법·대상·판 셋이 아니다"));
    };
    if method.is_empty() || target.is_empty() || !version.starts_with(HTTP_VERSION_PREFIX) {
        return Err(bad_request("요청 줄이 HTTP/1 꼴이 아니다"));
    }
    let mut headers = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(bad_request("머리 줄에 : 이 없다"));
        };
        if name.is_empty() || name.starts_with([' ', '\t']) || name.ends_with([' ', '\t']) {
            return Err(bad_request("머리 이름이 비었거나 빈칸이 있다"));
        }
        headers.push((name.to_string(), value.trim_matches([' ', '\t']).to_string()));
    }
    Ok(Request { method: method.to_string(), target: target.to_string(), headers })
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        411 => "Length Required",
        431 => "Request Header Fields Too Large",
        _ => "Not Implemented",
    }
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8], head_only: bool) {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason_phrase(status),
        body.len()
    );
    let mut bytes = head.into_bytes();
    if !head_only {
        bytes.extend_from_slice(body);
    }
    let _ended = write_all(stream, &bytes);
}

fn respond_text(stream: &mut TcpStream, status: u16, text: &str) {
    respond(stream, status, TEXT_TYPE, text.as_bytes(), false);
}

/// 서버가 연결 하나를 처리하는 데 쓰는 값.
pub(crate) struct Shared {
    pub backend: Backend,
    pub assets: Assets,
    pub port: u16,
    pub limits: HttpLimits,
    pub observer: Option<Arc<dyn CallObserver>>,
}

/// 연결 하나 — 요청 하나를 읽고 답한 뒤 닫는다.
pub(crate) fn handle(shared: &Shared, mut stream: TcpStream) {
    if let Err(error) = stream.set_write_timeout(Some(WRITE_TIMEOUT)) {
        log_line(&format!("연결의 쓰기 시간 상한을 정하지 못했다 ({error})"));
        return;
    }
    let mut reader_stream = match stream.try_clone() {
        Ok(clone) => clone,
        Err(error) => {
            log_line(&format!("연결을 복제하지 못했다 ({error})"));
            return;
        }
    };
    let mut reader = Reader { stream: &mut reader_stream, until: Instant::now() + shared.limits.deadline };
    match serve(shared, &mut reader, &mut stream) {
        Ok(drain) => {
            if drain {
                let _write_side_already_closed = stream.shutdown(Shutdown::Write);
                reader.drain();
            }
        }
        Err(Stop::Gone) => {}
        Err(Stop::Reply(status, text)) => respond_text(&mut stream, status, &text),
    }
}

/// 요청 하나를 읽고 답한다. 참이면 답을 쓴 뒤 남은 본문을 버리며 읽는다.
fn serve(shared: &Shared, reader: &mut Reader<'_>, stream: &mut TcpStream) -> Result<bool, Stop> {
    let (head, rest) = reader.head(shared.limits.head_max)?;
    let request = parse_head(&head)?;
    let hosts: Vec<&str> = request.values("Host").collect();
    if !matches!(hosts[..], [host] if host_allowed(host, shared.port)) {
        let shown = if hosts.is_empty() { "(없음)".to_string() } else { hosts.join(", ") };
        return Err(Stop::Reply(403, format!("Host 머리가 이 서버 주소가 아니라 받지 않았다: {shown}")));
    }
    let path = request.target.split('?').next().unwrap_or_default();
    let missing = || Stop::Reply(404, format!("없는 파일이다: {path}"));
    if !path.starts_with('/') {
        return Err(missing());
    }
    match request.method.as_str() {
        "POST" => {
            let body = read_body(&request, reader, rest)?;
            let drain = matches!(body, Body::TooLarge);
            let Some(name) = path.strip_prefix(API_PREFIX) else {
                respond_text(stream, 404, &format!("없는 파일이다: {path}"));
                return Ok(drain);
            };
            let client = request.values(CLIENT_HEADER).next();
            let reply = api(&shared.backend, name, client, body);
            respond(stream, 200, JSON_TYPE, reply.to_string().as_bytes(), false);
            if let Some(observer) = &shared.observer {
                observer.answered(name, client, &reply);
            }
            Ok(drain)
        }
        "GET" if path == EVENTS_PATH => {
            stream_events(shared, stream);
            Ok(false)
        }
        "GET" | "HEAD" => {
            let (bytes, content_type) = shared.assets.lookup(path).ok_or_else(missing)?;
            respond(stream, 200, content_type, bytes, request.method == "HEAD");
            Ok(false)
        }
        other => Err(Stop::Reply(501, format!("지원하지 않는 방법이다: {other}"))),
    }
}

/// POST 본문 — `Transfer-Encoding` 은 411, Content-Length 가 없으면 빈 본문, 둘 이상이거나 수가 아니면 400, 상한을 넘으면 읽지 않는다.
fn read_body(request: &Request, reader: &mut Reader<'_>, rest: Vec<u8>) -> Result<Body, Stop> {
    if request.values("Transfer-Encoding").next().is_some() {
        return Err(Stop::Reply(411, "Transfer-Encoding 본문은 받지 않는다 — Content-Length 로 보내라.".to_string()));
    }
    let lengths: Vec<&str> = request.values("Content-Length").collect();
    let length = match lengths[..] {
        [] => 0,
        [length] if !length.is_empty() && length.bytes().all(|byte| byte.is_ascii_digit()) => {
            match length.parse::<usize>() {
                Ok(length) if length <= BODY_LIMIT => length,
                _ => return Ok(Body::TooLarge),
            }
        }
        _ => return Err(bad_request("Content-Length 가 하나의 수가 아니다")),
    };
    reader.body(rest, length).map(Body::Bytes)
}

/// 알림 스트림 — 머리를 쓰고 0.5초마다 keep-alive, 쓰기가 끝날 때마다 `data:` 한 줄. 손님이 끊거나 서버가 멈추면 끝난다.
fn stream_events(shared: &Shared, stream: &mut TcpStream) {
    let Some(subscription) = shared.backend.events.subscribe() else {
        return;
    };
    if write_all(stream, STREAM_HEAD).is_err() {
        return;
    }
    loop {
        let bytes = match subscription.next(STREAM_INTERVAL) {
            Notice::Closed => return,
            Notice::Idle => KEEP_ALIVE.to_vec(),
            Notice::Event(event) => format!("data: {event}\n\n").into_bytes(),
        };
        if write_all(stream, &bytes).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{start_with, Limits, ServerOptions};
    use std::borrow::Cow;

    #[test]
    fn the_host_must_be_this_server_address() {
        for passing in ["127.0.0.1:4321", "localhost:4321", "LOCALHOST:4321", "LocalHost:4321"] {
            assert!(host_allowed(passing, 4321), "{passing}");
        }
        for refused in ["evil.example:4321", "127.0.0.1:4322", "127.0.0.1", "localhost", "", ":4321", "[::1]:4321",
                        "127.0.0.2:4321", "127.0.0.1:04321", "localhost.:4321", "127.0.0.1:4321:4321"] {
            assert!(!host_allowed(refused, 4321), "{refused}");
        }
        assert!(host_allowed("127.0.0.1", 80) && host_allowed("localhost", 80) && host_allowed("localhost:80", 80));
        assert!(!host_allowed("127.0.0.1", 8080));
    }

    #[test]
    fn the_request_head_is_read_strictly() {
        let request = parse_head(b"POST /api/run?x HTTP/1.1\r\nHost: 127.0.0.1:1\r\nX-Manager-Client:  window ").ok().expect("머리");
        assert_eq!((request.method.as_str(), request.target.as_str()), ("POST", "/api/run?x"));
        assert_eq!(request.values("x-manager-client").collect::<Vec<_>>(), ["window"]);
        for broken in [&b"GET /"[..], b"GET / HTTP/2", b"GET  / HTTP/1.1", b"GET / HTTP/1.1\r\nno colon", b"GET / HTTP/1.1\r\n folded: x",
                       b"GET / HTTP/1.1\r\nname : x", b"\xff / HTTP/1.1", b""] {
            assert!(matches!(parse_head(broken), Err(Stop::Reply(400, _))), "{}", String::from_utf8_lossy(broken));
        }
    }

    /// 느린 요청은 시간 상한에서 연결이 닫히고, 서버는 다음 요청에 답한다(상한을 시험용으로 줄인 서버).
    #[test]
    fn a_slow_request_is_dropped_at_the_deadline_and_the_server_keeps_answering() {
        let assets = Assets::from_files(vec![("index.html".to_string(), Cow::Borrowed(&b"<html>"[..]))]).expect("표");
        let registry = std::env::temp_dir().join(format!("pm-manager-backend-http-{}.json", std::process::id()));
        let options = ServerOptions {
            port: 0,
            registry: Some(registry),
            assets,
            folder_picker: None,
            env: pm_infra::env::Env::from_pairs([("HOME", "/nonexistent")]),
            limits: Limits::DEFAULT,
            observer: None,
            new_home_pm: std::env::temp_dir().join("pm"),
        };
        let limits = HttpLimits { deadline: Duration::from_millis(300), head_max: 64 };
        let server = start_with(options, limits).expect("서버");
        let address = ("127.0.0.1", server.port());
        let mut slow = TcpStream::connect(address).expect("연결");
        slow.write_all(b"GET / HTTP/1.1\r\n").expect("쓰기");
        slow.set_read_timeout(Some(Duration::from_secs(5))).expect("상한");
        let started = Instant::now();
        let mut received = Vec::new();
        let read = slow.read_to_end(&mut received);
        let waited = started.elapsed();
        let mut big = TcpStream::connect(address).expect("연결");
        big.write_all(format!("GET /{} HTTP/1.1\r\n", "a".repeat(200)).as_bytes()).expect("쓰기");
        let mut answer = String::new();
        big.set_read_timeout(Some(Duration::from_secs(5))).expect("상한");
        big.read_to_string(&mut answer).expect("답");
        let mut next = TcpStream::connect(address).expect("연결");
        next.write_all(format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", server.port()).as_bytes()).expect("쓰기");
        let mut page = String::new();
        next.set_read_timeout(Some(Duration::from_secs(5))).expect("상한");
        next.read_to_string(&mut page).expect("답");
        server.stop();
        assert!(read.is_ok() && received.is_empty(), "{read:?} {received:?}");
        assert!(waited >= Duration::from_millis(250) && waited < Duration::from_secs(4), "{waited:?}");
        assert!(answer.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"), "{answer}");
        assert!(answer.ends_with("요청 머리가 64 바이트를 넘었다."), "{answer}");
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n") && page.ends_with("<html>"), "{page}");
    }
}
