use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::time::{Duration, Instant};

pub const PEER_MAX_FAILURES: usize = 5;
pub const PEER_WINDOW: Duration = Duration::from_secs(60);
pub const PEER_BLOCK: Duration = Duration::from_secs(5 * 60);
// Why: 상대 id(공개 키)는 공격자가 얼마든지 새로 만들 수 있다. 그래서 상대와 무관한 전체 실패 수도 제한한다.
pub const GLOBAL_MAX_FAILURES: usize = 30;
pub const GLOBAL_WINDOW: Duration = Duration::from_secs(60);
pub const GLOBAL_BLOCK: Duration = Duration::from_secs(60);
pub const MAX_PEERS: usize = 256;

struct Peer {
    failures: VecDeque<Instant>,
    blocked_until: Option<Instant>,
    last: Instant,
}

pub struct Limiter<K> {
    peers: HashMap<K, Peer>,
    global: VecDeque<Instant>,
    global_blocked_until: Option<Instant>,
}

impl<K: Hash + Eq + Clone> Default for Limiter<K> {
    fn default() -> Self {
        Self { peers: HashMap::new(), global: VecDeque::new(), global_blocked_until: None }
    }
}

impl<K: Hash + Eq + Clone> Limiter<K> {
    pub fn is_blocked(&self, peer: &K, now: Instant) -> bool {
        if self.global_blocked_until.is_some_and(|until| now < until) {
            return true;
        }
        self.peers.get(peer).and_then(|p| p.blocked_until).is_some_and(|until| now < until)
    }

    pub fn record_failure(&mut self, peer: K, now: Instant) {
        prune(&mut self.global, now, GLOBAL_WINDOW);
        self.global.push_back(now);
        if self.global.len() >= GLOBAL_MAX_FAILURES {
            self.global_blocked_until = Some(now + GLOBAL_BLOCK);
            self.global.clear();
        }
        let entry = self.peers.entry(peer).or_insert_with(|| Peer { failures: VecDeque::new(), blocked_until: None, last: now });
        entry.last = now;
        prune(&mut entry.failures, now, PEER_WINDOW);
        entry.failures.push_back(now);
        if entry.failures.len() >= PEER_MAX_FAILURES {
            entry.blocked_until = Some(now + PEER_BLOCK);
            entry.failures.clear();
        }
        if self.peers.len() > MAX_PEERS {
            self.shrink(now);
        }
    }

    pub fn record_success(&mut self, peer: &K) {
        self.peers.remove(peer);
    }

    #[cfg(test)]
    pub fn tracked_peers(&self) -> usize {
        self.peers.len()
    }

    // Why: 표가 끝없이 커지지 않게 한다. 끝난 기록을 먼저 지우고, 그래도 크면 차단 중이 아닌 오래된 상대부터 지운다.
    fn shrink(&mut self, now: Instant) {
        self.peers.retain(|_, p| p.blocked_until.is_some_and(|until| now < until) || p.failures.iter().any(|t| now.duration_since(*t) < PEER_WINDOW));
        while self.peers.len() > MAX_PEERS {
            let oldest = self
                .peers
                .iter()
                .min_by_key(|(_, p)| (p.blocked_until.is_some_and(|until| now < until), p.last))
                .map(|(k, _)| k.clone());
            match oldest {
                Some(key) => self.peers.remove(&key),
                None => break,
            };
        }
    }
}

fn prune(times: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while times.front().is_some_and(|t| now.duration_since(*t) >= window) {
        times.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fail(l: &mut Limiter<u32>, peer: u32, now: Instant, times: usize) {
        for _ in 0..times {
            l.record_failure(peer, now);
        }
    }

    #[test]
    fn peer_is_blocked_for_five_minutes_after_five_failures_in_a_minute() {
        let mut l = Limiter::default();
        let t = Instant::now();

        fail(&mut l, 1, t, 4);
        assert!(!l.is_blocked(&1, t));
        l.record_failure(1, t + Duration::from_secs(59));

        assert!(l.is_blocked(&1, t + Duration::from_secs(59)));
        assert!(l.is_blocked(&1, t + Duration::from_secs(59) + PEER_BLOCK - Duration::from_secs(1)));
        assert!(!l.is_blocked(&1, t + Duration::from_secs(59) + PEER_BLOCK));
        assert!(!l.is_blocked(&2, t + Duration::from_secs(59)), "다른 상대는 막지 않는다");
    }

    #[test]
    fn failures_older_than_a_minute_do_not_count() {
        let mut l = Limiter::default();
        let t = Instant::now();

        fail(&mut l, 1, t, 4);
        l.record_failure(1, t + PEER_WINDOW + Duration::from_secs(1));

        assert!(!l.is_blocked(&1, t + PEER_WINDOW + Duration::from_secs(1)));
    }

    #[test]
    fn success_clears_the_peer_failures() {
        let mut l = Limiter::default();
        let t = Instant::now();

        fail(&mut l, 1, t, 4);
        l.record_success(&1);
        l.record_failure(1, t);

        assert!(!l.is_blocked(&1, t));
    }

    #[test]
    fn many_new_peers_trigger_the_global_block_for_everyone() {
        let mut l = Limiter::default();
        let t = Instant::now();

        for peer in 0..(GLOBAL_MAX_FAILURES as u32 - 1) {
            l.record_failure(peer, t);
        }
        assert!(!l.is_blocked(&999, t));
        l.record_failure(1000, t);

        assert!(l.is_blocked(&999, t), "처음 보는 상대도 막는다");
        assert!(l.is_blocked(&999, t + GLOBAL_BLOCK - Duration::from_secs(1)));
        assert!(!l.is_blocked(&999, t + GLOBAL_BLOCK));
    }

    #[test]
    fn peer_table_has_an_upper_bound_and_keeps_blocked_peers() {
        let mut l = Limiter::default();
        let t = Instant::now();
        fail(&mut l, 0, t, PEER_MAX_FAILURES);

        for i in 1..=(MAX_PEERS as u32 * 2) {
            l.record_failure(i, t);
        }

        let after_global = t + GLOBAL_BLOCK + Duration::from_secs(1);
        assert!(l.tracked_peers() <= MAX_PEERS, "{}", l.tracked_peers());
        assert!(l.is_blocked(&0, after_global), "차단된 상대는 표에서 밀려나지 않는다");
        assert!(!l.is_blocked(&5, after_global));
    }
}
