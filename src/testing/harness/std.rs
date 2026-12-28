//! Takes the place of std in the tested file. Everything is the original
//! except the types that decide when another call can run. The others from
//! std::sync and all of std::thread are absent, so code that needs them does
//! not compile here.
pub use ::std::*;

pub mod sync {
    pub use verificable_runtime::flavor::sync::*;
}

pub mod thread {}
