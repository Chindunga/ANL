//! The IO scheduler's ordering (no dependencies, so it is host-tested on its own with `rustc --test`).
//!
//! Requests to the kernel's file service wait in one queue. Each pass of the kernel task serves them best rank
//! first: the scheduling class counts most (real-time, high, normal, low), the nice value orders requests within
//! a class, and waiting raises a request one class per second, so a low-priority request is never starved. A pass
//! stops after its time budget; what is left waits for the next pass, keeping the desktop responsive under a
//! flood of requests.

/// Ticks (10 ms) one pass of the kernel task may spend serving requests before the rest wait.
pub const BUDGET_TICKS: u64 = 2;

/// The rank of a request: higher goes first.
pub fn rank(class: u8, nice: i8, waited_ticks: u64) -> i64 {
    class.min(3) as i64 * 1000 - nice as i64 * 10 + waited_ticks.min(100_000) as i64 * 10
}

/// Sorts `items` best rank first; equal ranks keep their order.
pub fn order<T>(items: &mut [(i64, T)]) { items.sort_by(|a, b| b.0.cmp(&a.0)); }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn class_then_nice_then_age() {
        assert!(rank(2, 0, 0) > rank(1, -20, 0));
        assert!(rank(1, -5, 0) > rank(1, 5, 0));
        assert!(rank(3, 19, 0) > rank(2, -20, 0));
        // A low request waiting a second catches up with a fresh normal one, and passes it after that.
        assert_eq!(rank(0, 0, 100), rank(1, 0, 0));
        assert!(rank(0, 0, 150) > rank(1, 0, 0));
    }
    #[test]
    fn order_is_stable() {
        let mut v = [(rank(1, 0, 0), 'a'), (rank(0, 0, 0), 'b'), (rank(2, 0, 0), 'c'), (rank(1, 0, 0), 'd')];
        order(&mut v);
        assert_eq!(v.map(|x| x.1), ['c', 'a', 'd', 'b']);
    }
}
