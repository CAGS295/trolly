//! Live Binance public depth feeder with auto-reconnect.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use trolly_strategy::{DepthUpdate, PriceLevel, StreamEvent};

use super::PaperEvent;

/// Production combined public stream (no auth).
pub const BINANCE_PUBLIC_STREAM_URL: &str = "wss://stream.binance.com:9443/ws";

/// Demo market stream used when `--execute-demo-orders` is on.
pub const BINANCE_DEMO_PUBLIC_STREAM_URL: &str = "wss://demo-stream.binance.com/ws";

pub fn public_depth_url(demo: bool) -> &'static str {
    if demo {
        BINANCE_DEMO_PUBLIC_STREAM_URL
    } else {
        BINANCE_PUBLIC_STREAM_URL
    }
}

pub fn book_ticker_stream_name(symbol: &str) -> String {
    format!("{}@bookTicker", symbol.trim().to_ascii_lowercase())
}

/// Spawn a reconnecting public-depth task. Sends [`PaperEvent::Depth`],
/// [`PaperEvent::Disconnect`], and [`PaperEvent::Reconnect`]. Never used by
/// offline tests.
pub fn spawn_public_depth_feed(
    symbol: String,
    demo: bool,
    events: mpsc::UnboundedSender<PaperEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut first = true;
        loop {
            if events.is_closed() {
                return;
            }
            match run_one_connection(&symbol, demo, &events, first).await {
                Ok(()) => return,
                Err(err) => {
                    tracing::warn!(error = %err, "paper_trader depth websocket dropped");
                    let _ = events.send(PaperEvent::Disconnect);
                    first = false;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        }
    })
}

async fn run_one_connection(
    symbol: &str,
    demo: bool,
    events: &mpsc::UnboundedSender<PaperEvent>,
    first: bool,
) -> Result<(), String> {
    let url = format!(
        "{}/{}",
        public_depth_url(demo).trim_end_matches('/'),
        book_ticker_stream_name(symbol)
    );
    let (ws, _) = tokio_tungstenite::connect_async(&url)
        .await
        .map_err(|err| err.to_string())?;
    let (mut sink, mut stream) = ws.split();
    let _ = sink
        .send(WsMessage::Text(
            format!(
                r#"{{"method":"SUBSCRIBE","params":["{}"],"id":1}}"#,
                book_ticker_stream_name(symbol)
            )
            .into(),
        ))
        .await;
    if !first {
        let _ = events.send(PaperEvent::Reconnect);
    }
    while let Some(frame) = stream.next().await {
        let frame = frame.map_err(|err| err.to_string())?;
        let text = match frame {
            WsMessage::Text(text) => text,
            WsMessage::Ping(payload) => {
                let _ = sink.send(WsMessage::Pong(payload)).await;
                continue;
            }
            WsMessage::Close(_) => return Err("websocket close".into()),
            _ => continue,
        };
        match depth_from_public_frame(&text, symbol) {
            Ok(Some(depth)) => {
                if events.send(PaperEvent::Depth(depth)).is_err() {
                    return Ok(());
                }
            }
            Ok(None) => {}
            Err(err) => tracing::debug!(error = %err, "skip public depth frame"),
        }
    }
    Err("websocket stream ended".into())
}

/// Parse a StreamEvent envelope, Binance `bookTicker`, `depthUpdate`, or
/// combined-stream `{stream, data}` object.
pub fn depth_from_public_frame(
    text: &str,
    default_symbol: &str,
) -> Result<Option<DepthUpdate>, String> {
    let value: Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
    if value.get("result").is_some() && value.get("id").is_some() {
        return Ok(None);
    }
    if let Ok(event) = serde_json::from_value::<StreamEvent>(value.clone()) {
        return match event {
            StreamEvent::Depth(depth) => Ok(Some(depth)),
            _ => Ok(None),
        };
    }
    Ok(Some(depth_from_binance_json(&value, default_symbol)?))
}

fn depth_from_binance_json(value: &Value, default_symbol: &str) -> Result<DepthUpdate, String> {
    let data = value.get("data").unwrap_or(value);
    let symbol = data
        .get("s")
        .or_else(|| data.get("symbol"))
        .and_then(json_as_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_symbol.to_ascii_uppercase());
    let bids = parse_levels(
        data.get("b")
            .or_else(|| data.get("bids"))
            .or_else(|| value.get("bids")),
        data.get("B"),
    );
    let asks = parse_levels(
        data.get("a")
            .or_else(|| data.get("asks"))
            .or_else(|| value.get("asks")),
        data.get("A"),
    );
    if bids.is_empty() && asks.is_empty() {
        return Err("no bids or asks".into());
    }
    let update_id = data
        .get("u")
        .or_else(|| data.get("lastUpdateId"))
        .and_then(json_as_u64);
    Ok(DepthUpdate {
        symbol,
        bids,
        asks,
        update_id,
    })
}

fn parse_levels(side: Option<&Value>, book_ticker_qty: Option<&Value>) -> Vec<PriceLevel> {
    match side {
        Some(Value::Array(levels)) => levels
            .iter()
            .filter_map(|level| match level {
                Value::Array(pair) if pair.len() >= 2 => Some(PriceLevel {
                    price: json_as_string(&pair[0]).unwrap_or_default(),
                    qty: json_as_string(&pair[1]).unwrap_or_default(),
                }),
                _ => None,
            })
            .filter(|level| !level.price.is_empty())
            .collect(),
        Some(Value::String(price)) => {
            let qty = book_ticker_qty
                .and_then(json_as_string)
                .unwrap_or_else(|| "0".into());
            if price.is_empty() {
                Vec::new()
            } else {
                vec![PriceLevel {
                    price: price.clone(),
                    qty,
                }]
            }
        }
        _ => Vec::new(),
    }
}

fn json_as_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn json_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

type DemoWsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Pluggable [`binance_spot_exec::WsTextTransport`] over a live tungstenite socket.
pub struct TungsteniteTextTransport {
    write: tokio::sync::Mutex<futures_util::stream::SplitSink<DemoWsStream, WsMessage>>,
    read: tokio::sync::Mutex<futures_util::stream::SplitStream<DemoWsStream>>,
}

impl TungsteniteTextTransport {
    pub fn new(stream: DemoWsStream) -> Self {
        let (write, read) = stream.split();
        Self {
            write: tokio::sync::Mutex::new(write),
            read: tokio::sync::Mutex::new(read),
        }
    }
}

impl binance_spot_exec::WsTextTransport for TungsteniteTextTransport {
    async fn send_text(&self, text: &str) -> Result<(), binance_spot_exec::WsTransportError> {
        self.write
            .lock()
            .await
            .send(WsMessage::Text(text.to_string().into()))
            .await
            .map_err(|err| binance_spot_exec::WsTransportError(err.to_string()))
    }

    async fn recv_text(&self) -> Result<String, binance_spot_exec::WsTransportError> {
        loop {
            let frame = self
                .read
                .lock()
                .await
                .next()
                .await
                .ok_or_else(|| binance_spot_exec::WsTransportError("ws closed".into()))?
                .map_err(|err| binance_spot_exec::WsTransportError(err.to_string()))?;
            match frame {
                WsMessage::Text(text) => return Ok(text.to_string()),
                WsMessage::Ping(payload) => {
                    let _ = self.write.lock().await.send(WsMessage::Pong(payload)).await;
                }
                WsMessage::Close(_) => {
                    return Err(binance_spot_exec::WsTransportError("ws close".into()));
                }
                _ => {}
            }
        }
    }
}

/// Connect to the Binance Demo WebSocket API (`order.place` / `order.cancel`).
pub async fn connect_demo_order_ws() -> Result<TungsteniteTextTransport, String> {
    let (stream, _) = tokio_tungstenite::connect_async(binance_spot_exec::SPOT_DEMO_WS_API_URL)
        .await
        .map_err(|err| err.to_string())?;
    Ok(TungsteniteTextTransport::new(stream))
}

/// Push [`PaperEvent::Reload`] on a wall-clock interval (live binary only).
pub fn spawn_reload_ticks(
    events: mpsc::UnboundedSender<PaperEvent>,
    period: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(period);
        interval.tick().await;
        loop {
            interval.tick().await;
            if events.send(PaperEvent::Reload).is_err() {
                return;
            }
        }
    })
}
