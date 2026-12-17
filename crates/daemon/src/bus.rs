use crate::sync::LockExt;
use den_protocol::Event;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

pub const RING_CAPACITY: usize = 1024;
pub const LIVE_CAPACITY: usize = 1024;

struct BusState {
    next_seq: u64,
    ring: VecDeque<Event>,
    ring_capacity: usize,
}

#[derive(Clone)]
pub struct EventBus {
    inner: Arc<BusInner>,
}

struct BusInner {
    state: Mutex<BusState>,
    live: broadcast::Sender<Event>,
}

pub struct Subscription {
    pub gap: Option<Event>,
    pub replay: Vec<Event>,
    pub live: broadcast::Receiver<Event>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(RING_CAPACITY, LIVE_CAPACITY)
    }
}

impl EventBus {
    pub fn new(ring_capacity: usize, live_capacity: usize) -> Self {
        let (live, _) = broadcast::channel(live_capacity);
        Self {
            inner: Arc::new(BusInner {
                state: Mutex::new(BusState {
                    next_seq: 1,
                    ring: VecDeque::new(),
                    ring_capacity,
                }),
                live,
            }),
        }
    }

    pub fn publish(&self, make: impl FnOnce(u64) -> Event) -> Event {
        let mut state = self.inner.state.lock_or_recover();
        let seq = state.next_seq;
        state.next_seq += 1;
        let event = make(seq);
        state.ring.push_back(event.clone());
        while state.ring.len() > state.ring_capacity {
            state.ring.pop_front();
        }
        drop(state);
        let _ = self.inner.live.send(event.clone());
        event
    }

    /// Live events only, without replaying the ring.
    pub fn live(&self) -> broadcast::Receiver<Event> {
        self.inner.live.subscribe()
    }

    #[cfg(test)]
    pub fn latest_seq(&self) -> u64 {
        self.inner.state.lock_or_recover().next_seq - 1
    }

    pub fn subscribe(&self, since: Option<u64>) -> Subscription {
        let since = since.unwrap_or(0);
        let state = self.inner.state.lock_or_recover();
        let latest = state.next_seq - 1;
        let (gap, replay) = if since > latest {
            (
                Some(gap_event(latest)),
                state.ring.iter().cloned().collect(),
            )
        } else if since == latest {
            (None, Vec::new())
        } else {
            let oldest = state.ring.front().map(Event::seq);
            if oldest.is_none_or(|o| o > since + 1) {
                (Some(gap_event(since)), state.ring.iter().cloned().collect())
            } else {
                (
                    None,
                    state
                        .ring
                        .iter()
                        .skip_while(|e| e.seq() <= since)
                        .cloned()
                        .collect(),
                )
            }
        };
        let live = self.inner.live.subscribe();
        Subscription { gap, replay, live }
    }
}

fn gap_event(last_contiguous: u64) -> Event {
    Event::Gap {
        seq: last_contiguous + 1,
        last_contiguous,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_updated(seq: u64) -> Event {
        Event::SessionUpdated {
            seq,
            session: "abcd1234-den".to_string(),
        }
    }

    fn drain(mut sub: Subscription) -> Vec<Event> {
        let mut out = Vec::new();
        if let Some(gap) = sub.gap {
            out.push(gap);
        }
        out.extend(sub.replay);
        while let Ok(event) = sub.live.try_recv() {
            out.push(event);
        }
        out
    }

    #[test]
    fn seq_starts_at_one_and_increments() {
        let bus = EventBus::new(8, 8);
        let e1 = bus.publish(session_updated);
        let e2 = bus.publish(session_updated);
        assert_eq!(e1.seq(), 1);
        assert_eq!(e2.seq(), 2);
        assert_eq!(bus.latest_seq(), 2);
    }

    #[test]
    fn subscribe_replays_missed_events_in_order() {
        let bus = EventBus::new(8, 8);
        bus.publish(session_updated);
        bus.publish(session_updated);
        bus.publish(session_updated);
        let events = drain(bus.subscribe(Some(1)));
        assert_eq!(
            events.iter().map(Event::seq).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert!(
            events
                .iter()
                .all(|e| matches!(e, Event::SessionUpdated { .. }))
        );
    }

    #[test]
    fn subscribe_none_replays_everything() {
        let bus = EventBus::new(8, 8);
        bus.publish(session_updated);
        bus.publish(session_updated);
        let events = drain(bus.subscribe(None));
        assert_eq!(
            events.iter().map(Event::seq).collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn up_to_date_client_gets_tail_only_no_dup() {
        let bus = EventBus::new(8, 8);
        bus.publish(session_updated);
        let sub = bus.subscribe(Some(1));
        assert!(sub.gap.is_none());
        assert!(sub.replay.is_empty());
        bus.publish(session_updated);
        let events = drain(sub);
        assert_eq!(events.iter().map(Event::seq).collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn evicted_history_yields_gap_then_retained_ring() {
        let bus = EventBus::new(2, 8);
        for _ in 0..4 {
            bus.publish(session_updated);
        }
        let events = drain(bus.subscribe(Some(0)));
        assert_eq!(
            events.first(),
            Some(&Event::Gap {
                seq: 1,
                last_contiguous: 0
            })
        );
        assert_eq!(
            events.iter().skip(1).map(Event::seq).collect::<Vec<_>>(),
            vec![3, 4]
        );
    }

    #[test]
    fn client_ahead_of_daemon_is_an_epoch_gap_not_silence() {
        let bus = EventBus::new(8, 8);
        bus.publish(session_updated);
        bus.publish(session_updated);
        let events = drain(bus.subscribe(Some(500)));
        assert_eq!(
            events.first(),
            Some(&Event::Gap {
                seq: 3,
                last_contiguous: 2
            })
        );
        assert_eq!(
            events.iter().skip(1).map(Event::seq).collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[tokio::test]
    async fn live_lag_catches_up_from_ring_without_gap_when_history_is_retained() {
        let bus = EventBus::new(8, 2);
        let mut sub = bus.subscribe(None);
        for _ in 0..5 {
            bus.publish(session_updated);
        }
        assert!(matches!(
            sub.live.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        let catch_up = bus.subscribe(Some(0));
        assert!(catch_up.gap.is_none());
        assert_eq!(catch_up.replay.len(), 5);
    }

    #[tokio::test]
    async fn live_lag_yields_gap_when_ring_has_evicted() {
        let bus = EventBus::new(2, 2);
        let mut sub = bus.subscribe(None);
        for _ in 0..5 {
            bus.publish(session_updated);
        }
        assert!(matches!(
            sub.live.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        let catch_up = bus.subscribe(Some(0));
        assert_eq!(
            catch_up.gap,
            Some(Event::Gap {
                seq: 1,
                last_contiguous: 0
            })
        );
        assert_eq!(
            catch_up.replay.iter().map(Event::seq).collect::<Vec<_>>(),
            vec![4, 5]
        );
    }

    #[tokio::test]
    async fn publish_wakes_live_subscriber() {
        let bus = EventBus::new(8, 8);
        let mut sub = bus.subscribe(None);
        bus.publish(session_updated);
        let event = sub.live.recv().await.unwrap();
        assert_eq!(event.seq(), 1);
    }
}
