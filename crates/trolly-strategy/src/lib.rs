//! Strategy runtime: consume multi-symbol stream events, hold state, dispatch outbound messages.

mod deadband;
mod egress;
mod event;
mod risk;
mod runtime;
mod sizing;
mod strategy;

pub use deadband::SignedTargetDeadband;
pub use egress::{OrderOnlyEgress, OutboundMessage, RecordingEgress, StreamEgress};
pub use event::{AccountUpdate, DepthUpdate, EventKind, ExecutionUpdate, PriceLevel, StreamEvent};
pub use risk::{RiskDecision, RiskGuard, RiskLimits, RiskTripReason};
pub use runtime::{
    envelope_message, parse_envelope, route_message, IngestError, ParseError, StrategyEventHandler,
    StrategyHub, StrategyRuntime,
};
pub use sizing::{InventoryDeltaSizer, SizedOrder};
pub use strategy::{RecordingStrategy, Strategy};
