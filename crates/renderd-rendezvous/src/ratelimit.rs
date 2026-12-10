//! Token-bucket rate limits, kept per source IP by the rendezvous server.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// A rate: up to `burst` events at once, refilled at `per_minute` a minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    /// Events allowed back to back.
    pub burst: u32,
    /// Events allowed per minute once the burst is spent.
    pub per_minute: u32,
}

/// One token bucket.
#[derive(Debug, Clone)]
pub struct TokenBucket {
    rate: Rate,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    /// A full bucket at `now`.
    #[must_use]
    pub fn new(rate: Rate, now: Instant) -> Self {
        Self {
            rate,
            tokens: f64::from(rate.burst),
            last: now,
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        let per_sec = f64::from(self.rate.per_minute) / 60.0;
        self.tokens = elapsed
            .mul_add(per_sec, self.tokens)
            .min(f64::from(self.rate.burst));
    }

    /// Takes one token if there is one.
    pub fn try_take(&mut self, now: Instant) -> bool {
        self.refill(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// True if the bucket has refilled completely by `now`.
    #[must_use]
    pub fn is_full(&self, now: Instant) -> bool {
        let mut probe = self.clone();
        probe.refill(now);
        probe.tokens >= f64::from(self.rate.burst)
    }
}

/// Why a source was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Too many new connections recently.
    ConnectionRate,
    /// Too many connections open at once.
    Concurrent,
    /// Too many requests recently.
    RequestRate,
    /// Too many distinct sources tracked at once.
    TooManySources,
}

#[derive(Debug)]
struct Source {
    open: u32,
    connections: TokenBucket,
    requests: TokenBucket,
    last_seen: Instant,
}

/// The source a limit is kept for: an IPv4 address or an IPv6 /64 network.
///
/// One IPv6 subscriber usually holds a whole /64, so keying
/// on full addresses would let one machine dodge every per-IP limit and fill
/// the source table.
#[must_use]
pub fn source_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let bits = u128::from(v6) & !((1_u128 << 64) - 1);
            IpAddr::V6(std::net::Ipv6Addr::from(bits))
        }
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// Per-IP limits on connections and requests, kept per [`source_key`].
#[derive(Debug)]
pub struct IpLimiter {
    connection_rate: Rate,
    request_rate: Rate,
    max_open_per_ip: u32,
    max_sources: usize,
    sources: HashMap<IpAddr, Source>,
}

/// How long an idle source with full buckets is kept before it is forgotten.
const FORGET_AFTER: Duration = Duration::from_secs(120);

impl IpLimiter {
    /// A limiter with the given rates and caps.
    #[must_use]
    pub fn new(
        connection_rate: Rate,
        request_rate: Rate,
        max_open_per_ip: u32,
        max_sources: usize,
    ) -> Self {
        Self {
            connection_rate,
            request_rate,
            max_open_per_ip,
            max_sources,
            sources: HashMap::new(),
        }
    }

    /// Records a new connection from `ip`, or refuses it. A connection that is
    /// let in must later be released with [`IpLimiter::close`].
    ///
    /// # Errors
    /// The [`Refusal`] if `ip` is over a limit.
    pub fn open(&mut self, ip: IpAddr, now: Instant) -> Result<(), Refusal> {
        let ip = source_key(ip);
        if !self.sources.contains_key(&ip) && self.sources.len() >= self.max_sources {
            self.prune(now);
            if self.sources.len() >= self.max_sources {
                return Err(Refusal::TooManySources);
            }
        }
        let (connection_rate, request_rate) = (self.connection_rate, self.request_rate);
        let source = self.sources.entry(ip).or_insert_with(|| Source {
            open: 0,
            connections: TokenBucket::new(connection_rate, now),
            requests: TokenBucket::new(request_rate, now),
            last_seen: now,
        });
        source.last_seen = now;
        if source.open >= self.max_open_per_ip {
            return Err(Refusal::Concurrent);
        }
        if !source.connections.try_take(now) {
            return Err(Refusal::ConnectionRate);
        }
        source.open += 1;
        Ok(())
    }

    /// Releases a connection let in by [`IpLimiter::open`].
    pub fn close(&mut self, ip: IpAddr, now: Instant) {
        let ip = source_key(ip);
        if let Some(source) = self.sources.get_mut(&ip) {
            source.open = source.open.saturating_sub(1);
            source.last_seen = now;
        }
    }

    /// Counts one request from `ip`.
    ///
    /// # Errors
    /// [`Refusal::RequestRate`] if `ip` has sent too many requests.
    pub fn request(&mut self, ip: IpAddr, now: Instant) -> Result<(), Refusal> {
        let ip = source_key(ip);
        let source = self.sources.get_mut(&ip).ok_or(Refusal::RequestRate)?;
        source.last_seen = now;
        if source.requests.try_take(now) {
            Ok(())
        } else {
            Err(Refusal::RequestRate)
        }
    }

    /// Forgets sources with nothing open, full buckets and no recent activity.
    pub fn prune(&mut self, now: Instant) {
        self.sources.retain(|_, s| {
            s.open > 0
                || now.saturating_duration_since(s.last_seen) < FORGET_AFTER
                || !s.connections.is_full(now)
                || !s.requests.is_full(now)
        });
    }

    /// Number of sources tracked now.
    #[must_use]
    pub fn tracked(&self) -> usize {
        self.sources.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 9));
    const OTHER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 3));

    fn rate(burst: u32, per_minute: u32) -> Rate {
        Rate { burst, per_minute }
    }

    #[test]
    fn test_ipv6_sources_are_kept_per_64() {
        let mut limiter = IpLimiter::new(rate(100, 60), rate(100, 60), 2, 100);
        let now = Instant::now();
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert!(limiter.open(a, now).is_ok());
        assert!(limiter.open(b, now).is_ok());
        assert_eq!(limiter.open(a, now), Err(Refusal::Concurrent));
        assert!(limiter.open(c, now).is_ok());
        assert_eq!(limiter.tracked(), 2);
        limiter.close(b, now);
        assert!(limiter.open(a, now).is_ok());
        let mapped: IpAddr = "::ffff:203.0.113.9".parse().unwrap();
        assert_eq!(source_key(mapped), IP);
    }

    #[test]
    fn test_bucket_allows_burst_then_refills() {
        let t0 = Instant::now();
        let mut bucket = TokenBucket::new(rate(3, 60), t0);
        assert!(bucket.try_take(t0));
        assert!(bucket.try_take(t0));
        assert!(bucket.try_take(t0));
        assert!(!bucket.try_take(t0));
        assert!(!bucket.try_take(t0 + Duration::from_millis(500)));
        assert!(bucket.try_take(t0 + Duration::from_millis(1100)));
        assert!(!bucket.is_full(t0 + Duration::from_secs(2)));
        assert!(bucket.is_full(t0 + Duration::from_secs(10)));
    }

    #[test]
    fn test_connection_rate_is_per_ip() {
        let t0 = Instant::now();
        let mut limiter = IpLimiter::new(rate(2, 6), rate(10, 60), 100, 100);
        assert!(limiter.open(IP, t0).is_ok());
        assert!(limiter.open(IP, t0).is_ok());
        assert_eq!(limiter.open(IP, t0), Err(Refusal::ConnectionRate));
        assert!(limiter.open(OTHER, t0).is_ok());
        assert!(limiter.open(IP, t0 + Duration::from_secs(11)).is_ok());
    }

    #[test]
    fn test_concurrent_connections_are_capped_and_released() {
        let t0 = Instant::now();
        let mut limiter = IpLimiter::new(rate(100, 600), rate(10, 60), 2, 100);
        limiter.open(IP, t0).unwrap();
        limiter.open(IP, t0).unwrap();
        assert_eq!(limiter.open(IP, t0), Err(Refusal::Concurrent));
        limiter.close(IP, t0);
        assert!(limiter.open(IP, t0).is_ok());
    }

    #[test]
    fn test_request_rate_is_limited() {
        let t0 = Instant::now();
        let mut limiter = IpLimiter::new(rate(10, 60), rate(2, 60), 10, 100);
        limiter.open(IP, t0).unwrap();
        assert!(limiter.request(IP, t0).is_ok());
        assert!(limiter.request(IP, t0).is_ok());
        assert_eq!(limiter.request(IP, t0), Err(Refusal::RequestRate));
        assert!(limiter.request(IP, t0 + Duration::from_secs(1)).is_ok());
        assert_eq!(limiter.request(OTHER, t0), Err(Refusal::RequestRate));
    }

    #[test]
    fn test_source_table_is_bounded_and_pruned() {
        let t0 = Instant::now();
        let mut limiter = IpLimiter::new(rate(5, 60), rate(5, 60), 10, 1);
        limiter.open(IP, t0).unwrap();
        assert_eq!(limiter.open(OTHER, t0), Err(Refusal::TooManySources));
        limiter.close(IP, t0);
        let later = t0 + FORGET_AFTER + Duration::from_secs(1);
        assert!(limiter.open(OTHER, later).is_ok());
        assert_eq!(limiter.tracked(), 1);
    }
}
