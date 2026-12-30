mod cli;
pub mod connectors;
pub mod monitor;
pub mod net;
pub mod paper_ledger;
pub mod paper_trader;
pub mod policy_demo;
pub mod providers;
#[cfg(any(feature = "codec", feature = "grpc"))]
mod servers;
pub mod signals;

pub use cli::Cli;
pub use lob;
pub use paper_ledger::{slippage_bps, Fill, LedgerRecord, PaperLedger, PaperSummary};
pub use tokio;
pub use trolly_stream::{
    self, EventHandler, Message, MonitorMultiplexor, StreamEndpoints, VenueEndpoints,
};

#[cfg(feature = "grpc")]
pub mod grpc {
    pub use crate::servers::limit_order_book_service_client::*;
    pub use crate::servers::Pair;
}
