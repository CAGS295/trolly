//! Signed Binance USDM Futures WebSocket API `order.place` / `order.cancel`.
//!
//! REST [`crate::UsdmOrderClient`] remains the fallback. This module talks JSON-RPC
//! over a pluggable text-frame transport so unit tests need no network.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::Deserialize;
use thiserror::Error;

use crate::auth::{current_timestamp_ms, sign_hmac_sha256_hex, signed_params_payload};
use crate::endpoints::{ApiCredentials, USDM_DEMO_WS_API_URL, USDM_WS_API_URL};
use crate::order::{
    build_order_params, OrderBuilderError, PlaceOrderError, PlaceOrderRequest, PlaceOrderResponse,
    TransportError,
};

/// Pluggable text-frame transport (send text, recv text). Tests inject a mock.
pub trait WsTextTransport: Send + Sync {
    fn send_text(
        &self,
        text: &str,
    ) -> impl std::future::Future<Output = Result<(), WsTransportError>> + Send;

    fn recv_text(
        &self,
    ) -> impl std::future::Future<Output = Result<String, WsTransportError>> + Send;
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("websocket transport: {0}")]
pub struct WsTransportError(pub String);

impl From<WsTransportError> for PlaceOrderError {
    fn from(err: WsTransportError) -> Self {
        PlaceOrderError::Transport(TransportError::Ws(err.0))
    }
}

/// Cancel an open order by exchange `orderId` and/or `origClientOrderId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelOrderRequest {
    pub symbol: String,
    pub order_id: Option<i64>,
    pub orig_client_order_id: Option<String>,
}

impl CancelOrderRequest {
    pub fn by_order_id(symbol: impl Into<String>, order_id: i64) -> Self {
        Self {
            symbol: symbol.into().to_ascii_uppercase(),
            order_id: Some(order_id),
            orig_client_order_id: None,
        }
    }

    pub fn by_client_order_id(
        symbol: impl Into<String>,
        orig_client_order_id: impl Into<String>,
    ) -> Self {
        Self {
            symbol: symbol.into().to_ascii_uppercase(),
            order_id: None,
            orig_client_order_id: Some(orig_client_order_id.into()),
        }
    }
}

/// Thin async USDM WebSocket API order client with JSON-RPC `id` correlation.
pub struct UsdmWsOrderClient<T: WsTextTransport> {
    pub credentials: ApiCredentials,
    pub ws_api_url: String,
    transport: T,
    unmatched: Mutex<HashMap<String, String>>,
    recv_lock: tokio::sync::Mutex<()>,
    next_id: AtomicU64,
}

impl<T: WsTextTransport> UsdmWsOrderClient<T> {
    pub fn new(credentials: ApiCredentials, transport: T) -> Self {
        Self {
            credentials,
            ws_api_url: USDM_WS_API_URL.into(),
            transport,
            unmatched: Mutex::new(HashMap::new()),
            recv_lock: tokio::sync::Mutex::new(()),
            next_id: AtomicU64::new(1),
        }
    }

    /// Demo/testnet WebSocket API (`wss://testnet.binancefuture.com/ws-fapi/v1`).
    pub fn demo(credentials: ApiCredentials, transport: T) -> Self {
        Self {
            credentials,
            ws_api_url: USDM_DEMO_WS_API_URL.into(),
            transport,
            unmatched: Mutex::new(HashMap::new()),
            recv_lock: tokio::sync::Mutex::new(()),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn with_ws_api_url(mut self, ws_api_url: impl Into<String>) -> Self {
        self.ws_api_url = ws_api_url.into();
        self
    }

    fn allocate_id(&self) -> String {
        format!("usdm-ws-{}", self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    pub async fn place_order(
        &self,
        request: PlaceOrderRequest,
    ) -> Result<PlaceOrderResponse, PlaceOrderError> {
        let id = self.allocate_id();
        self.place_order_with_id(id, request).await
    }

    pub async fn place_order_with_id(
        &self,
        request_id: impl Into<String>,
        request: PlaceOrderRequest,
    ) -> Result<PlaceOrderResponse, PlaceOrderError> {
        let request_id = request_id.into();
        let frame = build_order_place_frame(&self.credentials, &request_id, &request)?;
        self.transport.send_text(&frame).await?;
        let response = self.recv_for_id(&request_id).await?;
        parse_ws_place_order_response(&response)
    }

    pub async fn cancel_order(
        &self,
        request: CancelOrderRequest,
    ) -> Result<PlaceOrderResponse, PlaceOrderError> {
        let id = self.allocate_id();
        self.cancel_order_with_id(id, request).await
    }

    pub async fn cancel_order_with_id(
        &self,
        request_id: impl Into<String>,
        request: CancelOrderRequest,
    ) -> Result<PlaceOrderResponse, PlaceOrderError> {
        let request_id = request_id.into();
        let frame = build_order_cancel_frame(&self.credentials, &request_id, &request)?;
        self.transport.send_text(&frame).await?;
        let response = self.recv_for_id(&request_id).await?;
        parse_ws_place_order_response(&response)
    }

    async fn recv_for_id(&self, id: &str) -> Result<String, PlaceOrderError> {
        {
            let mut unmatched = self.unmatched.lock().expect("unmatched");
            if let Some(frame) = unmatched.remove(id) {
                return Ok(frame);
            }
        }

        let _guard = self.recv_lock.lock().await;

        {
            let mut unmatched = self.unmatched.lock().expect("unmatched");
            if let Some(frame) = unmatched.remove(id) {
                return Ok(frame);
            }
        }

        loop {
            let text = self.transport.recv_text().await?;
            let frame_id = rpc_id_from_frame(&text)?;
            if frame_id == id {
                return Ok(text);
            }
            self.unmatched
                .lock()
                .expect("unmatched")
                .insert(frame_id, text);
        }
    }
}

/// Build unsigned cancel params (`symbol` + `orderId` and/or `origClientOrderId`).
pub fn build_cancel_order_params(
    request: &CancelOrderRequest,
) -> Result<BTreeMap<String, String>, PlaceOrderError> {
    if request.order_id.is_none() && request.orig_client_order_id.is_none() {
        return Err(PlaceOrderError::Parse(
            "cancel requires orderId or origClientOrderId".into(),
        ));
    }
    let mut params = BTreeMap::new();
    params.insert("symbol".into(), request.symbol.to_ascii_uppercase());
    if let Some(order_id) = request.order_id {
        params.insert("orderId".into(), order_id.to_string());
    }
    if let Some(client_id) = &request.orig_client_order_id {
        params.insert("origClientOrderId".into(), client_id.clone());
    }
    Ok(params)
}

/// Sign WS API params with `apiKey`, `timestamp`, and HMAC-SHA256 `signature`.
pub fn build_signed_ws_params(
    credentials: &ApiCredentials,
    mut params: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    params.insert("apiKey".into(), credentials.api_key.clone());
    params.insert("timestamp".into(), current_timestamp_ms().to_string());
    let payload = signed_params_payload(&params);
    let signature = sign_hmac_sha256_hex(&credentials.secret_key, &payload);
    params.insert("signature".into(), signature);
    params
}

fn json_rpc_frame(request_id: &str, method: &str, params: BTreeMap<String, String>) -> String {
    serde_json::json!({
        "id": request_id,
        "method": method,
        "params": params,
    })
    .to_string()
}

pub fn build_order_place_frame(
    credentials: &ApiCredentials,
    request_id: &str,
    request: &PlaceOrderRequest,
) -> Result<String, OrderBuilderError> {
    let unsigned = build_order_params(request)?;
    let params = build_signed_ws_params(credentials, unsigned);
    Ok(json_rpc_frame(request_id, "order.place", params))
}

pub fn build_order_cancel_frame(
    credentials: &ApiCredentials,
    request_id: &str,
    request: &CancelOrderRequest,
) -> Result<String, PlaceOrderError> {
    let unsigned = build_cancel_order_params(request)?;
    let params = build_signed_ws_params(credentials, unsigned);
    Ok(json_rpc_frame(request_id, "order.cancel", params))
}

#[derive(Debug, Deserialize)]
struct WsRpcEnvelope {
    #[allow(dead_code)]
    id: serde_json::Value,
    status: u16,
    #[serde(default)]
    result: Option<serde_json::Value>,
    #[serde(default)]
    error: Option<WsRpcErrorBody>,
}

#[derive(Debug, Deserialize)]
struct WsRpcErrorBody {
    code: i64,
    msg: String,
}

fn json_id_to_string(value: &serde_json::Value) -> Result<String, PlaceOrderError> {
    match value {
        serde_json::Value::String(s) => Ok(s.clone()),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        _ => Err(PlaceOrderError::Parse(
            "json-rpc id must be string or number".into(),
        )),
    }
}

pub fn rpc_id_from_frame(frame: &str) -> Result<String, PlaceOrderError> {
    let value: serde_json::Value =
        serde_json::from_str(frame).map_err(|e| PlaceOrderError::Parse(e.to_string()))?;
    let id = value
        .get("id")
        .ok_or_else(|| PlaceOrderError::Parse("json-rpc frame missing id".into()))?;
    json_id_to_string(id)
}

/// Parse a WebSocket API JSON-RPC order response.
///
/// `status: 200` + `result` → [`PlaceOrderResponse`]. Non-200 → [`PlaceOrderError::Rejected`].
pub fn parse_ws_place_order_response(frame: &str) -> Result<PlaceOrderResponse, PlaceOrderError> {
    let envelope: WsRpcEnvelope =
        serde_json::from_str(frame).map_err(|e| PlaceOrderError::Parse(e.to_string()))?;
    if envelope.status == 200 {
        let result = envelope
            .result
            .ok_or_else(|| PlaceOrderError::Parse("status 200 missing result".into()))?;
        return serde_json::from_value(result).map_err(|e| PlaceOrderError::Parse(e.to_string()));
    }
    if let Some(err) = envelope.error {
        return Err(PlaceOrderError::Rejected {
            code: err.code,
            msg: err.msg,
        });
    }
    Err(PlaceOrderError::UnexpectedStatus {
        status: envelope.status,
        body: frame.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order::{OrderSide, PositionSide, TimeInForce};
    use std::collections::VecDeque;
    use std::sync::Arc;

    const FIXTURE_ACK: &str = include_str!("../tests/fixtures/place_order_ack.json");

    fn creds() -> ApiCredentials {
        ApiCredentials {
            api_key: "test-key".into(),
            secret_key: "test-secret".into(),
        }
    }

    fn limit_request() -> PlaceOrderRequest {
        PlaceOrderRequest::limit(
            "BTCUSDT",
            OrderSide::Buy,
            "0.01",
            "50000.00",
            TimeInForce::Gtc,
        )
        .with_position_side(PositionSide::Long)
    }

    fn assert_signed_params(params: &serde_json::Value, secret: &str) {
        let obj = params.as_object().expect("params object");
        assert!(obj.get("apiKey").and_then(|v| v.as_str()).is_some());
        assert!(obj.get("timestamp").and_then(|v| v.as_str()).is_some());
        let signature = obj
            .get("signature")
            .and_then(|v| v.as_str())
            .expect("signature");
        let mut unsigned = BTreeMap::new();
        for (key, value) in obj {
            if key == "signature" {
                continue;
            }
            unsigned.insert(
                key.clone(),
                value
                    .as_str()
                    .expect("ws param values are strings")
                    .to_string(),
            );
        }
        let expected = sign_hmac_sha256_hex(secret, &signed_params_payload(&unsigned));
        assert_eq!(signature, expected);
    }

    #[test]
    fn signed_order_place_frame_includes_auth_and_order_params() {
        let frame = build_order_place_frame(&creds(), "req-place-1", &limit_request()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(value["id"].as_str(), Some("req-place-1"));
        assert_eq!(value["method"].as_str(), Some("order.place"));
        let params = &value["params"];
        assert_eq!(params["apiKey"].as_str(), Some("test-key"));
        assert_eq!(params["symbol"].as_str(), Some("BTCUSDT"));
        assert_eq!(params["side"].as_str(), Some("BUY"));
        assert_eq!(params["quantity"].as_str(), Some("0.01"));
        assert_eq!(params["type"].as_str(), Some("LIMIT"));
        assert_eq!(params["price"].as_str(), Some("50000.00"));
        assert_eq!(params["timeInForce"].as_str(), Some("GTC"));
        assert_eq!(params["positionSide"].as_str(), Some("LONG"));
        assert_signed_params(params, "test-secret");
    }

    #[test]
    fn signed_order_cancel_frame_includes_auth_and_identifiers() {
        let request = CancelOrderRequest::by_order_id("btcusdt", 8_886_774);
        let frame = build_order_cancel_frame(&creds(), "req-cancel-1", &request).unwrap();
        let value: serde_json::Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(value["id"].as_str(), Some("req-cancel-1"));
        assert_eq!(value["method"].as_str(), Some("order.cancel"));
        let params = &value["params"];
        assert_eq!(params["apiKey"].as_str(), Some("test-key"));
        assert_eq!(params["symbol"].as_str(), Some("BTCUSDT"));
        assert_eq!(params["orderId"].as_str(), Some("8886774"));
        assert_signed_params(params, "test-secret");
    }

    #[test]
    fn status_200_ack_parses_to_place_order_response() {
        let frame = serde_json::json!({
            "id": "req-1",
            "status": 200,
            "result": serde_json::from_str::<serde_json::Value>(FIXTURE_ACK).unwrap(),
        })
        .to_string();
        let ack = parse_ws_place_order_response(&frame).unwrap();
        assert_eq!(ack.symbol, "BTCUSDT");
        assert_eq!(ack.order_id, 8_886_774);
        assert_eq!(ack.status, "NEW");
        assert_eq!(ack.order_type, "LIMIT");
        assert_eq!(ack.side, "BUY");
        assert_eq!(ack.position_side, "LONG");
    }

    #[test]
    fn non_200_parses_to_rejected_with_code_and_msg() {
        let frame = serde_json::json!({
            "id": "req-err",
            "status": 400,
            "error": {
                "code": -1111,
                "msg": "Precision is over the maximum defined for this asset."
            },
        })
        .to_string();
        let err = parse_ws_place_order_response(&frame).unwrap_err();
        assert!(matches!(
            err,
            PlaceOrderError::Rejected {
                code: -1111,
                msg: _
            }
        ));
        match err {
            PlaceOrderError::Rejected { msg, .. } => {
                assert_eq!(msg, "Precision is over the maximum defined for this asset.");
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    }

    #[derive(Clone)]
    struct MockWs {
        sent: Arc<Mutex<Vec<String>>>,
        inbound: Arc<Mutex<VecDeque<String>>>,
    }

    impl MockWs {
        fn with_inbound(frames: impl IntoIterator<Item = String>) -> Self {
            Self {
                sent: Arc::new(Mutex::new(Vec::new())),
                inbound: Arc::new(Mutex::new(frames.into_iter().collect())),
            }
        }
    }

    impl WsTextTransport for MockWs {
        async fn send_text(&self, text: &str) -> Result<(), WsTransportError> {
            self.sent.lock().expect("sent").push(text.to_string());
            Ok(())
        }

        async fn recv_text(&self) -> Result<String, WsTransportError> {
            self.inbound
                .lock()
                .expect("inbound")
                .pop_front()
                .ok_or_else(|| WsTransportError("no inbound frames".into()))
        }
    }

    fn ack_frame(id: &str, order_id: i64) -> String {
        serde_json::json!({
            "id": id,
            "status": 200,
            "result": {
                "symbol": "BTCUSDT",
                "orderId": order_id,
                "clientOrderId": "cid",
                "updateTime": 1,
                "price": "50000.00",
                "origQty": "0.01",
                "executedQty": "0",
                "status": "NEW",
                "side": "BUY",
                "type": "LIMIT",
                "positionSide": "LONG",
            }
        })
        .to_string()
    }

    #[tokio::test]
    async fn place_order_sends_signed_frame_and_parses_ack() {
        let transport = MockWs::with_inbound([ack_frame("usdm-ws-1", 8_886_774)]);
        let client = UsdmWsOrderClient::new(creds(), transport.clone());
        let ack = client.place_order(limit_request()).await.unwrap();
        assert_eq!(ack.order_id, 8_886_774);

        let sent = transport.sent.lock().expect("sent");
        assert_eq!(sent.len(), 1);
        let value: serde_json::Value = serde_json::from_str(&sent[0]).unwrap();
        assert_eq!(value["method"].as_str(), Some("order.place"));
        assert_eq!(value["params"]["apiKey"].as_str(), Some("test-key"));
        assert!(value["params"]["timestamp"].is_string());
        assert!(value["params"]["signature"].is_string());
        assert_eq!(value["params"]["type"].as_str(), Some("LIMIT"));
        assert_eq!(value["params"]["positionSide"].as_str(), Some("LONG"));
    }

    #[tokio::test]
    async fn out_of_order_inbound_frames_correlate_by_json_rpc_id() {
        let transport = MockWs::with_inbound([ack_frame("id-2", 2002), ack_frame("id-1", 1001)]);
        let client = UsdmWsOrderClient::new(creds(), transport);

        let first = client
            .place_order_with_id("id-1", limit_request())
            .await
            .unwrap();
        assert_eq!(first.order_id, 1001);

        let second = client
            .place_order_with_id(
                "id-2",
                PlaceOrderRequest::market("ETHUSDT", OrderSide::Sell, "1.0"),
            )
            .await
            .unwrap();
        assert_eq!(second.order_id, 2002);
        assert_eq!(second.symbol, "BTCUSDT");
    }

    #[tokio::test]
    async fn concurrent_places_correlate_when_second_ack_arrives_first() {
        let transport = MockWs::with_inbound([ack_frame("id-2", 2002), ack_frame("id-1", 1001)]);
        let client = UsdmWsOrderClient::new(creds(), transport);

        let (first, second) = tokio::join!(
            client.place_order_with_id("id-1", limit_request()),
            client.place_order_with_id(
                "id-2",
                PlaceOrderRequest::market("ETHUSDT", OrderSide::Sell, "1.0"),
            ),
        );
        assert_eq!(first.unwrap().order_id, 1001);
        assert_eq!(second.unwrap().order_id, 2002);
    }

    #[tokio::test]
    async fn demo_client_uses_demo_ws_api_url() {
        let transport = MockWs::with_inbound([]);
        let client = UsdmWsOrderClient::demo(creds(), transport);
        assert_eq!(client.ws_api_url, USDM_DEMO_WS_API_URL);
    }

    #[test]
    fn market_place_frame_has_type_and_quantity() {
        let request = PlaceOrderRequest::market("ethusdt", OrderSide::Sell, "1.5");
        let frame = build_order_place_frame(&creds(), "m1", &request).unwrap();
        let value: serde_json::Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(value["params"]["symbol"].as_str(), Some("ETHUSDT"));
        assert_eq!(value["params"]["side"].as_str(), Some("SELL"));
        assert_eq!(value["params"]["quantity"].as_str(), Some("1.5"));
        assert_eq!(value["params"]["type"].as_str(), Some("MARKET"));
        assert_eq!(value["params"]["positionSide"].as_str(), Some("BOTH"));
        assert!(value["params"].get("price").is_none());
    }
}
