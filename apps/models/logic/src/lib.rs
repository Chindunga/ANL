//! What the Models app works out: reading models (`read`), where they are looked at from (`view`), and how finely they are drawn
//! while they move (`pace`).
#![no_std]
extern crate alloc;

pub mod pace;
pub mod read;
pub mod view;
