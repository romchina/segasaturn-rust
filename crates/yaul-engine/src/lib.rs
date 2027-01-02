#![cfg_attr(not(test), no_std)]
//! High-level `#![no_std]` (+ `alloc`) Sega Saturn game runtime modeled after
//! `celsowm/libsaturn` (MIT), built on top of the `yaul` hardware HAL.
//!
//! Host unit tests run natively with `cargo test -p yaul-engine`.
//! On Sega Saturn targets, enable the `saturn` feature.

extern crate alloc;

pub mod anim3d;
pub mod audio;
pub mod data;
pub mod math;
pub mod physics2;
pub mod physics3;
pub mod render3d;
pub mod runtime;
pub mod sprite2d;
pub mod water;
