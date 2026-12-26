//! Reading what was typed: numbers, `+ - × ÷ ^ %`, brackets, roots, `π` and `ans`.
use crate::Decimal;
use alloc::string::String;

/// Why there is no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why { Empty, Unfinished, Unknown(char), TooDeep, ByZero, RootOfNegative, OnlyWholePowers, TooLarge }

impl Why {
    pub fn text(&self) -> String {
        String::from(match self {
            Why::Empty => "",
            Why::Unfinished => "Something is missing",
            Why::Unknown(c) => return alloc::format!("Cannot read \u{201C}{}\u{201D} here", c),
            Why::TooDeep => "Too many brackets",
            Why::ByZero => "Division by zero",
            Why::RootOfNegative => "There is no root of a negative number",
            Why::OnlyWholePowers => "Only whole powers up to 9999",
            Why::TooLarge => "Too large",
        })
    }
}

/// How deep brackets, roots and signs may stand in each other.
const DEEPEST: u32 = 60;

struct Reader<'a> { text: &'a str, ans: Decimal, deep: u32 }

/// What the text comes to. `ans` is the last result. Brackets that are not closed at the end are closed there.
pub fn evaluate(text: &str, ans: Decimal) -> Result<Decimal, Why> {
    let mut r = Reader { text, ans, deep: 0 };
    if r.peek().is_none() { return Err(Why::Empty); }
    let v = r.sum()?;
    match r.peek() { None => Ok(v), Some(c) => Err(Why::Unknown(c)) }
}

/// Whether what is typed goes on from the last result.
pub fn starts_with_operator(text: &str) -> bool { matches!(text.trim_start().chars().next(), Some('+' | '-' | '\u{2212}' | '*' | '\u{D7}' | '/' | '\u{F7}' | '^' | '%')) }

/// The text with the signs a person would write, and as it was read: a comma is a point.
pub fn pretty(text: &str) -> String {
    text.trim().chars().map(|c| match c { '*' => '\u{D7}', '/' => '\u{F7}', '-' => '\u{2212}', ',' => '.', c => c }).collect()
}

impl Reader<'_> {
    fn peek(&mut self) -> Option<char> { self.text = self.text.trim_start(); self.text.chars().next() }
    fn skip(&mut self, c: char) { self.text = &self.text[c.len_utf8()..]; }
    fn word(&mut self, w: &str) -> bool {
        let ok = self.text.get(..w.len()).is_some_and(|t| t.eq_ignore_ascii_case(w));
        if ok { self.text = &self.text[w.len()..]; }
        ok
    }

    /// `a + b%` takes b hundredths of a.
    fn sum(&mut self) -> Result<Decimal, Why> {
        self.deep += 1;
        if self.deep > DEEPEST { return Err(Why::TooDeep); }
        let mut v = self.product()?.0;
        while let Some(c @ ('+' | '-' | '\u{2212}')) = self.peek() {
            self.skip(c);
            let (mut by, part) = self.product()?;
            if part { by = v.times(by)?; }
            v = if c == '+' { v.plus(by)? } else { v.minus(by)? };
        }
        self.deep -= 1;
        Ok(v)
    }
    /// The value, and whether it is only a percentage.
    fn product(&mut self) -> Result<(Decimal, bool), Why> {
        let (mut v, mut part) = self.signed()?;
        loop {
            match self.peek() {
                Some(c @ ('*' | '\u{D7}' | '\u{B7}')) => { self.skip(c); v = v.times(self.signed()?.0)?; }
                Some(c @ ('/' | '\u{F7}' | ':')) => { self.skip(c); v = v.over(self.signed()?.0)?; }
                // 2π, 2(3+4), 3√2, but not 2 3.
                Some('(' | '\u{221A}' | '\u{3C0}' | 'a'..='z' | 'A'..='Z') => v = v.times(self.power()?.0)?,
                _ => return Ok((v, part)),
            }
            part = false;
        }
    }
    fn signed(&mut self) -> Result<(Decimal, bool), Why> {
        let mut neg = false;
        while let Some(c @ ('+' | '-' | '\u{2212}')) = self.peek() { self.skip(c); neg ^= c != '+'; }
        let (v, part) = self.power()?;
        Ok((if neg { v.negated() } else { v }, part))
    }
    /// -2^2 is -4, and 2^3^2 is 2^9.
    fn power(&mut self) -> Result<(Decimal, bool), Why> {
        let mut v = self.atom()?;
        let mut part = false;
        while let Some(c @ ('%' | '\u{B2}')) = self.peek() {
            self.skip(c);
            v = if c == '%' { part = true; v.times(Decimal::HUNDREDTH)? } else { v.times(v)? };
        }
        if self.peek() == Some('^') {
            self.skip('^');
            self.deep += 1;
            if self.deep > DEEPEST { return Err(Why::TooDeep); }
            v = v.power(self.signed()?.0)?;
            self.deep -= 1;
            part = false;
        }
        Ok((v, part))
    }
    fn atom(&mut self) -> Result<Decimal, Why> {
        let Some(c) = self.peek() else { return Err(Why::Unfinished) };
        match c {
            '(' => {
                self.skip(c);
                let v = self.sum()?;
                match self.peek() { Some(')') => self.skip(')'), None => {} Some(c) => return Err(Why::Unknown(c)) }
                Ok(v)
            }
            '\u{221A}' => { self.skip(c); self.root() }
            '\u{3C0}' => { self.skip(c); Ok(Decimal::PI) }
            '0'..='9' | '.' | ',' => self.number(),
            _ if self.word("ans") => Ok(self.ans),
            _ if self.word("sqrt") => { self.peek(); self.root() }
            _ if self.word("pi") => Ok(Decimal::PI),
            c => Err(Why::Unknown(c)),
        }
    }
    fn root(&mut self) -> Result<Decimal, Why> {
        self.deep += 1;
        if self.deep > DEEPEST { return Err(Why::TooDeep); }
        let v = self.atom()?.root();
        self.deep -= 1;
        v
    }
    /// Digits, in groups or not (`1 234.5`), and `e` with a whole number behind it.
    fn number(&mut self) -> Result<Decimal, Why> {
        let mut digits = String::new();
        let mut t = self.text;
        loop {
            match t.chars().next() {
                Some(c @ ('0'..='9' | '.' | ',')) => { digits.push(c); t = &t[1..]; }
                // A group of three.
                Some(' ' | '\u{A0}' | '\u{2009}' | '\u{202F}') if t.trim_start().bytes().take_while(u8::is_ascii_digit).count() == 3 && digits.ends_with(|c: char| c.is_ascii_digit()) => t = t.trim_start(),
                _ => break,
            }
        }
        let v = Decimal::parse(&digits).ok_or(Why::Unknown(if digits.contains(',') { ',' } else { '.' }))??;
        self.text = t;
        let Some(rest) = t.strip_prefix(['e', 'E']) else { return Ok(v) };
        let (neg, rest) = rest.strip_prefix(['-', '\u{2212}']).map_or((false, rest.strip_prefix('+').unwrap_or(rest)), |r| (true, r));
        let n = rest.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 { return Ok(v); }
        self.text = &rest[n..];
        let by = Decimal::parse(&rest[..n]).ok_or(Why::Unfinished)??;
        v.times(Decimal::whole(10).power(if neg { by.negated() } else { by }).map_err(|_| Why::TooLarge)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(t: &str) -> Result<String, Why> { evaluate(t, Decimal::whole(7)).map(|v| v.text(20)) }
    fn ok(t: &str) -> String { at(t).unwrap_or_else(|e| panic!("{t}: {e:?}")) }

    #[test]
    fn as_it_is_taught() {
        for (t, v) in [("2+3*4", "14"), ("(2+3)*4", "20"), ("2 \u{D7} 3 \u{F7} 4", "1.5"), ("10-4-3", "3"), ("100/10/5", "2"), ("0.1+0.2", "0.3"), ("1,5*2", "3"),
            ("-2^2", "-4"), ("(-2)^2", "4"), ("2^3^2", "512"), ("2^-2", "0.25"), ("3\u{B2}", "9"), ("--3", "3"), ("2*-3", "-6"), ("5\u{2212}8", "-3"),
            ("\u{221A}16+1", "5"), ("sqrt(2+2)", "2"), ("3\u{221A}4", "6"), ("2(3+4)", "14"), ("(1+1)(2+2)", "8"), ("2\u{3C0}", "6.2831853071795864769"), ("Pi", "3.1415926535897932385"), ("2pi", "6.2831853071795864769"),
            ("ans*2", "14"), ("2ans", "14"), ("((1+2)*3", "9"), ("1 234.5 + 1", "1235.5"), ("1 000 000/1000", "1000"), ("1.5e3", "1500"), ("2E-3*2", "0.004"), ("12:4", "3")] {
            assert_eq!(ok(t), v, "{t}");
        }
    }

    #[test]
    fn percentages() {
        for (t, v) in [("200+10%", "220"), ("200-10%", "180"), ("200*10%", "20"), ("50%", "0.5"), ("200/50%", "400"), ("(10%)", "0.1"), ("100+10%+10%", "121"), ("200+10%*2", "200.2"), ("19% * 50", "9.5")] {
            assert_eq!(ok(t), v, "{t}");
        }
    }

    #[test]
    fn what_cannot_be_read() {
        for (t, e) in [("", Why::Empty), ("  ", Why::Empty), ("2+", Why::Unfinished), ("(", Why::Unfinished), ("2*/3", Why::Unknown('/')), ("2 3", Why::Unknown('3')), ("2)", Why::Unknown(')')), ("abc", Why::Unknown('a')),
            ("1.2.3", Why::Unknown('.')), ("()", Why::Unknown(')')), ("1/0", Why::ByZero), ("1/(2-2)", Why::ByZero), ("\u{221A}-1", Why::Unknown('-')), ("\u{221A}(0-1)", Why::RootOfNegative), ("2^0.5", Why::OnlyWholePowers),
            ("99^9999", Why::TooLarge), ("1e99999", Why::TooLarge), ("5 apples", Why::Unknown('a')), ("\u{20AC}5", Why::Unknown('\u{20AC}'))] {
            assert_eq!(at(t), Err(e), "{t}");
        }
        // However deep: no stack runs out.
        for c in ["(", "\u{221A}", "2^", "-", "sqrt", "2^("] { let t = c.repeat(5000) + "1"; assert!(matches!(at(&t), Err(Why::TooDeep) | Ok(_)), "{c}"); }
        assert_eq!(at(&("(".repeat(50) + "1")), Ok("1".into()));
    }

    #[test]
    fn anything_typed() {
        let signs: Vec<char> = "0123456789.,+-*/^%() \u{D7}\u{F7}\u{221A}\u{3C0}\u{B2}e:ans\u{2212}\u{A0}x".chars().collect();
        let mut x = 88172645463325252u64;
        for _ in 0..60_000 {
            let mut t = String::new();
            loop { x ^= x << 13; x ^= x >> 7; x ^= x << 17; if x % 14 == 0 || t.len() > 60 { break; } t.push(signs[(x >> 20) as usize % signs.len()]); }
            // What has a result has it again when it is written nicely.
            if let Ok(v) = evaluate(&t, Decimal::whole(3)) { assert_eq!(evaluate(&pretty(&t), Decimal::whole(3)), Ok(v), "{t}"); assert!(v.text(20).len() < 40); }
        }
    }

    #[test]
    fn going_on() {
        assert!(["+", " *2", "\u{F7}", "-3", "^2"].iter().all(|t| starts_with_operator(t)) && !["", "2+", "(", "ans"].iter().any(|t| starts_with_operator(t)));
        assert_eq!(pretty(" 2*3/4-1,5 "), "2\u{D7}3\u{F7}4\u{2212}1.5");
    }
}
