//! One place for what LLM vendors keep changing: request and response shapes, model limits and
//! prices.
//!
//! ```text
//! app ── Request ──▶ protocol::build ──▶ HttpRequest ──▶ client / blocking ──▶ vendor
//!  ▲                                                          │
//!  └── Event, Response, Error ◀── protocol::Decoder ◀── bytes ┘
//! ```
//!
//! [`protocol`] never touches the network. [`client`] and [`blocking`] are thin layers over it
//! that use the HTTP client the app gives them. Keys, settings, statistics, scheduling and
//! fallback between models belong to the app.

pub mod adjustment;
#[cfg(feature = "blocking")]
pub mod blocking;
pub mod catalog;
#[cfg(feature = "client")]
pub mod client;
pub mod day;
pub mod effort;
pub mod embed;
pub mod endpoint;
pub mod error;
mod json;
pub mod message;
pub mod models;
pub mod ordered;
pub mod pricing;
pub mod protocol;
pub mod request;
pub mod response;
pub mod sse;
pub mod usage;

/// The examples in the documents have to compile.
#[cfg(all(doctest, feature = "blocking"))]
mod documents {
    #[doc = include_str!("../README.md")]
    struct Readme;
    #[doc = include_str!("../docs/guide.md")]
    struct Guide;
}
