//! Command-line contracts, through the installed binary interface.
#[cfg(unix)]
mod check;
#[cfg(unix)]
mod check_json;
#[cfg(unix)]
mod nshm;
#[cfg(unix)]
mod runtime;
#[cfg(unix)]
mod tui;
