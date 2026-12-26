//! A decimal number of 30 digits and an exponent. Every result is the exact one, rounded to 30 digits (half to even).
use crate::Why;
use alloc::string::String;

const DIGITS: u32 = 30;
const TOP: u128 = 10u128.pow(DIGITS);
/// No number is larger than 10 to this, or smaller but 0.
const MOST: i32 = 9999;

/// (-1)^neg * digits * 10^exp. `digits` is below 10^30 and does not end with a 0; 0 has exp 0 and no sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decimal { neg: bool, digits: u128, exp: i32 }

/// 256 bits: a product of two numbers of 30 digits, or one with 31 zeros behind it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Wide { hi: u128, lo: u128 }

impl Wide {
    fn of(lo: u128) -> Wide { Wide { hi: 0, lo } }
    fn product(a: u128, b: u128) -> Wide {
        const LOW: u128 = u64::MAX as u128;
        let (a1, a0, b1, b0) = (a >> 64, a & LOW, b >> 64, b & LOW);
        let (low, mid1, mid2) = (a0 * b0, a1 * b0, a0 * b1);
        let mid = (low >> 64) + (mid1 & LOW) + (mid2 & LOW);
        Wide { hi: a1 * b1 + (mid1 >> 64) + (mid2 >> 64) + (mid >> 64), lo: mid << 64 | low & LOW }
    }
    fn plus(self, o: Wide) -> Wide { let (lo, c) = self.lo.overflowing_add(o.lo); Wide { hi: self.hi + o.hi + c as u128, lo } }
    fn minus(self, o: Wide) -> Wide { let (lo, c) = self.lo.overflowing_sub(o.lo); Wide { hi: self.hi - o.hi - c as u128, lo } }
    fn twice(self, bit: u128) -> Wide { Wide { hi: self.hi << 1 | self.lo >> 127, lo: self.lo << 1 | bit } }
    fn bit(self, i: u32) -> u128 { if i >= 128 { self.hi >> (i - 128) & 1 } else { self.lo >> i & 1 } }
    /// Quotient and remainder, `by` below 2^127.
    fn by(self, by: u128) -> (Wide, u128) {
        if self.hi == 0 { return (Wide::of(self.lo / by), self.lo % by); }
        let (mut q, mut r) = (Wide::of(0), 0u128);
        for i in (0..256).rev() {
            r = r << 1 | self.bit(i);
            let fits = r >= by;
            if fits { r -= by; }
            q = q.twice(fits as u128);
        }
        (q, r)
    }
    /// The whole part of the root, and whether that is the exact one.
    fn root(self) -> (u128, bool) {
        let (mut root, mut rest) = (Wide::of(0), Wide::of(0));
        for i in (0..128).rev() {
            rest = rest.twice(self.bit(2 * i + 1)).twice(self.bit(2 * i));
            let next = root.twice(0).twice(1);
            root = root.twice(0);
            if rest >= next { rest = rest.minus(next); root.lo |= 1; }
        }
        (root.lo, rest == Wide::of(0))
    }
}

impl Decimal {
    pub const ZERO: Decimal = Decimal { neg: false, digits: 0, exp: 0 };
    pub const PI: Decimal = Decimal { neg: false, digits: 314_159_265_358_979_323_846_264_338_328, exp: -29 };
    pub const HUNDREDTH: Decimal = Decimal { neg: false, digits: 1, exp: -2 };

    pub fn whole(n: u32) -> Decimal { Decimal::rounded(false, Wide::of(n as u128), 0).unwrap_or(Decimal::ZERO) }
    pub fn is_zero(&self) -> bool { self.digits == 0 }
    pub fn is_negative(&self) -> bool { self.neg }
    pub fn negated(self) -> Decimal { Decimal { neg: !self.neg && self.digits != 0, ..self } }

    /// The nearest number of 30 digits.
    fn rounded(neg: bool, mut n: Wide, mut exp: i32) -> Result<Decimal, Why> {
        let mut over = false;
        while n.hi != 0 || n.lo >= TOP * 10 {
            // (Digits below the last two only say whether it is more than a half.)
            let (q, r) = n.by(10);
            over |= r != 0;
            (n, exp) = (q, exp + 1);
        }
        let mut d = n.lo;
        if d >= TOP {
            let last = d % 10;
            d /= 10;
            exp += 1;
            if last > 5 || last == 5 && (over || d % 2 == 1) { d += 1; }
        } else if over { return Err(Why::TooLarge); }
        if d == 0 { return Ok(Decimal::ZERO); }
        while d % 10 == 0 { d /= 10; exp += 1; }
        let size = exp + d.ilog10() as i32;
        if size > MOST { return Err(Why::TooLarge); }
        if size < -MOST { return Ok(Decimal::ZERO); }
        Ok(Decimal { neg, digits: d, exp })
    }

    pub fn plus(self, o: Decimal) -> Result<Decimal, Why> {
        if self.is_zero() { return Ok(o); }
        if o.is_zero() { return Ok(self); }
        let (a, b) = if self.exp >= o.exp { (self, o) } else { (o, self) };
        let by = (a.exp - b.exp) as u32;
        // Beyond this the smaller one is less than half of the larger one's last digit: only which side it is on counts.
        let (x, y, exp) = if by <= DIGITS + 2 { (Wide::product(a.digits, 10u128.pow(by.min(38))), Wide::of(b.digits), b.exp) }
            else { (Wide::product(a.digits, 10u128.pow(DIGITS + 2)), Wide::of(1), a.exp - (DIGITS + 2) as i32) };
        if a.neg == b.neg { Decimal::rounded(a.neg, x.plus(y), exp) }
        else if x >= y { Decimal::rounded(a.neg, x.minus(y), exp) }
        else { Decimal::rounded(b.neg, y.minus(x), exp) }
    }
    pub fn minus(self, o: Decimal) -> Result<Decimal, Why> { self.plus(o.negated()) }
    pub fn times(self, o: Decimal) -> Result<Decimal, Why> { Decimal::rounded(self.neg != o.neg, Wide::product(self.digits, o.digits), self.exp + o.exp) }
    pub fn over(self, o: Decimal) -> Result<Decimal, Why> {
        if o.is_zero() { return Err(Why::ByZero); }
        if self.is_zero() { return Ok(self); }
        // The first with 30 digits, and as many more that the quotient has at least 31; one more says that something was left.
        let (up, more) = (DIGITS - 1 - self.digits.ilog10(), 2 + o.digits.ilog10());
        let (q, r) = Wide::product(self.digits * 10u128.pow(up), 10u128.pow(more)).by(o.digits);
        let up = up + more;
        Decimal::rounded(self.neg != o.neg, Wide::product(q.lo, 10).plus(Wide::of((r != 0) as u128)), self.exp - o.exp - up as i32 - 1)
    }
    pub fn root(self) -> Result<Decimal, Why> {
        if self.neg { return Err(Why::RootOfNegative); }
        if self.is_zero() { return Ok(self); }
        // An even exponent, and 61 or 62 digits: the root has 31.
        let mut up = 2 * DIGITS - self.digits.ilog10();
        if (self.exp - up as i32) % 2 != 0 { up += 1; }
        let half = up / 2;
        let n = Wide::product(self.digits, 10u128.pow(half));
        let (hi, lo) = (Wide::product(n.lo, 10u128.pow(up - half)), n.hi * 10u128.pow(up - half));
        let (r, exact) = Wide { hi: hi.hi + lo, lo: hi.lo }.root();
        Decimal::rounded(false, Wide::product(r, 10).plus(Wide::of(!exact as u128)), (self.exp - up as i32) / 2 - 1)
    }
    /// To a whole power.
    pub fn power(self, n: Decimal) -> Result<Decimal, Why> {
        let e = n.small().ok_or(Why::OnlyWholePowers)?;
        if self.is_zero() { return match e { 0 => Ok(Decimal::whole(1)), 1.. => Ok(self), _ => Err(Why::ByZero) }; }
        let (mut out, mut base, mut left) = (Decimal::whole(1), self, e.unsigned_abs());
        while left > 0 {
            if left & 1 == 1 { out = out.times(base)?; }
            left >>= 1;
            if left > 0 { base = base.times(base)?; }
        }
        if e < 0 { Decimal::whole(1).over(out) } else { Ok(out) }
    }
    /// As a whole number of at most four digits, if it is one.
    fn small(&self) -> Option<i32> {
        if self.exp < 0 || self.exp > 3 || self.digits > 9999 { return None; }
        let n = self.digits as i32 * 10i32.pow(self.exp as u32);
        (n <= 9999).then_some(if self.neg { -n } else { n })
    }

    /// Reads digits with at most one point (or comma). `None` if it is anything else.
    pub fn parse(text: &str) -> Option<Result<Decimal, Why>> {
        let (mut d, mut exp, mut point, mut any, mut n) = (0u128, 0i32, false, false, 0u32);
        for c in text.chars() {
            match c {
                '0'..='9' => {
                    any = true;
                    // More digits than are kept count for the size alone.
                    if n < 37 {
                        d = d * 10 + (c as u128 - 48);
                        n += (d > 0) as u32;
                        exp -= point as i32;
                    } else if !point {
                        exp += 1;
                    }
                }
                '.' | ',' if !point => point = true,
                _ => return None,
            }
        }
        any.then(|| Decimal::rounded(false, Wide::of(d), exp))
    }

    /// The number as it is written, with at most `most` digits (then the last is rounded).
    pub fn text(&self, most: u32) -> String {
        let mut n = *self;
        let len = |d: u128| if d == 0 { 1 } else { d.ilog10() + 1 };
        if len(n.digits) > most {
            let cut = len(n.digits) - most;
            let unit = 10u128.pow(cut);
            let (q, r) = (n.digits / unit, n.digits % unit);
            n.digits = if r * 2 > unit || r * 2 == unit && q % 2 == 1 { q + 1 } else { q };
            n.exp += cut as i32;
            while n.digits % 10 == 0 { n.digits /= 10; n.exp += 1; }
        }
        let d = alloc::format!("{}", n.digits);
        let point = d.len() as i32 + n.exp;
        let mut t = String::new();
        if n.neg { t.push('-'); }
        if point > most as i32 || point < -8 {
            t.push_str(&d[..1]);
            if d.len() > 1 { t.push('.'); t.push_str(&d[1..]); }
            t.push_str(&alloc::format!("e{}", point - 1));
        } else if point <= 0 {
            t.push_str("0.");
            for _ in point..0 { t.push('0'); }
            t.push_str(&d);
        } else if point as usize >= d.len() {
            t.push_str(&d);
            for _ in d.len()..point as usize { t.push('0'); }
        } else {
            t.push_str(&d[..point as usize]);
            t.push('.');
            t.push_str(&d[point as usize..]);
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(t: &str) -> Decimal {
        let (neg, t) = t.strip_prefix('-').map_or((false, t), |t| (true, t));
        let n = Decimal::parse(t).unwrap().unwrap();
        if neg { n.negated() } else { n }
    }
    fn t(n: Result<Decimal, Why>) -> String { n.unwrap().text(30) }

    #[test]
    fn what_is_exact_stays_exact() {
        assert_eq!(d("0.1").plus(d("0.2")), Ok(d("0.3")));
        assert_eq!(d("1").minus(d("0.9")), Ok(d("0.1")));
        assert_eq!(t(d("123456789012345678").times(d("987654321"))), "121932631124828531222374638");
        assert_eq!(d("1").over(d("8")), Ok(d("0.125")));
        assert_eq!(d("5").minus(d("5")), Ok(Decimal::ZERO));
        assert_eq!(d("-5").plus(d("3")), Ok(d("-2")));
        assert_eq!(d("2").power(d("64")).map(|n| n.text(30)), Ok("18446744073709551616".into()));
        assert_eq!(d("2").power(d("-2")), Ok(d("0.25")));
    }

    #[test]
    fn thirty_digits_rounded() {
        assert_eq!(t(d("1").over(d("3"))), "0.333333333333333333333333333333");
        assert_eq!(t(d("2").over(d("3"))), "0.666666666666666666666666666667");
        assert_eq!(d("1").over(d("3")).unwrap().times(d("3")).unwrap().text(20), "1");
        assert_eq!(t(d("2").root()), "1.41421356237309504880168872421");
        assert_eq!(t(d("0.0009").root()), "0.03");
        assert_eq!(t(d("1522756").root()), "1234");
        assert_eq!(d("123456789.123456789").text(12), "123456789.123");
        assert_eq!(d("999999.99999").text(8), "1000000");
        // Far apart: the small one does not count, but which side it is on does.
        let big = d("10").power(d("40")).unwrap();
        assert_eq!(big.plus(d("1")), Ok(big));
        assert_eq!(big.minus(d("1")), Ok(big));
        assert_eq!(big.minus(big), Ok(Decimal::ZERO));
        // Half goes to the even one, and more than a half goes up.
        assert_eq!(t(Decimal::parse("1000000000000000000000000000005").unwrap()), "1000000000000000000000000000000".to_string().replacen("1000000000000000000000000000000", "1e30", 1));
        assert_eq!(d("1000000000000000000000000000015"), d("1000000000000000000000000000020"));
        assert_eq!(d("1000000000000000000000000000005.1"), d("1000000000000000000000000000010"));
    }

    #[test]
    fn against_integers() {
        // A small linear generator: sums, products and quotients that fit in 128 bits have the same digits.
        let mut x = 0x2545F4914F6CDD1Du64;
        let mut next = || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x };
        let of = |n: i128| { let v = Decimal::rounded(false, Wide::of(n.unsigned_abs()), 0).unwrap(); if n < 0 { v.negated() } else { v } };
        for _ in 0..20_000 {
            let (a, b) = ((next() >> (next() % 50)) as i64 as i128 / 4, (next() >> (next() % 50)) as i64 as i128 / 1024);
            assert_eq!(of(a).plus(of(b)), Ok(of(a + b)));
            assert_eq!(of(a).minus(of(b)), Ok(of(a - b)));
            if let Some(p) = a.checked_mul(b).filter(|p| p.unsigned_abs() < TOP) {
                assert_eq!(of(a).times(of(b)), Ok(of(p)));
                if b != 0 { assert_eq!(of(p).over(of(b)), Ok(of(a))); }
            }
            let r = (a.unsigned_abs() >> 20) as i128;
            assert_eq!(of(r * r).root(), Ok(of(r)));
            // The quotient times the divisor is the number again, but for the last digits.
            if b != 0 && a != 0 { assert_eq!(of(a).over(of(b)).unwrap().times(of(b)).unwrap().text(26), of(a).text(26)); }
        }
    }

    #[test]
    fn the_ends() {
        assert_eq!(d("1").over(d("0")), Err(Why::ByZero));
        assert_eq!(d("-4").root(), Err(Why::RootOfNegative));
        assert_eq!(d("0").power(d("0")), Ok(d("1")));
        assert_eq!(d("0").power(d("-1")), Err(Why::ByZero));
        assert_eq!(d("2").power(d("0.5")), Err(Why::OnlyWholePowers));
        assert_eq!(d("10").power(d("9999")).unwrap().text(20), "1e9999");
        assert_eq!(d("11").power(d("9999")), Err(Why::TooLarge));
        assert_eq!(d("0.1").power(d("9999")).unwrap().text(20), "1e-9999");
        assert_eq!(d("0.01").power(d("9999")), Ok(Decimal::ZERO));
        assert_eq!((d("0").negated(), d("0.000").text(9)), (Decimal::ZERO, "0".to_string()));
        assert_eq!((d("0.00000001").text(20), d("0.000000000123").text(20)), ("0.00000001".to_string(), "1.23e-10".to_string()));
        assert_eq!((d("1200").text(20), d("1200").text(3)), ("1200".to_string(), "1.2e3".to_string()));
        for bad in ["", ".", "1.2.3", "x", "-1", "1e5"] { assert_eq!(Decimal::parse(bad), None, "{bad}"); }
        assert_eq!((d(".5"), d("5."), d("1,5")), (d("0.5"), d("5"), d("1.5")));
        // Very long numbers keep their size.
        let long: String = "9".repeat(60);
        assert_eq!(d(&long).text(20), "1e60");
        assert_eq!(d(&format!("0.{}7", "0".repeat(50))).text(20), "7e-51");
    }
}
