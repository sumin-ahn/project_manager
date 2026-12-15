//! 쓰기가 끝났다는 알림 하나를 알림 스트림 손님 모두에게 (Python `_EventStream`). 구독마다 채널 하나다.

use serde_json::Value;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

struct Subscribers {
    next: u64,
    senders: Vec<(u64, Sender<Value>)>,
    closed: bool,
}

pub(crate) struct Events {
    subscribers: Mutex<Subscribers>,
}

/// 받은 알림, keep-alive 차례, 스트림 끝(닫힘).
#[derive(Debug, PartialEq)]
pub(crate) enum Notice {
    Event(Value),
    Idle,
    Closed,
}

/// 구독 하나 — 버리면(스트림 스레드가 끝나면) 구독이 풀린다.
pub(crate) struct Subscription<'a> {
    id: u64,
    receiver: Receiver<Value>,
    events: &'a Events,
}

impl Subscription<'_> {
    /// `wait` 동안 알림을 기다린다. 닫혔으면 `Closed`.
    pub fn next(&self, wait: Duration) -> Notice {
        match self.receiver.recv_timeout(wait) {
            Ok(event) => Notice::Event(event),
            Err(RecvTimeoutError::Timeout) => Notice::Idle,
            Err(RecvTimeoutError::Disconnected) => Notice::Closed,
        }
    }
}

impl Drop for Subscription<'_> {
    fn drop(&mut self) {
        self.events.locked().senders.retain(|(id, _)| *id != self.id);
    }
}

impl Events {
    pub fn new() -> Events {
        Events { subscribers: Mutex::new(Subscribers { next: 0, senders: Vec::new(), closed: false }) }
    }

    /// 잠금 안의 일은 목록 한 번 고치기라 반쯤 고친 상태가 남지 않는다 — 다른 스레드가 잠금을 쥔 채 끝났어도 그대로 쓴다.
    fn locked(&self) -> MutexGuard<'_, Subscribers> {
        self.subscribers.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 새 구독. 닫힌 뒤에는 None.
    pub fn subscribe(&self) -> Option<Subscription<'_>> {
        let mut subscribers = self.locked();
        if subscribers.closed {
            return None;
        }
        let (sender, receiver) = channel();
        let id = subscribers.next;
        subscribers.next += 1;
        subscribers.senders.push((id, sender));
        Some(Subscription { id, receiver, events: self })
    }

    /// 모든 구독에 한 번씩 보낸다. 받는 쪽이 사라진 구독은 뺀다.
    pub fn publish(&self, event: Value) {
        self.locked().senders.retain(|(_, sender)| sender.send(event.clone()).is_ok());
    }

    /// 닫는다 — 열린 스트림은 다음 기다림에서 `Closed` 를 받고 새 구독은 없다.
    pub fn close(&self) {
        let mut subscribers = self.locked();
        subscribers.closed = true;
        subscribers.senders.clear();
    }

    /// 열린 구독 수.
    pub fn listeners(&self) -> usize {
        self.locked().senders.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NO_WAIT: Duration = Duration::from_millis(0);

    #[test]
    fn every_subscriber_gets_each_event_once() {
        let events = Events::new();
        let (first, second) = (events.subscribe().expect("구독"), events.subscribe().expect("구독"));
        events.publish(json!({"name": "run", "path": "/p"}));
        for subscription in [&first, &second] {
            assert_eq!(subscription.next(NO_WAIT), Notice::Event(json!({"name": "run", "path": "/p"})));
            assert_eq!(subscription.next(NO_WAIT), Notice::Idle);
        }
        assert_eq!(events.listeners(), 2);
    }

    #[test]
    fn a_dropped_subscription_leaves_the_list() {
        let events = Events::new();
        let kept = events.subscribe().expect("구독");
        drop(events.subscribe().expect("구독"));
        assert_eq!(events.listeners(), 1);
        events.publish(json!({}));
        assert_eq!(kept.next(NO_WAIT), Notice::Event(json!({})));
        drop(kept);
        assert_eq!(events.listeners(), 0);
    }

    #[test]
    fn closing_ends_open_streams_and_refuses_new_ones() {
        let events = Events::new();
        let open = events.subscribe().expect("구독");
        events.close();
        assert_eq!(open.next(Duration::from_secs(5)), Notice::Closed);
        assert!(events.subscribe().is_none());
        assert_eq!(events.listeners(), 0);
    }
}
