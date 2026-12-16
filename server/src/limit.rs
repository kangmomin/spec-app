use std::collections::HashMap;
use std::convert::Infallible;
use std::hash::Hash;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::AppState;
use crate::error::{ApiError, ErrorCode};

pub const WINDOW: Duration = Duration::from_secs(60);
pub const DAY: Duration = Duration::from_secs(24 * 60 * 60);
pub const MAX_ENTRIES: usize = 10_000;

struct Slot {
    started: Instant,
    count: u32,
}

// Why: 같은 고정 창 규칙을 IP(로그인·API·실패)와 key id(MCP 성공 요청) 둘 다에 쓴다.
pub struct RateLimiter<K = IpAddr> {
    limit: u32,
    window: Duration,
    capacity: usize,
    slots: Mutex<HashMap<K, Slot>>,
}

impl<K: Copy + Eq + Hash> RateLimiter<K> {
    pub fn new(limit: u32, window: Duration, capacity: usize) -> Self {
        Self {
            limit,
            window,
            capacity,
            slots: Mutex::new(HashMap::new()),
        }
    }

    // Why: 시각을 인자로 받아 테스트가 창 경계를 기다리지 않고 확인할 수 있게 한다.
    pub fn check(&self, key: K, now: Instant) -> bool {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = slots.get_mut(&key) {
            if now.saturating_duration_since(slot.started) >= self.window {
                slot.started = now;
                slot.count = 0;
            }
            if slot.count >= self.limit {
                return false;
            }
            slot.count += 1;
            return true;
        }

        self.make_room(&mut slots, now);
        if self.limit == 0 {
            return false;
        }
        slots.insert(
            key,
            Slot {
                started: now,
                count: 1,
            },
        );
        true
    }

    pub fn blocked(&self, key: K, now: Instant) -> bool {
        if self.limit == 0 {
            return true;
        }
        let slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.get(&key).is_some_and(|slot| {
            now.saturating_duration_since(slot.started) < self.window && slot.count >= self.limit
        })
    }

    pub fn record(&self, key: K, now: Instant) {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = slots.get_mut(&key) {
            if now.saturating_duration_since(slot.started) >= self.window {
                slot.started = now;
                slot.count = 0;
            }
            slot.count = slot.count.saturating_add(1);
            return;
        }
        self.make_room(&mut slots, now);
        slots.insert(
            key,
            Slot {
                started: now,
                count: 1,
            },
        );
    }

    fn make_room(&self, slots: &mut HashMap<K, Slot>, now: Instant) {
        if slots.len() >= self.capacity {
            let window = self.window;
            slots.retain(|_, s| now.saturating_duration_since(s.started) < window);
            if slots.len() >= self.capacity
                && let Some(oldest) = slots.iter().min_by_key(|(_, s)| s.started).map(|(k, _)| *k)
            {
                slots.remove(&oldest);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.slots.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// Why: IPv6는 한 사용자가 /64 안의 주소를 마음대로 바꿀 수 있어 /64 단위로 센다.
pub fn limit_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let bits = u128::from(v6) & !((1u128 << 64) - 1);
                IpAddr::V6(Ipv6Addr::from(bits))
            }
        },
    }
}

pub fn client_ip(
    headers: &HeaderMap,
    peer: IpAddr,
    ip_header: Option<&str>,
    trust_proxy_hops: usize,
) -> IpAddr {
    if let Some(name) = ip_header {
        return headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_ip)
            .unwrap_or(peer);
    }
    if trust_proxy_hops == 0 {
        return peer;
    }
    // Why: 여러 X-Forwarded-For 헤더는 순서대로 이어 붙인 한 목록과 같다.
    let entries: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    // Why: 항목이 홉 수보다 적으면 프록시를 거치지 않은 요청이므로 남은 값은 클라이언트가 쓴 것이다.
    if entries.len() < trust_proxy_hops {
        return peer;
    }
    parse_ip(entries[entries.len() - trust_proxy_hops]).unwrap_or(peer)
}

fn parse_ip(raw: &str) -> Option<IpAddr> {
    let raw = raw.trim();
    raw.parse::<IpAddr>()
        .or_else(|_| raw.parse::<SocketAddr>().map(|s| s.ip()))
        .ok()
}

// Why: 제한 확인 위치마다 연결 주소·프록시 설정을 다시 읽지 않게 추출기로 묶는다.
pub struct ClientKey(pub IpAddr);

impl FromRequestParts<AppState> for ClientKey {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(client_key(parts, state)))
    }
}

pub fn client_key(parts: &Parts, state: &AppState) -> IpAddr {
    let peer = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| c.0.ip());
    limit_key(client_ip(
        &parts.headers,
        peer,
        state.config.ip_header.as_deref(),
        state.config.trust_proxy_hops,
    ))
}

pub async fn api_limit(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let key = client_key(&parts, &state);
    if !state.api_limiter.check(key, Instant::now()) {
        return ApiError::new(ErrorCode::RateLimited).into_response();
    }
    next.run(Request::from_parts(parts, body)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::net::Ipv4Addr;

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("IP")
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).expect("헤더 값"));
        }
        h
    }

    const PEER: &str = "10.0.0.9";

    #[test]
    fn allows_limit_then_blocks_within_window() {
        let l = RateLimiter::new(30, WINDOW, MAX_ENTRIES);
        let t0 = Instant::now();
        let k = ip("203.0.113.1");
        for i in 0..30 {
            assert!(l.check(k, t0 + Duration::from_millis(i)), "{i}번째 거부됨");
        }
        assert!(!l.check(k, t0 + Duration::from_secs(1)));
        assert!(!l.check(k, t0 + Duration::from_secs(59)));
    }

    #[test]
    fn api_limit_is_300() {
        let l = RateLimiter::new(300, WINDOW, MAX_ENTRIES);
        let t0 = Instant::now();
        let k = ip("203.0.113.2");
        for _ in 0..300 {
            assert!(l.check(k, t0));
        }
        assert!(!l.check(k, t0));
    }

    #[test]
    fn fixed_window_resets_after_one_minute() {
        let l = RateLimiter::new(30, WINDOW, MAX_ENTRIES);
        let t0 = Instant::now();
        let k = ip("203.0.113.3");
        for _ in 0..31 {
            l.check(k, t0);
        }
        assert!(!l.check(k, t0 + Duration::from_secs(59)));
        assert!(l.check(k, t0 + Duration::from_secs(61)));
    }

    #[test]
    fn keys_are_counted_separately() {
        let l = RateLimiter::new(1, WINDOW, MAX_ENTRIES);
        let t0 = Instant::now();
        assert!(l.check(ip("203.0.113.4"), t0));
        assert!(!l.check(ip("203.0.113.4"), t0));
        assert!(l.check(ip("203.0.113.5"), t0));
    }

    #[test]
    fn full_table_drops_oldest_entry() {
        let l = RateLimiter::new(1, WINDOW, 2);
        let t0 = Instant::now();
        let (a, b, c) = (ip("198.51.100.1"), ip("198.51.100.2"), ip("198.51.100.3"));
        assert!(l.check(a, t0));
        assert!(l.check(b, t0 + Duration::from_secs(1)));
        assert!(l.check(c, t0 + Duration::from_secs(2)));
        assert_eq!(l.len(), 2);
        // Why: a가 버려졌으므로 같은 창 안이어도 새 항목으로 다시 허용된다.
        assert!(l.check(a, t0 + Duration::from_secs(3)));
        assert!(!l.check(c, t0 + Duration::from_secs(4)));
        assert_eq!(l.len(), 2);
    }

    #[test]
    fn table_is_capped_at_10000_entries() {
        assert_eq!(MAX_ENTRIES, 10_000);
        let l = RateLimiter::new(1, WINDOW, MAX_ENTRIES);
        let t0 = Instant::now();
        for i in 0..=10_000u32 {
            let k = IpAddr::V4(Ipv4Addr::from(0x0A00_0000 + i));
            assert!(l.check(k, t0 + Duration::from_micros(u64::from(i))));
        }
        assert_eq!(l.len(), 10_000);
        let first = IpAddr::V4(Ipv4Addr::from(0x0A00_0000));
        let last = IpAddr::V4(Ipv4Addr::from(0x0A00_0000 + 10_000));
        let later = t0 + Duration::from_secs(1);
        assert!(!l.check(last, later), "가장 새 항목은 남아 있어야 함");
        assert!(l.check(first, later), "가장 오래된 항목은 버려져야 함");
    }

    #[test]
    fn blocked_does_not_count_and_record_counts_failures_only() {
        let l = RateLimiter::new(3, WINDOW, MAX_ENTRIES);
        let t0 = Instant::now();
        let k = ip("203.0.113.9");
        for _ in 0..10 {
            assert!(!l.blocked(k, t0), "확인만으로는 세지 않음");
        }
        for i in 0..3 {
            assert!(!l.blocked(k, t0), "{i}번째 실패 전");
            l.record(k, t0);
        }
        assert!(l.blocked(k, t0 + Duration::from_secs(1)));
        l.record(k, t0 + Duration::from_secs(2));
        assert!(l.blocked(k, t0 + Duration::from_secs(59)));
        assert!(
            !l.blocked(k, t0 + Duration::from_secs(61)),
            "창이 지나면 풀림"
        );
        assert!(!l.blocked(ip("203.0.113.10"), t0), "다른 키는 따로 센다");
    }

    #[test]
    fn record_starts_new_window_after_expiry() {
        let l = RateLimiter::new(1, WINDOW, MAX_ENTRIES);
        let t0 = Instant::now();
        let k = ip("203.0.113.11");
        l.record(k, t0);
        assert!(l.blocked(k, t0));
        l.record(k, t0 + Duration::from_secs(61));
        assert!(l.blocked(k, t0 + Duration::from_secs(62)), "새 창에서 1번");
        assert!(!l.blocked(k, t0 + Duration::from_secs(122)));
    }

    #[test]
    fn record_keeps_table_capped() {
        let l = RateLimiter::new(1, WINDOW, 2);
        let t0 = Instant::now();
        let (a, b, c) = (
            ip("198.51.100.21"),
            ip("198.51.100.22"),
            ip("198.51.100.23"),
        );
        l.record(a, t0);
        l.record(b, t0 + Duration::from_secs(1));
        l.record(c, t0 + Duration::from_secs(2));
        assert_eq!(l.len(), 2);
        assert!(
            !l.blocked(a, t0 + Duration::from_secs(3)),
            "가장 오래된 항목은 버려짐"
        );
        assert!(l.blocked(c, t0 + Duration::from_secs(3)));
    }

    #[test]
    fn non_ip_keys_are_counted_separately() {
        let l: RateLimiter<i64> = RateLimiter::new(2, WINDOW, MAX_ENTRIES);
        let t0 = Instant::now();
        assert!(l.check(7, t0));
        assert!(l.check(7, t0));
        assert!(!l.check(7, t0));
        assert!(l.check(8, t0));
    }

    #[test]
    fn ipv6_is_grouped_by_64_prefix() {
        let a = limit_key(ip("2001:db8:1:2:aaaa::1"));
        let b = limit_key(ip("2001:db8:1:2:bbbb:cccc:dddd:9"));
        let other = limit_key(ip("2001:db8:1:3::1"));
        assert_eq!(a, b);
        assert_ne!(a, other);
        assert_eq!(a, ip("2001:db8:1:2::"));
    }

    #[test]
    fn ipv4_key_is_unchanged() {
        assert_eq!(limit_key(ip("203.0.113.7")), ip("203.0.113.7"));
        assert_ne!(limit_key(ip("203.0.113.7")), limit_key(ip("203.0.113.8")));
    }

    #[test]
    fn uses_peer_without_proxy_settings() {
        let h = headers(&[("x-forwarded-for", "1.1.1.1"), ("x-real-ip", "2.2.2.2")]);
        assert_eq!(client_ip(&h, ip(PEER), None, 0), ip(PEER));
    }

    #[test]
    fn ip_header_takes_priority() {
        let h = headers(&[
            ("x-real-ip", "198.51.100.4"),
            ("x-forwarded-for", "1.1.1.1, 2.2.2.2"),
        ]);
        assert_eq!(
            client_ip(&h, ip(PEER), Some("X-Real-IP"), 1),
            ip("198.51.100.4")
        );
    }

    #[test]
    fn missing_ip_header_falls_back_to_peer() {
        let h = headers(&[("x-forwarded-for", "1.1.1.1, 2.2.2.2")]);
        assert_eq!(client_ip(&h, ip(PEER), Some("X-Real-IP"), 1), ip(PEER));
    }

    #[test]
    fn trust_proxy_hops_picks_nth_from_right() {
        let h = headers(&[("x-forwarded-for", "1.1.1.1, 2.2.2.2, 3.3.3.3")]);
        assert_eq!(client_ip(&h, ip(PEER), None, 1), ip("3.3.3.3"));
        assert_eq!(client_ip(&h, ip(PEER), None, 2), ip("2.2.2.2"));
        assert_eq!(client_ip(&h, ip(PEER), None, 0), ip(PEER));
    }

    #[test]
    fn spoofed_forwarded_for_is_ignored_with_one_hop() {
        // Why: 클라이언트가 보낸 값 뒤에 프록시가 실제 주소를 붙이므로 오른쪽 값만 믿는다.
        let h = headers(&[("x-forwarded-for", "9.9.9.9, 5.5.5.5")]);
        assert_eq!(client_ip(&h, ip(PEER), None, 1), ip("5.5.5.5"));
    }
}
