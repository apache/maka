//! Development tooling for nsh apps.
//!
//! A dev server (in the `nsh` CLI) watches the app sources, rebuilds on
//! change and pushes bundles over WebSocket to every connected dev host
//! (Mac Catalyst, simulators, devices). Hosts send their logs back so they
//! show up in the developer's terminal.
//!
//! - [`protocol`]: the wire format, shared by both sides.
//! - `client` (feature `client`): the host side, and [`Attachment`]:
//!   `nsh test --attach`'s side, which drives a running session's hosts.
//! - `server` (feature `server`): the CLI side, and [`SiteServer`]: a
//!   static site as a CDN would serve it (`nsh package --target web --run`).

pub mod protocol;

#[cfg(feature = "client")]
mod attach;
#[cfg(feature = "client")]
mod client;
#[cfg(feature = "client")]
#[doc(hidden)]
pub mod logging;
#[cfg(feature = "server")]
mod range;
#[cfg(feature = "server")]
mod server;
#[cfg(feature = "server")]
mod site;

#[cfg(feature = "client")]
pub use crate::{
    attach::Attachment,
    client::{DevClient, DevEvent, HostInfo},
};
#[cfg(feature = "server")]
pub use crate::{
    server::{AppInfo, ClientEvent, ClientLog, DevServer},
    site::SiteServer,
};
