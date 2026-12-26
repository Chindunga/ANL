//! The Calculator without its window: decimal numbers that are exact where a person expects it (0.1 + 0.2 is 0.3), and the
//! reading of what was typed.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
mod decimal;
mod expr;
pub use decimal::Decimal;
pub use expr::{evaluate, pretty, starts_with_operator, Why};
