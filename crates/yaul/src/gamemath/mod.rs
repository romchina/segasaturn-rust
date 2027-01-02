//! Fixed-point math, vectors, matrices, quaternions, and RGB1555 color types modeled after `libyaul/gamemath`.

pub mod color;
pub mod fix16;
pub mod gte;
pub mod mat;
pub mod quat;
pub mod vec;

pub use color::Rgb1555;
pub use fix16::Fix16;
pub use gte::GteMatrix;
pub use mat::{Mat33, Mat43, MatrixStack};
pub use quat::Quat;
pub use vec::{
    Int16Vec2, Int16Vec3, Int32Vec2, Int32Vec3, Uint16Vec2, Uint32Vec2, Uint32Vec3, Vec2, Vec3,
};
