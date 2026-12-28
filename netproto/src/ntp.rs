//! The time from a server on the network (NTP, RFC 5905, asked as a simple client does, RFC 4330): the question, what a
//! server answers, which of several answers counts, and when to ask again.
//!
//! The answers come from the network and nothing in them is signed. What can be checked is: the answer repeats the 64
//! random bits of the question, so only who saw the question can answer it, and a server that says it does not know
//! the time, or is too far from one that does, is not believed. Times are in milliseconds.
//!
//! The question carries nothing of the machine: the field where the client's own time goes holds the random bits.

pub const PORT: u16 = 123;
pub const PACKET: usize = 48;
/// The random part of a question, which its answer repeats.
pub type Nonce = [u8; 8];

/// Seconds from 1900, where NTP counts from, to 1970.
const TO_1970: u64 = 2_208_988_800;
/// The clock of a server is not used when it may be further from the right time than this (RFC 5905, MAXDIST).
pub const DISTANCE_MAX_MS: u64 = 1_500;
/// The client uptime clock is quantized to 10 ms; allow one tick of rounding.
const TICK_SLOP_MS: u64 = 10;
/// Two answers of one server agree when they are this much apart besides what each may be wrong by.
const AGREE_MS: u64 = 50;

/// A question to a server.
pub fn question(nonce: &Nonce) -> [u8; PACKET] {
    let mut p = [0u8; PACKET];
    p[0] = 4 << 3 | 3; // version 4, from a client
    p[40..].copy_from_slice(nonce);
    p
}

/// What an answer says: the time at which the machine's own count of milliseconds was 0, since 1970, and how far from
/// the right time that may be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sample { pub start_ms: u64, pub error_ms: u64 }

impl Sample {
    fn agrees(&self, o: &Sample) -> bool { self.start_ms.abs_diff(o.start_ms) <= self.error_ms.saturating_add(o.error_ms).saturating_add(AGREE_MS) }
}

/// Why an answer is not used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bad {
    /// Not an answer to this question, or no answer at all: wait for another.
    NotOurs,
    /// The server does not know the time.
    NoTime,
    /// The server is too far from one that knows the time.
    TooFar,
    /// The server asks to be asked less often.
    TooOften,
    /// The server does not serve this machine.
    Refused,
}

impl Bad {
    pub fn text(self) -> &'static str {
        match self {
            Bad::NotOurs => "it sent something else",
            Bad::NoTime => "it does not know the time",
            Bad::TooFar => "its time is not exact enough",
            Bad::TooOften => "it wants to be asked less often",
            Bad::Refused => "it does not serve this computer",
        }
    }
}

fn be32(p: &[u8], at: usize) -> u32 { p.get(at..at + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])) }

/// A time in a packet, in milliseconds since 1970; 0 for none. The seconds have 32 bits and start again in 2036: a
/// number from the lower half is one after that (RFC 4330 §3).
fn stamp(p: &[u8], at: usize) -> u64 {
    let (s, f) = (be32(p, at) as u64, be32(p, at + 4) as u64);
    if s == 0 && f == 0 { return 0; }
    let since_1900 = if s >> 31 == 0 { s + (1 << 32) } else { s };
    since_1900.saturating_sub(TO_1970) * 1000 + (f * 1000 >> 32)
}

/// A length of time in a packet: seconds with 16 bits after the point.
fn span(p: &[u8], at: usize) -> u64 { (be32(p, at) as u64 * 1000) >> 16 }

/// Reads what came back for the question with `nonce`, which left when the machine's count of milliseconds was `sent`
/// and was answered at `got`.
pub fn answer(p: &[u8], nonce: &Nonce, sent: u64, got: u64) -> Result<Sample, Bad> {
    if p.len() < PACKET || p[24..32] != nonce[..] || p[0] & 7 != 4 || !(1..=4).contains(&(p[0] >> 3 & 7)) || got < sent { return Err(Bad::NotOurs); }
    let (leap, stratum) = (p[0] >> 6, p[1]);
    if stratum == 0 {
        // Not a time but a word to the client ("kiss of death").
        return Err(match &p[12..16] { b"RATE" => Bad::TooOften, b"DENY" | b"RSTR" => Bad::Refused, _ => Bad::NoTime });
    }
    let (came, left) = (stamp(p, 32), stamp(p, 40));
    if leap == 3 || stratum > 15 || came == 0 || left < came { return Err(Bad::NoTime); }
    // Root delay is signed, unlike root dispersion. A negative delay can
    // result from measurement noise; never let it reduce uncertainty.
    let delay = ((be32(p, 4) as i32).max(0) as u64 * 1000) >> 16;
    let far = delay / 2 + span(p, 8);
    if far > DISTANCE_MAX_MS { return Err(Bad::TooFar); }
    // The way there and back, without the time the server had it. How long each way took is not known, so the answer
    // may be wrong by half of it, and by one step of either clock.
    let elapsed = got - sent;
    let service = left - came;
    if service > elapsed.saturating_add(TICK_SLOP_MS) { return Err(Bad::NoTime); }
    let way = elapsed.saturating_sub(service);
    let error_ms = way / 2 + far + 1;
    if error_ms > DISTANCE_MAX_MS { return Err(Bad::TooFar); }
    let (server, ours) = ((came + left) / 2, sent + (got - sent) / 2);
    let start_ms = server.checked_sub(ours).ok_or(Bad::NoTime)?;
    Ok(Sample { start_ms, error_ms })
}

/// Questions of one round.
pub const ASKED: usize = 4;
/// Of several answers of one server, the one that is likely nearest to the right time: the one that was quickest on its way.
/// None unless another one agrees with it.
pub fn best(v: &[Sample]) -> Option<Sample> {
    let b = v.iter().filter(|s| s.error_ms <= DISTANCE_MAX_MS).min_by_key(|s| s.error_ms)?;
    (v.iter().filter(|s| s.error_ms <= DISTANCE_MAX_MS && s.agrees(b)).count() >= 2).then_some(*b)
}

/// How long until the server is asked again.
pub struct Pace { every_ms: u64, failed: u32 }

const MINUTE: u64 = 60_000;
/// Between two rounds that worked: at first, for a clock that went wrong in between, and for one that keeps the time.
const FIRST_MS: u64 = 60 * MINUTE;
const LEAST_MS: u64 = 15 * MINUTE;
const MOST_MS: u64 = 4 * 60 * MINUTE;
/// The first wait after one that did not, doubled for each more up to `FIRST_MS`.
const RETRY_MS: u64 = 8_000;
/// After a server asked for fewer questions, and after one refused.
const TOO_OFTEN_MS: u64 = 4 * 60 * MINUTE;
const REFUSED_MS: u64 = 24 * 60 * MINUTE;

impl Pace {
    pub const fn new() -> Pace { Pace { every_ms: FIRST_MS, failed: 0 } }

    /// The time was found. The clock was `off_ms` from it, if it had been set by this server before: only then does that say
    /// how well it keeps the time. `any` is a random byte: many machines started together do not ask together.
    pub fn found(&mut self, off_ms: Option<u64>, any: u8) -> u64 {
        match off_ms {
            Some(250..) => self.every_ms = (self.every_ms / 2).max(LEAST_MS),
            Some(..50) => self.every_ms = (self.every_ms * 2).min(MOST_MS),
            _ => {}
        }
        self.failed = 0;
        spread(self.every_ms, any)
    }

    pub fn failed(&mut self, why: Option<Bad>, any: u8) -> u64 {
        let wait = match why {
            Some(Bad::TooOften) => TOO_OFTEN_MS,
            Some(Bad::Refused) => REFUSED_MS,
            _ => (RETRY_MS << self.failed.min(16)).min(FIRST_MS),
        };
        self.failed = self.failed.saturating_add(1);
        spread(wait, any)
    }
}

impl Default for Pace { fn default() -> Self { Pace::new() } }

/// `ms` and up to an eighth more.
fn spread(ms: u64, any: u8) -> u64 { ms + ms / 8 * any as u64 / 255 }

/// The name or address of a server and its port, from `time.example`, `time.example:1234`, `10.0.0.1` or `[fe80::1]:123`.
/// None for what cannot be one.
pub fn server(text: &str) -> Option<(&str, u16)> {
    let (host, port) = if let Some(r) = text.strip_prefix('[') {
        let (h, rest) = r.split_once(']')?;
        if !h.contains(':') { return None; }
        (h, match rest { "" => None, p => Some(p.strip_prefix(':')?) })
    } else {
        // More than one colon is an IPv6 address without a port.
        match text.split_once(':') { Some((_, p)) if p.contains(':') => (text, None), Some((h, p)) => (h, Some(p)), None => (text, None) }
    };
    let v6 = host.contains(':');
    let fits = !host.is_empty() && host.len() <= 253 && !host.starts_with(['-', '.'])
        && host.bytes().all(|b| if v6 { b.is_ascii_hexdigit() || b == b':' || b == b'.' } else { b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.') });
    let port = match port { None => PORT, Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => p.parse().ok().filter(|p| *p != 0)?, Some(_) => return None };
    fits.then_some((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const N: Nonce = *b"\x01\x02\x03\x04\x05\x06\x07\x08";
    /// 2026-12-25 12:00:00.
    const NOW: u64 = 1_798_200_000_000;

    fn put(p: &mut [u8], at: usize, unix_ms: u64) {
        let s = (unix_ms / 1000 + TO_1970) as u32;
        // Rounded up, as the reader rounds down.
        let f = (((unix_ms % 1000) << 32).div_ceil(1000)) as u32;
        p[at..at + 4].copy_from_slice(&s.to_be_bytes());
        p[at + 4..at + 8].copy_from_slice(&f.to_be_bytes());
    }
    fn reply(came: u64, left: u64) -> [u8; PACKET] {
        let mut p = [0u8; PACKET];
        p[0] = 4 << 3 | 4;
        p[1] = 2;
        p[24..32].copy_from_slice(&N);
        put(&mut p, 32, came);
        put(&mut p, 40, left);
        p
    }

    #[test]
    fn the_question_says_nothing_of_the_machine() {
        let q = question(&N);
        assert_eq!((q[0], &q[40..]), (0x23, &N[..]));
        assert!(q[1..40].iter().all(|b| *b == 0));
    }

    #[test]
    fn the_time_is_that_of_the_middle_of_the_way() {
        // Sent 5 s after the start, 40 ms there, 10 ms in the server, 60 ms back.
        let start = NOW - 5_000;
        let p = reply(start + 5_040, start + 5_050);
        let s = answer(&p, &N, 5_000, 5_110).unwrap();
        // Half the difference of the two ways is not seen, and the answer says that it may be so.
        assert_eq!(s, Sample { start_ms: start - 10, error_ms: 51 });
        // What the server says of itself counts as well.
        let mut far = p;
        far[4..8].copy_from_slice(&(65_536u32 / 5).to_be_bytes());
        far[8..12].copy_from_slice(&(65_536u32 / 10).to_be_bytes());
        assert_eq!(answer(&far, &N, 5_000, 5_110).unwrap().error_ms, 51 + 99 + 99);
        far[8..12].copy_from_slice(&(2 * 65_536u32).to_be_bytes());
        assert_eq!(answer(&far, &N, 5_000, 5_110), Err(Bad::TooFar));
    }

    #[test]
    fn impossible_service_time_and_total_distance_are_rejected() {
        assert_eq!(answer(&reply(NOW, NOW + 10_000), &N, 10, 20), Err(Bad::NoTime));
        assert!(answer(&reply(NOW, NOW + 5), &N, 10, 10).is_ok());
        let mut p = reply(NOW, NOW);
        p[4..8].copy_from_slice(&(-65536i32).to_be_bytes());
        assert_eq!(answer(&p, &N, 10, 20).unwrap().error_ms, 6);
        p[8..12].copy_from_slice(&65536u32.to_be_bytes());
        assert_eq!(answer(&p, &N, 10, 1210), Err(Bad::TooFar));
        assert_eq!(best(&[Sample { start_ms: 1, error_ms: u64::MAX }; 2]), None);
    }

    #[test]
    fn times_after_2036_are_read() {
        // 2040-01-01.
        let then = 2_208_988_800_000u64;
        let s = answer(&reply(then, then), &N, 0, 0).unwrap();
        assert_eq!(s.start_ms, then);
        // The last second of the first count, and the first of the next.
        let turn = ((1u64 << 32) - TO_1970) * 1000;
        for t in [turn - 1000, turn, turn + 1] {
            let s = answer(&reply(t, t), &N, 0, 0).map(|s| s.start_ms);
            // All bits 0 is no time at all.
            assert_eq!(s, if t == turn { Err(Bad::NoTime) } else { Ok(t) });
        }
    }

    #[test]
    fn answers_that_are_none() {
        let good = reply(NOW, NOW);
        assert!(answer(&good, &N, 10, 20).is_ok());
        assert_eq!(answer(&good, b"\x01\x02\x03\x04\x05\x06\x07\x09", 10, 20), Err(Bad::NotOurs));
        assert_eq!(answer(&good[..47], &N, 10, 20), Err(Bad::NotOurs));
        assert_eq!(answer(&question(&N), &N, 10, 20), Err(Bad::NotOurs));
        let with = |at: usize, v: &[u8]| { let mut p = good; p[at..at + v.len()].copy_from_slice(v); answer(&p, &N, 10, 20) };
        assert_eq!(with(0, &[3 << 6 | 4 << 3 | 4]), Err(Bad::NoTime), "it was never set");
        assert_eq!(with(1, &[16]), Err(Bad::NoTime));
        assert_eq!(with(32, &[0; 8]), Err(Bad::NoTime));
        assert_eq!(with(40, &[0; 8]), Err(Bad::NoTime), "it left before it came");
        for (word, bad) in [(b"RATE", Bad::TooOften), (b"DENY", Bad::Refused), (b"RSTR", Bad::Refused), (b"INIT", Bad::NoTime)] {
            let mut p = good;
            p[1] = 0;
            p[12..16].copy_from_slice(word);
            assert_eq!(answer(&p, &N, 10, 20), Err(bad));
            // Only the server that was asked can say so.
            p[24] ^= 1;
            assert_eq!(answer(&p, &N, 10, 20), Err(Bad::NotOurs));
        }
        // Before the machine's own start.
        assert_eq!(answer(&reply(1000, 1000), &N, 5_000, 5_010), Err(Bad::NoTime));
    }

    #[test]
    fn the_quickest_answer_counts_if_another_agrees() {
        let s = |start_ms, error_ms| Sample { start_ms, error_ms };
        assert_eq!(best(&[]), None);
        assert_eq!(best(&[s(1000, 5)]), None);
        assert_eq!(best(&[s(1000, 90), s(1060, 5), s(1030, 40)]), Some(s(1060, 5)));
        assert_eq!(best(&[s(1000, 5), s(9000, 5)]), None);
        assert_eq!(best(&[s(1000, 5), s(9000, 4), s(1010, 5)]), None, "the quickest one stands alone");
    }

    #[test]
    fn a_server_is_asked_rarely() {
        let mut p = Pace::new();
        let waits: Vec<u64> = (0..12).map(|_| p.failed(None, 0) / 1000).collect();
        assert_eq!(waits, [8, 16, 32, 64, 128, 256, 512, 1024, 2048, 3600, 3600, 3600]);
        // The first time nothing is known of how the clock runs.
        assert_eq!(p.found(None, 0), 60 * MINUTE);
        assert_eq!([p.found(Some(10), 0), p.found(Some(49), 0), p.found(Some(0), 0)], [120 * MINUTE, 240 * MINUTE, 240 * MINUTE]);
        assert_eq!([p.found(Some(100), 0), p.found(Some(900), 0)], [240 * MINUTE, 120 * MINUTE]);
        for _ in 0..9 { p.found(Some(u64::MAX), 0); }
        assert_eq!(p.found(Some(900), 255), 15 * MINUTE + 15 * MINUTE / 8);
        assert_eq!(p.failed(Some(Bad::TooOften), 0), 240 * MINUTE);
        assert_eq!(p.failed(Some(Bad::Refused), 0), 24 * 60 * MINUTE);
    }

    #[test]
    fn names_of_servers() {
        for (t, want) in [("time.example", Some(("time.example", 123))), ("time.example:1123", Some(("time.example", 1123))), ("10.0.2.2:9", Some(("10.0.2.2", 9))),
            ("fe80::1", Some(("fe80::1", 123))), ("[fe80::1]", Some(("fe80::1", 123))), ("[fe80::1]:77", Some(("fe80::1", 77))),
            ("", None), (":123", None), ("a:", None), ("a:0", None), ("a:70000", None), ("a:+5", None), ("a b", None), ("-a", None), (".a", None), ("[a]:1", None), ("[fe80::1]1", None), ("a/b", None), ("\u{e9}.fr", None), ("[::1", None)] {
            assert_eq!(server(t), want, "{t:?}");
        }
    }
}
