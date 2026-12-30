//! Paper execution backends: local L1 match and gated Binance Demo WS.

use std::collections::VecDeque;
use std::env;
use std::sync::atomic::{AtomicU64, Ordering};

use binance_spot_exec::{
    ApiCredentials, NativeTlsTransport, OrderSide, PlaceOrderRequest, SpotOrderClient,
    SpotWsOrderClient, WsTextTransport, SPOT_DEMO_ORDER_BASE_URL,
};
use trolly_strategy::SizedOrder;

use crate::paper_ledger::Fill;
use crate::paper_trader::book::LocalBook;
use crate::paper_trader::{PaperTraderError, DEMO_ORDER_GUARD_VAR};

/// Which backend [`select_execution_kind`] would construct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionKind {
    Local,
    Demo,
}

/// Intent handed to [`PaperExecutionBackend::execute`].
#[derive(Debug, Clone)]
pub struct ExecutionIntent {
    pub symbol: String,
    pub order: SizedOrder,
    pub decision_mid: f64,
    pub client_order_id: String,
}

impl ExecutionIntent {
    pub fn is_buy(&self) -> bool {
        matches!(self.order, SizedOrder::Buy { .. })
    }

    pub fn signed_qty(&self) -> f64 {
        self.order.signed_qty()
    }

    pub fn qty(&self) -> f64 {
        self.order.qty()
    }
}

/// Immediate local fill or a demo ack waiting on user-data.
#[derive(Debug, Clone)]
pub enum ExecuteOutcome {
    ImmediateFill(PaperFill),
    Accepted { order_id: String },
    Rejected { reason: String },
}

/// Signed fill plus the order id used for in-flight release.
#[derive(Debug, Clone)]
pub struct PaperFill {
    pub order_id: String,
    pub fill: Fill,
}

/// Two paper-trading execution backends behind one trait.
pub trait PaperExecutionBackend: Send {
    fn execute(
        &mut self,
        intent: &ExecutionIntent,
        book: &LocalBook,
    ) -> impl std::future::Future<Output = Result<ExecuteOutcome, PaperTraderError>> + Send;

    /// Drain latency-queued local fills after a depth tick. Demo is a no-op.
    fn poll_ready_fills(&mut self) -> Vec<PaperFill> {
        Vec::new()
    }

    fn cancel(
        &mut self,
        _order_id: &str,
    ) -> impl std::future::Future<Output = Result<(), PaperTraderError>> + Send {
        async { Ok(()) }
    }
}

/// Choose local vs demo. Demo requires `--execute-demo-orders` **and**
/// `RUN_BINANCE_DEMO_ORDERS=1`.
pub fn select_execution_kind(execute_demo_orders: bool) -> Result<ExecutionKind, PaperTraderError> {
    select_execution_kind_with_env(
        execute_demo_orders,
        env::var(DEMO_ORDER_GUARD_VAR).ok().as_deref(),
    )
}

/// Same as [`select_execution_kind`] with an injected env value (tests).
pub fn select_execution_kind_with_env(
    execute_demo_orders: bool,
    env_value: Option<&str>,
) -> Result<ExecutionKind, PaperTraderError> {
    if !execute_demo_orders {
        return Ok(ExecutionKind::Local);
    }
    match env_value {
        Some("1") => Ok(ExecutionKind::Demo),
        _ => Err(PaperTraderError::DemoOrdersGuard {
            var: DEMO_ORDER_GUARD_VAR.into(),
        }),
    }
}

/// Refuse the live demo backend unless both the CLI flag and env guard are set.
pub fn require_demo_execution(execute_demo_orders: bool) -> Result<(), PaperTraderError> {
    select_execution_kind(execute_demo_orders).and_then(|kind| match kind {
        ExecutionKind::Demo => Ok(()),
        ExecutionKind::Local => Err(PaperTraderError::DemoOrdersGuard {
            var: DEMO_ORDER_GUARD_VAR.into(),
        }),
    })
}

/// Local top-of-book matching against the live (or injected) L1 book.
pub struct LocalPaperBackend {
    fee_bps: f64,
    latency_ticks: u32,
    pending: VecDeque<(u32, PaperFill)>,
    next_id: AtomicU64,
}

impl LocalPaperBackend {
    pub fn new(fee_bps: f64, latency_ticks: u32) -> Self {
        Self {
            fee_bps,
            latency_ticks,
            pending: VecDeque::new(),
            next_id: AtomicU64::new(1),
        }
    }

    fn allocate_id(&self) -> String {
        format!("paper-{}", self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    fn match_fill(
        &self,
        intent: &ExecutionIntent,
        book: &LocalBook,
    ) -> Result<PaperFill, PaperTraderError> {
        let fill_px =
            book.fill_price(intent.is_buy())
                .ok_or_else(|| PaperTraderError::NoTopOfBook {
                    symbol: intent.symbol.clone(),
                })?;
        let qty = intent.qty();
        let fee = qty.abs() * fill_px.abs() * self.fee_bps.max(0.0) / 10_000.0;
        Ok(PaperFill {
            order_id: intent.client_order_id.clone(),
            fill: Fill {
                qty: intent.signed_qty(),
                fill_px,
                decision_mid: intent.decision_mid,
                fee,
            },
        })
    }
}

impl PaperExecutionBackend for LocalPaperBackend {
    async fn execute(
        &mut self,
        intent: &ExecutionIntent,
        book: &LocalBook,
    ) -> Result<ExecuteOutcome, PaperTraderError> {
        let mut fill = self.match_fill(intent, book)?;
        if fill.order_id.is_empty() {
            fill.order_id = self.allocate_id();
        }
        if self.latency_ticks == 0 {
            return Ok(ExecuteOutcome::ImmediateFill(fill));
        }
        let order_id = fill.order_id.clone();
        self.pending.push_back((self.latency_ticks, fill));
        Ok(ExecuteOutcome::Accepted { order_id })
    }

    fn poll_ready_fills(&mut self) -> Vec<PaperFill> {
        let mut ready = Vec::new();
        let mut rest = VecDeque::new();
        while let Some((remaining, fill)) = self.pending.pop_front() {
            if remaining <= 1 {
                ready.push(fill);
            } else {
                rest.push_back((remaining - 1, fill));
            }
        }
        self.pending = rest;
        ready
    }
}

/// Binance Demo WS API `order.place` / `order.cancel` behind the env guard.
pub struct DemoWsBackend<T: WsTextTransport> {
    client: SpotWsOrderClient<T>,
    credentials: ApiCredentials,
    rest_fallback: bool,
}

impl<T: WsTextTransport> DemoWsBackend<T> {
    /// Construct only when `--execute-demo-orders` and `RUN_BINANCE_DEMO_ORDERS=1`.
    pub fn try_new(
        credentials: ApiCredentials,
        transport: T,
        execute_demo_orders: bool,
        rest_fallback: bool,
    ) -> Result<Self, PaperTraderError> {
        require_demo_execution(execute_demo_orders)?;
        Ok(Self::new_unchecked(credentials, transport, rest_fallback))
    }

    /// Same as [`Self::try_new`] with an injected env value (offline tests).
    pub fn try_new_with_env(
        credentials: ApiCredentials,
        transport: T,
        execute_demo_orders: bool,
        rest_fallback: bool,
        env_value: Option<&str>,
    ) -> Result<Self, PaperTraderError> {
        match select_execution_kind_with_env(execute_demo_orders, env_value)? {
            ExecutionKind::Demo => Ok(Self::new_unchecked(credentials, transport, rest_fallback)),
            ExecutionKind::Local => Err(PaperTraderError::DemoOrdersGuard {
                var: DEMO_ORDER_GUARD_VAR.into(),
            }),
        }
    }

    fn new_unchecked(credentials: ApiCredentials, transport: T, rest_fallback: bool) -> Self {
        Self {
            client: SpotWsOrderClient::demo(credentials.clone(), transport),
            credentials,
            rest_fallback,
        }
    }
}

impl<T: WsTextTransport> PaperExecutionBackend for DemoWsBackend<T> {
    async fn execute(
        &mut self,
        intent: &ExecutionIntent,
        _book: &LocalBook,
    ) -> Result<ExecuteOutcome, PaperTraderError> {
        let side = if intent.is_buy() {
            OrderSide::Buy
        } else {
            OrderSide::Sell
        };
        let mut request = PlaceOrderRequest::market(&intent.symbol, side, format_qty(intent.qty()));
        request.new_client_order_id = Some(intent.client_order_id.clone());
        match self.client.place_order(request.clone()).await {
            Ok(ack) => Ok(ExecuteOutcome::Accepted {
                order_id: ack.order_id.to_string(),
            }),
            Err(_err) if self.rest_fallback => {
                let rest =
                    SpotOrderClient::new(self.credentials.clone(), NativeTlsTransport::new())
                        .with_base_url(SPOT_DEMO_ORDER_BASE_URL);
                match rest.place_order(request).await {
                    Ok(ack) => Ok(ExecuteOutcome::Accepted {
                        order_id: ack.order_id.to_string(),
                    }),
                    Err(rest_err) => Ok(ExecuteOutcome::Rejected {
                        reason: rest_err.to_string(),
                    }),
                }
            }
            Err(err) => Ok(ExecuteOutcome::Rejected {
                reason: err.to_string(),
            }),
        }
    }

    async fn cancel(&mut self, order_id: &str) -> Result<(), PaperTraderError> {
        let parsed: i64 = order_id.parse().map_err(|_| PaperTraderError::Backend {
            reason: format!("invalid demo order id {order_id}"),
        })?;
        self.client
            .cancel_order(binance_spot_exec::CancelOrderRequest::by_order_id(
                "", parsed,
            ))
            .await
            .map(|_| ())
            .map_err(|err| PaperTraderError::Backend {
                reason: err.to_string(),
            })
    }
}

/// Enum so the live binary can hold local or demo behind one session type.
pub enum AnyBackend<T: WsTextTransport> {
    Local(LocalPaperBackend),
    Demo(DemoWsBackend<T>),
}

impl<T: WsTextTransport> PaperExecutionBackend for AnyBackend<T> {
    async fn execute(
        &mut self,
        intent: &ExecutionIntent,
        book: &LocalBook,
    ) -> Result<ExecuteOutcome, PaperTraderError> {
        match self {
            Self::Local(backend) => backend.execute(intent, book).await,
            Self::Demo(backend) => backend.execute(intent, book).await,
        }
    }

    fn poll_ready_fills(&mut self) -> Vec<PaperFill> {
        match self {
            Self::Local(backend) => backend.poll_ready_fills(),
            Self::Demo(backend) => backend.poll_ready_fills(),
        }
    }

    async fn cancel(&mut self, order_id: &str) -> Result<(), PaperTraderError> {
        match self {
            Self::Local(backend) => backend.cancel(order_id).await,
            Self::Demo(backend) => backend.cancel(order_id).await,
        }
    }
}

pub fn format_qty(qty: f64) -> String {
    let text = format!("{qty:.8}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// No-op WS transport used when the live binary stays on the local backend.
pub struct UnsupportedTransport;

impl WsTextTransport for UnsupportedTransport {
    async fn send_text(&self, _text: &str) -> Result<(), binance_spot_exec::WsTransportError> {
        Err(binance_spot_exec::WsTransportError(
            "demo websocket transport is not connected".into(),
        ))
    }

    async fn recv_text(&self) -> Result<String, binance_spot_exec::WsTransportError> {
        Err(binance_spot_exec::WsTransportError(
            "demo websocket transport is not connected".into(),
        ))
    }
}
