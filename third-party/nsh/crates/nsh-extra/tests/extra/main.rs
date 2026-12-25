//! `nsh-extra`'s modules in a Rust app, with host backends and
//! headless fakes (`nsh_testing`).

#[cfg(feature = "location")]
mod location;
#[cfg(feature = "share")]
mod share;
#[cfg(feature = "speech")]
mod speech;
