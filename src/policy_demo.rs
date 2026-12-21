//! Guarded demo bridge from policy harness output to execution adapters.

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    env, fmt,
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use binance_spot_exec::{
    build_multiplexor as build_spot_multiplexor, ingest_user_data as ingest_spot_user_data,
    spot_depth_rest_url, AccountBook, ApiCredentials as SpotCredentials, BinanceSpotUserStream,
    NativeTlsTransport as SpotNativeTlsTransport, PlaceOrderError as SpotPlaceOrderError,
    PlaceOrderRequest as SpotPlaceOrderRequest, PlaceOrderResponse as SpotPlaceOrderResponse,
    SpotExecContext, SpotOrderClient, SpotOrderEgress, SpotUserEvent, SPOT_DEMO_MARKET_STREAM_URL,
    SPOT_DEMO_ORDER_BASE_URL, SPOT_DEMO_REST_BASE_URL,
};
use binance_usdm_exec::{
    build_multiplexor_with_context as build_usdm_multiplexor_with_context,
    ingest_user_data as ingest_usdm_user_data, usdm_depth_rest_url,
    ApiCredentials as UsdmCredentials, ListenKeyClient, ListenKeyError,
    NativeTlsTransport as UsdmNativeTlsTransport, PlaceOrderError as UsdmPlaceOrderError,
    PlaceOrderRequest as UsdmPlaceOrderRequest, PlaceOrderResponse as UsdmPlaceOrderResponse,
    UsdmExecContext, UsdmExecUpdate, UsdmOrderClient, UsdmOrderEgress, UsdmUserDataStream,
    USDM_DEMO_MARKET_STREAM_URL, USDM_DEMO_REST_BASE_URL,
};
use futures_util::{SinkExt, StreamExt};
use http::Uri;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::{timeout, Instant};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use trolly_gym::policy::DEFAULT_INVENTORY_DEADZONE;
use trolly_gym::{
    run_offline_policy_harness, Action, CheckpointOrHoldPolicy, DispatchSymbolPolicy, Env,
    EnvConfig, PolicyProvider,
};
use trolly_strategy::{
    envelope_message, parse_envelope, DepthUpdate, OrderOnlyEgress, PriceLevel, RecordingEgress,
    StreamEvent,
};
use trolly_stream::{Message, VenueEndpoints};

pub const DEFAULT_DEMO_ORDER_GUARD_VAR: &str = "RUN_BINANCE_DEMO_ORDERS";
pub const DEFAULT_DEMO_USER_DATA_TIMEOUT: Duration = Duration::from_secs(45);

type DemoWebSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoVenue {
    Spot,
    Usdm,
}

impl fmt::Display for DemoVenue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spot => f.write_str("spot"),
            Self::Usdm => f.write_str("usdm"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PolicyDemoConfig {
    pub venue: DemoVenue,
    pub symbol: String,
    /// All observation symbols (primary first). Empty means `symbol` only.
    pub observation_symbols: Vec<String>,
    /// Optional non-primary pair for `Action::dispatch` when the policy omits one.
    /// Default `None` keeps the first `--symbol` (WP-046 Gaussian path).
    pub dispatch_symbol: Option<String>,
    pub qty: String,
    pub window_frames: usize,
    pub max_steps: usize,
    pub execute_demo_orders: bool,
    pub demo_order_guard_var: String,
    pub client_order_id_prefix: String,
    pub wait_for_user_data: bool,
    pub user_data_timeout: Duration,
    /// Recorded tanh-Gaussian mean actions (`0.8,-0.8,0.1`). Quantized via WP-035.
    pub gaussian_mean_actions: Option<String>,
    /// Torch Gaussian ladder checkpoint dir (`microstructure/gaussian_mlp`).
    pub gaussian_checkpoint_dir: Option<String>,
    /// Optional ONNX Gaussian μ head (`[1, V×5] → [1]`). Requires `gym-ort`.
    pub onnx_gaussian_model_path: Option<String>,
    /// Deadzone for [`trolly_gym::Action::quantize_inventory`].
    pub inventory_hold_deadzone: f32,
    /// Captured depth JSON/NDJSON (normalized `StreamEvent` or Binance book).
    /// When unset, the runner feeds the synthetic fixture tape.
    pub captured_depth_json: Option<String>,
    /// Pre-parsed public depth frames from an injectable source (WP-042).
    /// Used when `captured_depth_json` is unset so a later live WS can reuse the hook.
    pub public_depth_messages: Option<Vec<Message>>,
    /// Connect to Binance public depth (demo market stream) matching `venue`.
    /// `--depth-json` / `captured_depth_json` still wins. Requires a bounded timeout.
    pub subscribe_public_depth: bool,
    /// Maximum time to collect subscribed public depth frames.
    pub public_depth_timeout: Duration,
    /// Optional REST-style depth snapshot JSON used to seed the local book
    /// before applying subscribed/injected `depthUpdate` diffs (WP-044).
    pub public_depth_snapshot_json: Option<String>,
    /// Captured user-data JSON/NDJSON reconciled before the harness Env drops.
    /// Same envelope as `--reconcile-user-data-json`.
    pub captured_user_data_json: Option<String>,
    /// Injected depth frames stepped after extra-symbol fill write-back.
    /// Same envelope as `--depth-json`. Unset keeps the harness ending at reconcile.
    pub continued_depth_json: Option<String>,
    /// Pre-parsed continued depth frames (tests / injectable tape).
    pub continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after continued-tape placement.
    /// Same envelope as `--reconcile-user-data-json`. Unset keeps first-tape reconcile only.
    pub continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after continued-tape live/mock fills.
    /// Same envelope as `--continued-depth-json`. Unset keeps the harness ending
    /// after the second wait (WP-061).
    pub second_continued_depth_json: Option<String>,
    /// Pre-parsed second-hop depth frames (tests / injectable tape).
    pub second_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after second-continued-tape placement.
    /// Same envelope as `--continued-user-data-json`. Unset keeps first-tape and
    /// first-continue reconcile only.
    pub second_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after second-continued-tape live/mock fills.
    /// Same envelope as `--second-continued-depth-json`. Unset keeps the harness
    /// ending after the third wait (WP-067).
    pub third_continued_depth_json: Option<String>,
    /// Pre-parsed third-hop depth frames (tests / injectable tape).
    pub third_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after third-continued-tape placement.
    /// Same envelope as `--second-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, and second-continue reconcile only.
    pub third_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after third-continued-tape live/mock fills.
    /// Same envelope as `--third-continued-depth-json`. Unset keeps the harness
    /// ending after the fourth wait (WP-073).
    pub fourth_continued_depth_json: Option<String>,
    /// Pre-parsed fourth-hop depth frames (tests / injectable tape).
    pub fourth_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after fourth-continued-tape placement.
    /// Same envelope as `--third-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, and third-continue reconcile only.
    pub fourth_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after fourth-continued-tape live/mock fills.
    /// Same envelope as `--fourth-continued-depth-json`. Unset keeps the harness
    /// ending after the fifth wait (WP-079).
    pub fifth_continued_depth_json: Option<String>,
    /// Pre-parsed fifth-hop depth frames (tests / injectable tape).
    pub fifth_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after fifth-continued-tape placement.
    /// Same envelope as `--fourth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, and fourth-continue reconcile only.
    pub fifth_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after fifth-continued-tape live/mock fills.
    /// Same envelope as `--fifth-continued-depth-json`. Unset keeps the harness
    /// ending after the sixth wait (WP-085).
    pub sixth_continued_depth_json: Option<String>,
    /// Pre-parsed sixth-hop depth frames (tests / injectable tape).
    pub sixth_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after sixth-continued-tape placement.
    /// Same envelope as `--fifth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue, and
    /// fifth-continue reconcile only.
    pub sixth_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after sixth-continued-tape live/mock fills.
    /// Same envelope as `--sixth-continued-depth-json`. Unset keeps the harness
    /// ending after the seventh wait (WP-091).
    pub seventh_continued_depth_json: Option<String>,
    /// Pre-parsed seventh-hop depth frames (tests / injectable tape).
    pub seventh_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after seventh-continued-tape placement.
    /// Same envelope as `--sixth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, and sixth-continue reconcile only.
    pub seventh_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after seventh-continued-tape live/mock fills.
    /// Same envelope as `--seventh-continued-depth-json`. Unset keeps the harness
    /// ending after the eighth wait (WP-097).
    pub eighth_continued_depth_json: Option<String>,
    /// Pre-parsed eighth-hop depth frames (tests / injectable tape).
    pub eighth_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after eighth-continued-tape placement.
    /// Same envelope as `--seventh-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, and seventh-continue reconcile only.
    pub eighth_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after eighth-continued-tape live/mock fills.
    /// Same envelope as `--eighth-continued-depth-json`. Unset keeps the harness
    /// ending after the ninth wait (WP-103).
    pub ninth_continued_depth_json: Option<String>,
    /// Pre-parsed ninth-hop depth frames (tests / injectable tape).
    pub ninth_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after ninth-continued-tape placement.
    /// Same envelope as `--eighth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, and eighth-continue
    /// reconcile only.
    pub ninth_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after ninth-continued-tape live/mock fills.
    /// Same envelope as `--ninth-continued-depth-json`. Unset keeps the harness
    /// ending after the tenth wait (WP-109).
    pub tenth_continued_depth_json: Option<String>,
    /// Pre-parsed tenth-hop depth frames (tests / injectable tape).
    pub tenth_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after tenth-continued-tape placement.
    /// Same envelope as `--ninth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// and ninth-continue reconcile only.
    pub tenth_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after tenth-continued-tape live/mock fills.
    /// Same envelope as `--tenth-continued-depth-json`. Unset keeps the harness
    /// ending after the eleventh wait (WP-115).
    pub eleventh_continued_depth_json: Option<String>,
    /// Pre-parsed eleventh-hop depth frames (tests / injectable tape).
    pub eleventh_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after eleventh-continued-tape placement.
    /// Same envelope as `--tenth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, and tenth-continue reconcile only.
    pub eleventh_continued_user_data_json: Option<String>,
    /// Injected depth frames stepped after eleventh-continued-tape live/mock fills.
    /// Same envelope as `--eleventh-continued-depth-json`. Unset keeps the harness
    /// ending after the twelfth wait (WP-121).
    pub twelfth_continued_depth_json: Option<String>,
    /// Pre-parsed twelfth-hop depth frames (tests / injectable tape).
    pub twelfth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twelfth-continued-tape live/mock fills.
    /// Same envelope as `--twelfth-continued-depth-json`. Unset keeps the harness
    /// ending after the thirteenth wait (WP-127).
    pub thirteenth_continued_depth_json: Option<String>,
    /// Pre-parsed thirteenth-hop depth frames (tests / injectable tape).
    pub thirteenth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after thirteenth-continued-tape live/mock fills.
    /// Same envelope as `--thirteenth-continued-depth-json`. Unset keeps the harness
    /// ending after the fourteenth wait (WP-133).
    pub fourteenth_continued_depth_json: Option<String>,
    /// Pre-parsed fourteenth-hop depth frames (tests / injectable tape).
    pub fourteenth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after fourteenth-continued-tape live/mock fills.
    /// Same envelope as `--fourteenth-continued-depth-json`. Unset keeps the harness
    /// ending after the fifteenth wait (WP-139).
    pub fifteenth_continued_depth_json: Option<String>,
    /// Pre-parsed fifteenth-hop depth frames (tests / injectable tape).
    pub fifteenth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after fifteenth-continued-tape live/mock fills.
    /// Same envelope as `--fifteenth-continued-depth-json`. Unset keeps the harness
    /// ending after the sixteenth wait (WP-145).
    pub sixteenth_continued_depth_json: Option<String>,
    /// Pre-parsed sixteenth-hop depth frames (tests / injectable tape).
    pub sixteenth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after sixteenth-continued-tape live/mock fills.
    /// Same envelope as `--sixteenth-continued-depth-json`. Unset keeps the harness
    /// ending after the seventeenth wait (WP-151).
    pub seventeenth_continued_depth_json: Option<String>,
    /// Pre-parsed seventeenth-hop depth frames (tests / injectable tape).
    pub seventeenth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after seventeenth-continued-tape live/mock fills.
    /// Same envelope as `--seventeenth-continued-depth-json`. Unset keeps the harness
    /// ending after the eighteenth wait (WP-157).
    pub eighteenth_continued_depth_json: Option<String>,
    /// Pre-parsed eighteenth-hop depth frames (tests / injectable tape).
    pub eighteenth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after eighteenth-continued-tape live/mock fills.
    /// Same envelope as `--eighteenth-continued-depth-json`. Unset keeps the harness
    /// ending after the nineteenth wait (WP-163).
    pub nineteenth_continued_depth_json: Option<String>,
    /// Pre-parsed nineteenth-hop depth frames (tests / injectable tape).
    pub nineteenth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after nineteenth-continued-tape live/mock fills.
    /// Same envelope as `--nineteenth-continued-depth-json`. Unset keeps the harness
    /// ending after the twentieth wait (WP-169).
    pub twentieth_continued_depth_json: Option<String>,
    /// Pre-parsed twentieth-hop depth frames (tests / injectable tape).
    pub twentieth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twentieth-continued-tape live/mock fills.
    /// Same envelope as `--twentieth-continued-depth-json`. Unset keeps the harness
    /// ending after the twenty-first wait (WP-175).
    pub twenty_first_continued_depth_json: Option<String>,
    /// Pre-parsed twenty-first-hop depth frames (tests / injectable tape).
    pub twenty_first_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twenty-first-continued-tape live/mock fills.
    /// Same envelope as `--twenty-first-continued-depth-json`. Unset keeps the harness
    /// ending after the twenty-second wait (WP-181).
    pub twenty_second_continued_depth_json: Option<String>,
    /// Pre-parsed twenty-second-hop depth frames (tests / injectable tape).
    pub twenty_second_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twenty-second-continued-tape live/mock fills.
    /// Same envelope as `--twenty-second-continued-depth-json`. Unset keeps the harness
    /// ending after the twenty-third wait (WP-187).
    pub twenty_third_continued_depth_json: Option<String>,
    /// Pre-parsed twenty-third-hop depth frames (tests / injectable tape).
    pub twenty_third_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twenty-third-continued-tape live/mock fills.
    /// Same envelope as `--twenty-third-continued-depth-json`. Unset keeps the harness
    /// ending after the twenty-fourth wait (WP-193).
    pub twenty_fourth_continued_depth_json: Option<String>,
    /// Pre-parsed twenty-fourth-hop depth frames (tests / injectable tape).
    pub twenty_fourth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twenty-fourth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-fourth-continued-depth-json`. Unset keeps the harness
    /// ending after the twenty-fifth wait (WP-199).
    pub twenty_fifth_continued_depth_json: Option<String>,
    /// Pre-parsed twenty-fifth-hop depth frames (tests / injectable tape).
    pub twenty_fifth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twenty-fifth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-fifth-continued-depth-json`. Unset keeps the harness
    /// ending after the twenty-sixth wait (WP-205).
    pub twenty_sixth_continued_depth_json: Option<String>,
    /// Pre-parsed twenty-sixth-hop depth frames (tests / injectable tape).
    pub twenty_sixth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twenty-sixth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-sixth-continued-depth-json`. Unset keeps the harness
    /// ending after the twenty-seventh wait (WP-211).
    pub twenty_seventh_continued_depth_json: Option<String>,
    /// Pre-parsed twenty-seventh-hop depth frames (tests / injectable tape).
    pub twenty_seventh_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twenty-seventh-continued-tape live/mock fills.
    /// Same envelope as `--twenty-seventh-continued-depth-json`. Unset keeps the harness
    /// ending after the twenty-eighth wait (WP-217).
    pub twenty_eighth_continued_depth_json: Option<String>,
    /// Pre-parsed twenty-eighth-hop depth frames (tests / injectable tape).
    pub twenty_eighth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twenty-eighth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-eighth-continued-depth-json`. Unset keeps the harness
    /// ending after the twenty-ninth wait (WP-223).
    pub twenty_ninth_continued_depth_json: Option<String>,
    /// Pre-parsed twenty-ninth-hop depth frames (tests / injectable tape).
    pub twenty_ninth_continued_depth_messages: Option<Vec<Message>>,
    /// Injected depth frames stepped after twenty-ninth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-ninth-continued-depth-json`. Unset keeps the harness
    /// ending after the thirtieth wait (WP-229).
    pub thirtieth_continued_depth_json: Option<String>,
    /// Pre-parsed thirtieth-hop depth frames (tests / injectable tape).
    pub thirtieth_continued_depth_messages: Option<Vec<Message>>,
    /// Captured user-data JSON/NDJSON matched after twenty-second-continued-tape placement.
    /// Same envelope as `--twenty-first-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue,
    /// nineteenth-continue, twentieth-continue, and twenty-first-continue
    /// reconcile only.
    pub twenty_second_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twenty-third-continued-tape placement.
    /// Same envelope as `--twenty-second-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue,
    /// nineteenth-continue, twentieth-continue, twenty-first-continue, and
    /// twenty-second-continue reconcile only.
    pub twenty_third_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twenty-fourth-continued-tape placement.
    /// Same envelope as `--twenty-third-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue,
    /// nineteenth-continue, twentieth-continue, twenty-first-continue,
    /// twenty-second-continue, and twenty-third-continue reconcile only.
    pub twenty_fourth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twenty-fifth-continued-tape placement.
    /// Same envelope as `--twenty-fourth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue,
    /// nineteenth-continue, twentieth-continue, twenty-first-continue,
    /// twenty-second-continue, twenty-third-continue, and twenty-fourth-continue
    /// reconcile only.
    pub twenty_fifth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twenty-sixth-continued-tape placement.
    /// Same envelope as `--twenty-fifth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue,
    /// nineteenth-continue, twentieth-continue, twenty-first-continue,
    /// twenty-second-continue, twenty-third-continue, twenty-fourth-continue,
    /// and twenty-fifth-continue reconcile only.
    pub twenty_sixth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twenty-seventh-continued-tape placement.
    /// Same envelope as `--twenty-sixth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue,
    /// nineteenth-continue, twentieth-continue, twenty-first-continue,
    /// twenty-second-continue, twenty-third-continue, twenty-fourth-continue,
    /// twenty-fifth-continue, and twenty-sixth-continue reconcile only.
    pub twenty_seventh_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twenty-eighth-continued-tape placement.
    /// Same envelope as `--twenty-seventh-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue,
    /// nineteenth-continue, twentieth-continue, twenty-first-continue,
    /// twenty-second-continue, twenty-third-continue, twenty-fourth-continue,
    /// twenty-fifth-continue, twenty-sixth-continue, and twenty-seventh-continue
    /// reconcile only.
    pub twenty_eighth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twenty-ninth-continued-tape placement.
    /// Same envelope as `--twenty-eighth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue,
    /// nineteenth-continue, twentieth-continue, twenty-first-continue,
    /// twenty-second-continue, twenty-third-continue, twenty-fourth-continue,
    /// twenty-fifth-continue, twenty-sixth-continue, twenty-seventh-continue,
    /// and twenty-eighth-continue reconcile only.
    pub twenty_ninth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twenty-first-continued-tape placement.
    /// Same envelope as `--twentieth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue,
    /// nineteenth-continue, and twentieth-continue reconcile only.
    pub twenty_first_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after sixteenth-continued-tape placement.
    /// Same envelope as `--fifteenth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, and fifteenth-continue
    /// reconcile only.
    pub sixteenth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after seventeenth-continued-tape placement.
    /// Same envelope as `--sixteenth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue, and
    /// sixteenth-continue reconcile only.
    pub seventeenth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after eighteenth-continued-tape placement.
    /// Same envelope as `--seventeenth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, and seventeenth-continue reconcile only.
    pub eighteenth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after nineteenth-continued-tape placement.
    /// Same envelope as `--eighteenth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, and eighteenth-continue
    /// reconcile only.
    pub nineteenth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twentieth-continued-tape placement.
    /// Same envelope as `--nineteenth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, fourteenth-continue, fifteenth-continue,
    /// sixteenth-continue, seventeenth-continue, eighteenth-continue, and
    /// nineteenth-continue reconcile only.
    pub twentieth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after twelfth-continued-tape placement.
    /// Same envelope as `--eleventh-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, and eleventh-continue reconcile only.
    pub twelfth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after thirteenth-continued-tape placement.
    /// Same envelope as `--twelfth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, and twelfth-continue
    /// reconcile only.
    pub thirteenth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after fourteenth-continued-tape placement.
    /// Same envelope as `--thirteenth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// and thirteenth-continue reconcile only.
    pub fourteenth_continued_user_data_json: Option<String>,
    /// Captured user-data JSON/NDJSON matched after fifteenth-continued-tape placement.
    /// Same envelope as `--fourteenth-continued-user-data-json`. Unset keeps first-tape,
    /// first-continue, second-continue, third-continue, fourth-continue,
    /// fifth-continue, sixth-continue, seventh-continue, eighth-continue,
    /// ninth-continue, tenth-continue, eleventh-continue, twelfth-continue,
    /// thirteenth-continue, and fourteenth-continue reconcile only.
    pub fifteenth_continued_user_data_json: Option<String>,
    /// Use the WP-032 `V×5` ladder so continued extra-symbol `q` is visible.
    /// Default false keeps Hold / 3-logit on 7-D stream frames.
    pub use_ladder_observation: bool,
}

impl PolicyDemoConfig {
    pub fn new(venue: DemoVenue, symbol: impl Into<String>) -> Self {
        let observation_symbols = parse_policy_demo_symbols(&symbol.into());
        let symbol = observation_symbols
            .first()
            .cloned()
            .unwrap_or_else(|| "BTCUSDT".into());
        Self {
            venue,
            symbol,
            observation_symbols,
            dispatch_symbol: None,
            qty: "0.01".into(),
            window_frames: 1,
            max_steps: 3,
            execute_demo_orders: false,
            demo_order_guard_var: DEFAULT_DEMO_ORDER_GUARD_VAR.into(),
            client_order_id_prefix: "trolly-demo".into(),
            wait_for_user_data: false,
            user_data_timeout: DEFAULT_DEMO_USER_DATA_TIMEOUT,
            gaussian_mean_actions: None,
            gaussian_checkpoint_dir: None,
            onnx_gaussian_model_path: None,
            inventory_hold_deadzone: DEFAULT_INVENTORY_DEADZONE,
            captured_depth_json: None,
            public_depth_messages: None,
            subscribe_public_depth: false,
            public_depth_timeout: Duration::ZERO,
            public_depth_snapshot_json: None,
            captured_user_data_json: None,
            continued_depth_json: None,
            continued_depth_messages: None,
            continued_user_data_json: None,
            second_continued_depth_json: None,
            second_continued_depth_messages: None,
            second_continued_user_data_json: None,
            third_continued_depth_json: None,
            third_continued_depth_messages: None,
            third_continued_user_data_json: None,
            fourth_continued_depth_json: None,
            fourth_continued_depth_messages: None,
            fourth_continued_user_data_json: None,
            fifth_continued_depth_json: None,
            fifth_continued_depth_messages: None,
            fifth_continued_user_data_json: None,
            sixth_continued_depth_json: None,
            sixth_continued_depth_messages: None,
            sixth_continued_user_data_json: None,
            seventh_continued_depth_json: None,
            seventh_continued_depth_messages: None,
            seventh_continued_user_data_json: None,
            eighth_continued_depth_json: None,
            eighth_continued_depth_messages: None,
            eighth_continued_user_data_json: None,
            ninth_continued_depth_json: None,
            ninth_continued_depth_messages: None,
            ninth_continued_user_data_json: None,
            tenth_continued_depth_json: None,
            tenth_continued_depth_messages: None,
            tenth_continued_user_data_json: None,
            eleventh_continued_depth_json: None,
            eleventh_continued_depth_messages: None,
            eleventh_continued_user_data_json: None,
            twelfth_continued_depth_json: None,
            twelfth_continued_depth_messages: None,
            twelfth_continued_user_data_json: None,
            thirteenth_continued_depth_json: None,
            thirteenth_continued_depth_messages: None,
            thirteenth_continued_user_data_json: None,
            fourteenth_continued_depth_json: None,
            fourteenth_continued_depth_messages: None,
            fourteenth_continued_user_data_json: None,
            fifteenth_continued_depth_json: None,
            fifteenth_continued_depth_messages: None,
            fifteenth_continued_user_data_json: None,
            sixteenth_continued_depth_json: None,
            sixteenth_continued_depth_messages: None,
            sixteenth_continued_user_data_json: None,
            seventeenth_continued_depth_json: None,
            seventeenth_continued_depth_messages: None,
            seventeenth_continued_user_data_json: None,
            eighteenth_continued_depth_json: None,
            eighteenth_continued_depth_messages: None,
            eighteenth_continued_user_data_json: None,
            nineteenth_continued_depth_json: None,
            nineteenth_continued_depth_messages: None,
            nineteenth_continued_user_data_json: None,
            twentieth_continued_depth_json: None,
            twentieth_continued_depth_messages: None,
            twenty_first_continued_depth_json: None,
            twenty_first_continued_depth_messages: None,
            twenty_second_continued_depth_json: None,
            twenty_second_continued_depth_messages: None,
            twenty_third_continued_depth_json: None,
            twenty_third_continued_depth_messages: None,
            twenty_fourth_continued_depth_json: None,
            twenty_fourth_continued_depth_messages: None,
            twenty_fifth_continued_depth_json: None,
            twenty_fifth_continued_depth_messages: None,
            twenty_sixth_continued_depth_json: None,
            twenty_sixth_continued_depth_messages: None,
            twenty_seventh_continued_depth_json: None,
            twenty_seventh_continued_depth_messages: None,
            twenty_eighth_continued_depth_json: None,
            twenty_eighth_continued_depth_messages: None,
            twenty_ninth_continued_depth_json: None,
            twenty_ninth_continued_depth_messages: None,
            thirtieth_continued_depth_json: None,
            thirtieth_continued_depth_messages: None,
            twenty_second_continued_user_data_json: None,
            twenty_third_continued_user_data_json: None,
            twenty_fourth_continued_user_data_json: None,
            twenty_fifth_continued_user_data_json: None,
            twenty_sixth_continued_user_data_json: None,
            twenty_seventh_continued_user_data_json: None,
            twenty_eighth_continued_user_data_json: None,
            twenty_ninth_continued_user_data_json: None,
            twenty_first_continued_user_data_json: None,
            twentieth_continued_user_data_json: None,
            use_ladder_observation: false,
        }
    }

    /// Primary dispatch symbol first, then extra observation symbols.
    pub fn all_symbols(&self) -> Vec<String> {
        if self.observation_symbols.len() > 1 {
            self.observation_symbols.clone()
        } else if self.observation_symbols.len() == 1 {
            self.observation_symbols.clone()
        } else {
            vec![self.symbol.clone()]
        }
    }

    pub fn display_symbols(&self) -> String {
        self.all_symbols().join(",")
    }

    /// Pin Buy/Sell onto a tracked observation pair. Appends the name to
    /// `--symbol` extras when missing so that book's depth can join Env.
    ///
    /// Qty stays `--qty`. Side stays the policy `Action`. Unset keeps the
    /// primary pair so Gaussian `V×5` load-and-dispatch is unchanged.
    pub fn set_dispatch_symbol(&mut self, symbol: impl Into<String>) {
        let trimmed = symbol.into();
        let trimmed = trimmed.trim();
        if trimmed.is_empty() {
            self.dispatch_symbol = None;
            return;
        }
        if !self
            .all_symbols()
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            self.observation_symbols = {
                let mut symbols = self.all_symbols();
                symbols.push(trimmed.to_string());
                symbols
            };
        }
        self.dispatch_symbol = Some(trimmed.to_string());
    }
}

/// Split `--symbol BTCUSDT,ETHUSDT` into unique pairs (primary first).
pub fn parse_policy_demo_symbols(input: &str) -> Vec<String> {
    let mut symbols = Vec::new();
    for part in input.split([',', ';']) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if symbols
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            continue;
        }
        symbols.push(trimmed.to_string());
    }
    symbols
}

#[derive(Debug, Clone)]
pub struct PolicyDemoReport {
    pub venue: DemoVenue,
    /// Default dispatch / inventory pair and user-stream reconcile key.
    pub symbol: String,
    /// All observation symbols (primary first). Used for display only.
    pub observation_symbols: Vec<String>,
    /// Pair actually used by `Action::dispatch` when a policy or `--dispatch-symbol` pins one.
    pub dispatch_symbol: String,
    pub policy_source: String,
    pub depth_source: String,
    pub steps: usize,
    pub execute_demo_orders: bool,
    pub placed_orders: usize,
    pub receipts: Vec<PolicyDemoReceipt>,
    pub reconciliations: Vec<PolicyDemoReconciliation>,
    /// Extra-pair inventory after WP-051 fill write-back. Primary stays empty.
    pub extra_symbol_inventory: Vec<PolicyDemoSymbolInventory>,
    /// Env steps taken on the post-fill continued depth tape (WP-055).
    pub continued_steps: usize,
    /// Observation the continued tape handed `PolicyProvider::act` (last step).
    pub continued_observation: Vec<f32>,
    /// Env steps taken after continued-tape live/mock fills (WP-062).
    pub second_continued_steps: usize,
    /// Observation the second continued tape handed `PolicyProvider::act`.
    pub second_continued_observation: Vec<f32>,
    /// Env steps taken after second-continued-tape live/mock fills (WP-068).
    pub third_continued_steps: usize,
    /// Observation the third continued tape handed `PolicyProvider::act`.
    pub third_continued_observation: Vec<f32>,
    /// Env steps taken after third-continued-tape live/mock fills (WP-074).
    pub fourth_continued_steps: usize,
    /// Observation the fourth continued tape handed `PolicyProvider::act`.
    pub fourth_continued_observation: Vec<f32>,
    /// Env steps taken after fourth-continued-tape live/mock fills (WP-080).
    pub fifth_continued_steps: usize,
    /// Observation the fifth continued tape handed `PolicyProvider::act`.
    pub fifth_continued_observation: Vec<f32>,
    /// Env steps taken after fifth-continued-tape live/mock fills (WP-086).
    pub sixth_continued_steps: usize,
    /// Observation the sixth continued tape handed `PolicyProvider::act`.
    pub sixth_continued_observation: Vec<f32>,
    /// Env steps taken after sixth-continued-tape live/mock fills (WP-092).
    pub seventh_continued_steps: usize,
    /// Observation the seventh continued tape handed `PolicyProvider::act`.
    pub seventh_continued_observation: Vec<f32>,
    /// Env steps taken after seventh-continued-tape live/mock fills (WP-098).
    pub eighth_continued_steps: usize,
    /// Observation the eighth continued tape handed `PolicyProvider::act`.
    pub eighth_continued_observation: Vec<f32>,
    /// Env steps taken after eighth-continued-tape live/mock fills (WP-104).
    pub ninth_continued_steps: usize,
    /// Observation the ninth continued tape handed `PolicyProvider::act`.
    pub ninth_continued_observation: Vec<f32>,
    /// Env steps taken after ninth-continued-tape live/mock fills (WP-110).
    pub tenth_continued_steps: usize,
    /// Observation the tenth continued tape handed `PolicyProvider::act`.
    pub tenth_continued_observation: Vec<f32>,
    /// Env steps taken after tenth-continued-tape live/mock fills (WP-116).
    pub eleventh_continued_steps: usize,
    /// Observation the eleventh continued tape handed `PolicyProvider::act`.
    pub eleventh_continued_observation: Vec<f32>,
    /// Env steps taken after eleventh-continued-tape live/mock fills (WP-122).
    pub twelfth_continued_steps: usize,
    /// Observation the twelfth continued tape handed `PolicyProvider::act`.
    pub twelfth_continued_observation: Vec<f32>,
    /// Env steps taken after twelfth-continued-tape live/mock fills (WP-128).
    pub thirteenth_continued_steps: usize,
    /// Observation the thirteenth continued tape handed `PolicyProvider::act`.
    pub thirteenth_continued_observation: Vec<f32>,
    /// Env steps taken after thirteenth-continued-tape live/mock fills (WP-134).
    pub fourteenth_continued_steps: usize,
    /// Observation the fourteenth continued tape handed `PolicyProvider::act`.
    pub fourteenth_continued_observation: Vec<f32>,
    /// Env steps taken after fourteenth-continued-tape live/mock fills (WP-140).
    pub fifteenth_continued_steps: usize,
    /// Observation the fifteenth continued tape handed `PolicyProvider::act`.
    pub fifteenth_continued_observation: Vec<f32>,
    /// Env steps taken after fifteenth-continued-tape live/mock fills (WP-146).
    pub sixteenth_continued_steps: usize,
    /// Observation the sixteenth continued tape handed `PolicyProvider::act`.
    pub sixteenth_continued_observation: Vec<f32>,
    /// Env steps taken after sixteenth-continued-tape live/mock fills (WP-152).
    pub seventeenth_continued_steps: usize,
    /// Observation the seventeenth continued tape handed `PolicyProvider::act`.
    pub seventeenth_continued_observation: Vec<f32>,
    /// Env steps taken after seventeenth-continued-tape live/mock fills (WP-158).
    pub eighteenth_continued_steps: usize,
    /// Observation the eighteenth continued tape handed `PolicyProvider::act`.
    pub eighteenth_continued_observation: Vec<f32>,
    /// Env steps taken after eighteenth-continued-tape live/mock fills (WP-164).
    pub nineteenth_continued_steps: usize,
    /// Observation the nineteenth continued tape handed `PolicyProvider::act`.
    pub nineteenth_continued_observation: Vec<f32>,
    /// Env steps taken after nineteenth-continued-tape live/mock fills (WP-170).
    pub twentieth_continued_steps: usize,
    /// Observation the twentieth continued tape handed `PolicyProvider::act`.
    pub twentieth_continued_observation: Vec<f32>,
    /// Env steps taken after twentieth-continued-tape live/mock fills (WP-176).
    pub twenty_first_continued_steps: usize,
    /// Observation the twenty-first continued tape handed `PolicyProvider::act`.
    pub twenty_first_continued_observation: Vec<f32>,
    /// Env steps taken after twenty-first-continued-tape live/mock fills (WP-182).
    pub twenty_second_continued_steps: usize,
    /// Observation the twenty-second continued tape handed `PolicyProvider::act`.
    pub twenty_second_continued_observation: Vec<f32>,
    /// Env steps taken after twenty-second-continued-tape live/mock fills (WP-188).
    pub twenty_third_continued_steps: usize,
    /// Observation the twenty-third continued tape handed `PolicyProvider::act`.
    pub twenty_third_continued_observation: Vec<f32>,
    /// Env steps taken after twenty-third-continued-tape live/mock fills (WP-194).
    pub twenty_fourth_continued_steps: usize,
    /// Observation the twenty-fourth continued tape handed `PolicyProvider::act`.
    pub twenty_fourth_continued_observation: Vec<f32>,
    /// Env steps taken after twenty-fourth-continued-tape live/mock fills (WP-200).
    pub twenty_fifth_continued_steps: usize,
    /// Observation the twenty-fifth continued tape handed `PolicyProvider::act`.
    pub twenty_fifth_continued_observation: Vec<f32>,
    /// Env steps taken after twenty-fifth-continued-tape live/mock fills (WP-206).
    pub twenty_sixth_continued_steps: usize,
    /// Observation the twenty-sixth continued tape handed `PolicyProvider::act`.
    pub twenty_sixth_continued_observation: Vec<f32>,
    /// Env steps taken after twenty-sixth-continued-tape live/mock fills (WP-212).
    pub twenty_seventh_continued_steps: usize,
    /// Observation the twenty-seventh continued tape handed `PolicyProvider::act`.
    pub twenty_seventh_continued_observation: Vec<f32>,
    /// Env steps taken after twenty-seventh-continued-tape live/mock fills (WP-218).
    pub twenty_eighth_continued_steps: usize,
    /// Observation the twenty-eighth continued tape handed `PolicyProvider::act`.
    pub twenty_eighth_continued_observation: Vec<f32>,
    /// Env steps taken after twenty-eighth-continued-tape live/mock fills (WP-224).
    pub twenty_ninth_continued_steps: usize,
    /// Observation the twenty-ninth continued tape handed `PolicyProvider::act`.
    pub twenty_ninth_continued_observation: Vec<f32>,
    /// Env steps taken after twenty-ninth-continued-tape live/mock fills (WP-230).
    pub thirtieth_continued_steps: usize,
    /// Observation the thirtieth continued tape handed `PolicyProvider::act`.
    pub thirtieth_continued_observation: Vec<f32>,
    pub orders: PolicyDemoOrders,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDemoSymbolInventory {
    pub symbol: String,
    pub position: i8,
}

impl PolicyDemoReport {
    pub fn order_count(&self) -> usize {
        self.orders.len()
    }

    pub fn display_symbols(&self) -> String {
        if self.observation_symbols.len() > 1 {
            self.observation_symbols.join(",")
        } else {
            self.symbol.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDemoReceipt {
    pub venue: DemoVenue,
    pub symbol: String,
    pub order_id: i64,
    pub client_order_id: String,
    pub status: String,
    pub side: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDemoReconciliation {
    pub venue: DemoVenue,
    pub symbol: String,
    pub order_id: i64,
    pub client_order_id: String,
    pub status: String,
    pub side: String,
    pub terminal: bool,
}

#[derive(Debug, Clone)]
pub enum PolicyDemoOrders {
    Spot(Vec<SpotPlaceOrderRequest>),
    Usdm(Vec<UsdmPlaceOrderRequest>),
}

impl PolicyDemoOrders {
    pub fn len(&self) -> usize {
        match self {
            Self::Spot(orders) => orders.len(),
            Self::Usdm(orders) => orders.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug)]
pub enum PolicyDemoError {
    MissingDemoOrderGuard { var: String },
    MissingDemoCredentials,
    Harness(String),
    DepthInput(String),
    ReconciliationInput(String),
    LiveReconciliation(String),
    SpotPlaceOrder(SpotPlaceOrderError),
    UsdmPlaceOrder(UsdmPlaceOrderError),
}

impl fmt::Display for PolicyDemoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingDemoOrderGuard { var } => {
                write!(f, "refusing demo order placement: set {var}=1")
            }
            Self::MissingDemoCredentials => write!(
                f,
                "missing demo credentials: set DEMO_BINANCE_KEY and DEMO_BINANCE_SECRET"
            ),
            Self::Harness(err) => write!(f, "policy demo harness failed: {err}"),
            Self::DepthInput(err) => write!(f, "policy demo depth input failed: {err}"),
            Self::ReconciliationInput(err) => {
                write!(f, "policy demo reconciliation input failed: {err}")
            }
            Self::LiveReconciliation(err) => {
                write!(f, "policy demo live reconciliation failed: {err}")
            }
            Self::SpotPlaceOrder(err) => write!(f, "spot demo order placement failed: {err}"),
            Self::UsdmPlaceOrder(err) => write!(f, "USDM demo order placement failed: {err}"),
        }
    }
}

impl std::error::Error for PolicyDemoError {}

#[derive(Debug, Clone)]
struct DemoCredentials {
    api_key: String,
    secret_key: String,
}

impl DemoCredentials {
    fn from_env() -> Result<Self, PolicyDemoError> {
        let api_key =
            env::var("DEMO_BINANCE_KEY").map_err(|_| PolicyDemoError::MissingDemoCredentials)?;
        let secret_key =
            env::var("DEMO_BINANCE_SECRET").map_err(|_| PolicyDemoError::MissingDemoCredentials)?;
        Ok(Self {
            api_key,
            secret_key,
        })
    }
}

pub async fn run_policy_demo(
    config: PolicyDemoConfig,
) -> Result<PolicyDemoReport, PolicyDemoError> {
    let (policy, policy_source) = load_policy(&config);
    if should_subscribe_public_depth(&config) {
        ensure_public_depth_subscribe_config(&config)?;
        let venue = config.venue;
        let symbols = config.all_symbols();
        let max_steps = config.max_steps;
        let timeout = config.public_depth_timeout;
        return run_policy_demo_with_public_depth(config, &policy, policy_source, move || {
            let symbols = symbols;
            async move {
                subscribe_binance_public_depth_symbols(venue, &symbols, max_steps, timeout).await
            }
        })
        .await;
    }
    run_policy_demo_with_policy(config, &policy, policy_source).await
}

/// Run the demo harness with frames from an injectable public-depth source.
///
/// `--depth-json` still wins when `captured_depth_json` is set. The source is
/// the hook a later live/demo WebSocket should call.
pub async fn run_policy_demo_with_public_depth<P, S, Fut>(
    mut config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    source: S,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
    S: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<Message>, PolicyDemoError>>,
{
    ensure_public_depth_subscribe_config(&config)?;
    let messages = source().await?;
    if messages.is_empty() {
        return Err(PolicyDemoError::DepthInput(
            "public depth source returned no frames".into(),
        ));
    }
    config.public_depth_messages = Some(messages);
    run_policy_demo_with_policy(config, policy, policy_source).await
}

pub async fn run_policy_demo_with_policy<P>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
{
    ensure_live_reconciliation_config(&config)?;
    ensure_public_depth_subscribe_config(&config)?;

    let credentials = if config.execute_demo_orders {
        ensure_demo_order_guard(&config.demo_order_guard_var)?;
        Some(DemoCredentials::from_env()?)
    } else {
        None
    };

    match config.venue {
        DemoVenue::Spot => {
            run_spot_policy_demo(config, policy, policy_source.into(), credentials).await
        }
        DemoVenue::Usdm => {
            run_usdm_policy_demo(config, policy, policy_source.into(), credentials).await
        }
    }
}

async fn run_spot_policy_demo<P>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: String,
    credentials: Option<DemoCredentials>,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
{
    let (spot_egress, mut rx) = SpotOrderEgress::channel();
    let (mut env, steps) =
        run_env_policy_harness(&config, OrderOnlyEgress::new(spot_egress), policy)?;
    let mut orders = drain_spot_orders(&mut rx);
    assign_spot_client_order_ids(&mut orders, &config.client_order_id_prefix);

    let (receipts, mut live_socket) = if let Some(ref credentials) = credentials {
        let live_socket = if config.wait_for_user_data {
            Some(prepare_spot_live_user_data(credentials, config.user_data_timeout).await?)
        } else {
            None
        };
        (
            place_spot_demo_orders(credentials.clone(), &orders).await?,
            live_socket,
        )
    } else {
        (Vec::new(), None)
    };

    let depth_source = policy_demo_depth_source_label(&config).to_string();
    let mut report = PolicyDemoReport {
        venue: DemoVenue::Spot,
        symbol: config.symbol.clone(),
        observation_symbols: config.all_symbols(),
        dispatch_symbol: policy_demo_dispatch_symbol(&config),
        policy_source,
        depth_source,
        steps,
        execute_demo_orders: config.execute_demo_orders,
        placed_orders: receipts.len(),
        receipts,
        reconciliations: Vec::new(),
        extra_symbol_inventory: Vec::new(),
        continued_steps: 0,
        continued_observation: Vec::new(),
        second_continued_steps: 0,
        second_continued_observation: Vec::new(),
        third_continued_steps: 0,
        third_continued_observation: Vec::new(),
        fourth_continued_steps: 0,
        fourth_continued_observation: Vec::new(),
        fifth_continued_steps: 0,
        fifth_continued_observation: Vec::new(),
        sixth_continued_steps: 0,
        sixth_continued_observation: Vec::new(),
        seventh_continued_steps: 0,
        seventh_continued_observation: Vec::new(),
        eighth_continued_steps: 0,
        eighth_continued_observation: Vec::new(),
        ninth_continued_steps: 0,
        ninth_continued_observation: Vec::new(),
        tenth_continued_steps: 0,
        tenth_continued_observation: Vec::new(),
        eleventh_continued_steps: 0,
        eleventh_continued_observation: Vec::new(),
        twelfth_continued_steps: 0,
        twelfth_continued_observation: Vec::new(),
        thirteenth_continued_steps: 0,
        thirteenth_continued_observation: Vec::new(),
        fourteenth_continued_steps: 0,
        fourteenth_continued_observation: Vec::new(),
        fifteenth_continued_steps: 0,
        fifteenth_continued_observation: Vec::new(),
        sixteenth_continued_steps: 0,
        sixteenth_continued_observation: Vec::new(),
        seventeenth_continued_steps: 0,
        seventeenth_continued_observation: Vec::new(),
        eighteenth_continued_steps: 0,
        eighteenth_continued_observation: Vec::new(),
        nineteenth_continued_steps: 0,
        nineteenth_continued_observation: Vec::new(),
        twentieth_continued_steps: 0,
        twentieth_continued_observation: Vec::new(),
        twenty_first_continued_steps: 0,
        twenty_first_continued_observation: Vec::new(),
        twenty_second_continued_steps: 0,
        twenty_second_continued_observation: Vec::new(),
        twenty_third_continued_steps: 0,
        twenty_third_continued_observation: Vec::new(),
        twenty_fourth_continued_steps: 0,
        twenty_fourth_continued_observation: Vec::new(),
        twenty_fifth_continued_steps: 0,
        twenty_fifth_continued_observation: Vec::new(),
        twenty_sixth_continued_steps: 0,
        twenty_sixth_continued_observation: Vec::new(),
        twenty_seventh_continued_steps: 0,
        twenty_seventh_continued_observation: Vec::new(),
        twenty_eighth_continued_steps: 0,
        twenty_eighth_continued_observation: Vec::new(),
        twenty_ninth_continued_steps: 0,
        twenty_ninth_continued_observation: Vec::new(),
        thirtieth_continued_steps: 0,
        thirtieth_continued_observation: Vec::new(),
        orders: PolicyDemoOrders::Spot(orders),
    };

    if let Some(socket) = live_socket.as_mut() {
        report.reconciliations =
            wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
    }
    let mut report = finish_policy_demo_report(&config, &mut env, policy, report)?;
    let extra = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra, &mut report).await?;
    }
    if extra > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    finish_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_second_fills(&config, &mut env, policy, &mut report)?;
    let extra2 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra2, &mut report).await?;
    }
    if extra2 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    finish_second_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_third_fills(&config, &mut env, policy, &mut report)?;
    let extra3 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra3, &mut report).await?;
    }
    if extra3 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    finish_third_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra4 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra4, &mut report).await?;
    }
    if extra4 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    finish_fourth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra5 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra5, &mut report).await?;
    }
    if extra5 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    finish_fifth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra6 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra6, &mut report).await?;
    }
    finish_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if extra6 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra7 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra7, &mut report).await?;
    }
    finish_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if extra7 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra8 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra8, &mut report).await?;
    }
    finish_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if extra8 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra9 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra9, &mut report).await?;
    }
    finish_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if extra9 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_tenth_fills(&config, &mut env, policy, &mut report)?;
    let extra10 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra10, &mut report).await?;
    }
    finish_tenth_continued_user_data(&config, &mut env, &mut report)?;
    if extra10 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_eleventh_fills(&config, &mut env, policy, &mut report)?;
    let extra11 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra11, &mut report).await?;
    }
    finish_eleventh_continued_user_data(&config, &mut env, &mut report)?;
    if extra11 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twelfth_fills(&config, &mut env, policy, &mut report)?;
    let extra12 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra12, &mut report).await?;
    }
    finish_twelfth_continued_user_data(&config, &mut env, &mut report)?;
    if extra12 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_thirteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra13 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra13, &mut report).await?;
    }
    finish_thirteenth_continued_user_data(&config, &mut env, &mut report)?;
    if extra13 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_fourteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra14 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra14, &mut report).await?;
    }
    finish_fourteenth_continued_user_data(&config, &mut env, &mut report)?;
    if extra14 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_fifteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra15 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra15, &mut report).await?;
    }
    finish_fifteenth_continued_user_data(&config, &mut env, &mut report)?;
    if extra15 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_sixteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra16 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra16, &mut report).await?;
    }
    finish_sixteenth_continued_user_data(&config, &mut env, &mut report)?;
    if extra16 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_seventeenth_fills(&config, &mut env, policy, &mut report)?;
    let extra17 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra17, &mut report).await?;
    }
    finish_seventeenth_continued_user_data(&config, &mut env, &mut report)?;
    if extra17 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_eighteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra18 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra18, &mut report).await?;
    }
    finish_eighteenth_continued_user_data(&config, &mut env, &mut report)?;
    if extra18 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_nineteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra19 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra19, &mut report).await?;
    }
    finish_nineteenth_continued_user_data(&config, &mut env, &mut report)?;
    if extra19 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twentieth_fills(&config, &mut env, policy, &mut report)?;
    let extra20 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra20, &mut report).await?;
    }
    finish_twentieth_continued_user_data(&config, &mut env, &mut report)?;
    if extra20 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twenty_first_fills(&config, &mut env, policy, &mut report)?;
    let extra21 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra21, &mut report).await?;
    }
    finish_twenty_first_continued_user_data(&config, &mut env, &mut report)?;
    if extra21 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twenty_second_fills(&config, &mut env, policy, &mut report)?;
    let extra22 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra22, &mut report).await?;
    }
    finish_twenty_second_continued_user_data(&config, &mut env, &mut report)?;
    if extra22 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twenty_third_fills(&config, &mut env, policy, &mut report)?;
    let extra23 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra23, &mut report).await?;
    }
    finish_twenty_third_continued_user_data(&config, &mut env, &mut report)?;
    if extra23 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twenty_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra24 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra24, &mut report).await?;
    }
    finish_twenty_fourth_continued_user_data(&config, &mut env, &mut report)?;
    if extra24 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twenty_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra25 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra25, &mut report).await?;
    }
    finish_twenty_fifth_continued_user_data(&config, &mut env, &mut report)?;
    if extra25 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twenty_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra26 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra26, &mut report).await?;
    }
    finish_twenty_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if extra26 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twenty_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra27 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra27, &mut report).await?;
    }
    finish_twenty_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if extra27 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twenty_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra28 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra28, &mut report).await?;
    }
    finish_twenty_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if extra28 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_twenty_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra29 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra29, &mut report).await?;
    }
    finish_twenty_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if extra29 > 0 {
        if let Some(socket) = live_socket.as_mut() {
            let rows =
                wait_spot_live_reconciliations(socket, &report, config.user_data_timeout).await?;
            merge_continued_reconciliation_rows(&mut env, &mut report, rows);
        }
    }
    continue_policy_demo_after_thirtieth_fills(&config, &mut env, policy, &mut report)?;
    let extra30 = append_continued_spot_orders(&config, &mut rx, &mut report);
    if let Some(credentials) = credentials.clone() {
        place_continued_spot_demo_orders(credentials, extra30, &mut report).await?;
    }
    Ok(report)
}

async fn run_usdm_policy_demo<P>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: String,
    credentials: Option<DemoCredentials>,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
{
    let (usdm_egress, mut rx) = UsdmOrderEgress::channel();
    let (mut env, steps) =
        run_env_policy_harness(&config, OrderOnlyEgress::new(usdm_egress), policy)?;
    let mut orders = drain_usdm_orders(&mut rx);
    assign_usdm_client_order_ids(&mut orders, &config.client_order_id_prefix);

    let (receipts, live_user_data) = if let Some(ref credentials) = credentials {
        let live_user_data = if config.wait_for_user_data {
            Some(prepare_usdm_live_user_data(credentials).await?)
        } else {
            None
        };
        let receipts = match place_usdm_demo_orders(credentials.clone(), &orders).await {
            Ok(receipts) => receipts,
            Err(err) => {
                if let Some(live) = live_user_data {
                    let _ = live.listen_client.close().await;
                }
                return Err(err);
            }
        };
        (receipts, live_user_data)
    } else {
        (Vec::new(), None)
    };

    let depth_source = policy_demo_depth_source_label(&config).to_string();
    let mut report = PolicyDemoReport {
        venue: DemoVenue::Usdm,
        symbol: config.symbol.clone(),
        observation_symbols: config.all_symbols(),
        dispatch_symbol: policy_demo_dispatch_symbol(&config),
        policy_source,
        depth_source,
        steps,
        execute_demo_orders: config.execute_demo_orders,
        placed_orders: receipts.len(),
        receipts,
        reconciliations: Vec::new(),
        extra_symbol_inventory: Vec::new(),
        continued_steps: 0,
        continued_observation: Vec::new(),
        second_continued_steps: 0,
        second_continued_observation: Vec::new(),
        third_continued_steps: 0,
        third_continued_observation: Vec::new(),
        fourth_continued_steps: 0,
        fourth_continued_observation: Vec::new(),
        fifth_continued_steps: 0,
        fifth_continued_observation: Vec::new(),
        sixth_continued_steps: 0,
        sixth_continued_observation: Vec::new(),
        seventh_continued_steps: 0,
        seventh_continued_observation: Vec::new(),
        eighth_continued_steps: 0,
        eighth_continued_observation: Vec::new(),
        ninth_continued_steps: 0,
        ninth_continued_observation: Vec::new(),
        tenth_continued_steps: 0,
        tenth_continued_observation: Vec::new(),
        eleventh_continued_steps: 0,
        eleventh_continued_observation: Vec::new(),
        twelfth_continued_steps: 0,
        twelfth_continued_observation: Vec::new(),
        thirteenth_continued_steps: 0,
        thirteenth_continued_observation: Vec::new(),
        fourteenth_continued_steps: 0,
        fourteenth_continued_observation: Vec::new(),
        fifteenth_continued_steps: 0,
        fifteenth_continued_observation: Vec::new(),
        sixteenth_continued_steps: 0,
        sixteenth_continued_observation: Vec::new(),
        seventeenth_continued_steps: 0,
        seventeenth_continued_observation: Vec::new(),
        eighteenth_continued_steps: 0,
        eighteenth_continued_observation: Vec::new(),
        nineteenth_continued_steps: 0,
        nineteenth_continued_observation: Vec::new(),
        twentieth_continued_steps: 0,
        twentieth_continued_observation: Vec::new(),
        twenty_first_continued_steps: 0,
        twenty_first_continued_observation: Vec::new(),
        twenty_second_continued_steps: 0,
        twenty_second_continued_observation: Vec::new(),
        twenty_third_continued_steps: 0,
        twenty_third_continued_observation: Vec::new(),
        twenty_fourth_continued_steps: 0,
        twenty_fourth_continued_observation: Vec::new(),
        twenty_fifth_continued_steps: 0,
        twenty_fifth_continued_observation: Vec::new(),
        twenty_sixth_continued_steps: 0,
        twenty_sixth_continued_observation: Vec::new(),
        twenty_seventh_continued_steps: 0,
        twenty_seventh_continued_observation: Vec::new(),
        twenty_eighth_continued_steps: 0,
        twenty_eighth_continued_observation: Vec::new(),
        twenty_ninth_continued_steps: 0,
        twenty_ninth_continued_observation: Vec::new(),
        thirtieth_continued_steps: 0,
        thirtieth_continued_observation: Vec::new(),
        orders: PolicyDemoOrders::Usdm(orders),
    };

    let mut live_user_data = live_user_data;
    let finish = async {
        if let Some(live) = live_user_data.as_mut() {
            report.reconciliations =
                wait_usdm_live_reconciliations(&mut live.socket, &report, config.user_data_timeout)
                    .await?;
        }

        let mut report = finish_policy_demo_report(&config, &mut env, policy, report)?;
        let extra = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra, &mut report).await?;
        }
        if extra > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        finish_continued_user_data(&config, &mut env, &mut report)?;
        continue_policy_demo_after_second_fills(&config, &mut env, policy, &mut report)?;
        let extra2 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra2, &mut report).await?;
        }
        if extra2 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        finish_second_continued_user_data(&config, &mut env, &mut report)?;
        continue_policy_demo_after_third_fills(&config, &mut env, policy, &mut report)?;
        let extra3 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra3, &mut report).await?;
        }
        if extra3 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        finish_third_continued_user_data(&config, &mut env, &mut report)?;
        continue_policy_demo_after_fourth_fills(&config, &mut env, policy, &mut report)?;
        let extra4 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra4, &mut report).await?;
        }
        if extra4 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        finish_fourth_continued_user_data(&config, &mut env, &mut report)?;
        continue_policy_demo_after_fifth_fills(&config, &mut env, policy, &mut report)?;
        let extra5 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra5, &mut report).await?;
        }
        if extra5 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        finish_fifth_continued_user_data(&config, &mut env, &mut report)?;
        continue_policy_demo_after_sixth_fills(&config, &mut env, policy, &mut report)?;
        let extra6 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra6, &mut report).await?;
        }
        finish_sixth_continued_user_data(&config, &mut env, &mut report)?;
        if extra6 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_seventh_fills(&config, &mut env, policy, &mut report)?;
        let extra7 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra7, &mut report).await?;
        }
        finish_seventh_continued_user_data(&config, &mut env, &mut report)?;
        if extra7 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_eighth_fills(&config, &mut env, policy, &mut report)?;
        let extra8 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra8, &mut report).await?;
        }
        finish_eighth_continued_user_data(&config, &mut env, &mut report)?;
        if extra8 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_ninth_fills(&config, &mut env, policy, &mut report)?;
        let extra9 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra9, &mut report).await?;
        }
        finish_ninth_continued_user_data(&config, &mut env, &mut report)?;
        if extra9 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_tenth_fills(&config, &mut env, policy, &mut report)?;
        let extra10 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra10, &mut report).await?;
        }
        finish_tenth_continued_user_data(&config, &mut env, &mut report)?;
        if extra10 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_eleventh_fills(&config, &mut env, policy, &mut report)?;
        let extra11 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra11, &mut report).await?;
        }
        finish_eleventh_continued_user_data(&config, &mut env, &mut report)?;
        if extra11 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twelfth_fills(&config, &mut env, policy, &mut report)?;
        let extra12 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra12, &mut report).await?;
        }
        finish_twelfth_continued_user_data(&config, &mut env, &mut report)?;
        if extra12 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_thirteenth_fills(&config, &mut env, policy, &mut report)?;
        let extra13 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra13, &mut report).await?;
        }
        finish_thirteenth_continued_user_data(&config, &mut env, &mut report)?;
        if extra13 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_fourteenth_fills(&config, &mut env, policy, &mut report)?;
        let extra14 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra14, &mut report).await?;
        }
        finish_fourteenth_continued_user_data(&config, &mut env, &mut report)?;
        if extra14 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_fifteenth_fills(&config, &mut env, policy, &mut report)?;
        let extra15 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra15, &mut report).await?;
        }
        finish_fifteenth_continued_user_data(&config, &mut env, &mut report)?;
        if extra15 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_sixteenth_fills(&config, &mut env, policy, &mut report)?;
        let extra16 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra16, &mut report).await?;
        }
        finish_sixteenth_continued_user_data(&config, &mut env, &mut report)?;
        if extra16 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_seventeenth_fills(&config, &mut env, policy, &mut report)?;
        let extra17 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra17, &mut report).await?;
        }
        finish_seventeenth_continued_user_data(&config, &mut env, &mut report)?;
        if extra17 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_eighteenth_fills(&config, &mut env, policy, &mut report)?;
        let extra18 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra18, &mut report).await?;
        }
        finish_eighteenth_continued_user_data(&config, &mut env, &mut report)?;
        if extra18 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_nineteenth_fills(&config, &mut env, policy, &mut report)?;
        let extra19 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra19, &mut report).await?;
        }
        finish_nineteenth_continued_user_data(&config, &mut env, &mut report)?;
        if extra19 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twentieth_fills(&config, &mut env, policy, &mut report)?;
        let extra20 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra20, &mut report).await?;
        }
        finish_twentieth_continued_user_data(&config, &mut env, &mut report)?;
        if extra20 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twenty_first_fills(&config, &mut env, policy, &mut report)?;
        let extra21 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra21, &mut report).await?;
        }
        finish_twenty_first_continued_user_data(&config, &mut env, &mut report)?;
        if extra21 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twenty_second_fills(&config, &mut env, policy, &mut report)?;
        let extra22 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra22, &mut report).await?;
        }
        finish_twenty_second_continued_user_data(&config, &mut env, &mut report)?;
        if extra22 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twenty_third_fills(&config, &mut env, policy, &mut report)?;
        let extra23 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra23, &mut report).await?;
        }
        finish_twenty_third_continued_user_data(&config, &mut env, &mut report)?;
        if extra23 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twenty_fourth_fills(&config, &mut env, policy, &mut report)?;
        let extra24 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra24, &mut report).await?;
        }
        finish_twenty_fourth_continued_user_data(&config, &mut env, &mut report)?;
        if extra24 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twenty_fifth_fills(&config, &mut env, policy, &mut report)?;
        let extra25 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra25, &mut report).await?;
        }
        finish_twenty_fifth_continued_user_data(&config, &mut env, &mut report)?;
        if extra25 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twenty_sixth_fills(&config, &mut env, policy, &mut report)?;
        let extra26 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra26, &mut report).await?;
        }
        finish_twenty_sixth_continued_user_data(&config, &mut env, &mut report)?;
        if extra26 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twenty_seventh_fills(&config, &mut env, policy, &mut report)?;
        let extra27 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra27, &mut report).await?;
        }
        finish_twenty_seventh_continued_user_data(&config, &mut env, &mut report)?;
        if extra27 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twenty_eighth_fills(&config, &mut env, policy, &mut report)?;
        let extra28 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra28, &mut report).await?;
        }
        finish_twenty_eighth_continued_user_data(&config, &mut env, &mut report)?;
        if extra28 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_twenty_ninth_fills(&config, &mut env, policy, &mut report)?;
        let extra29 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra29, &mut report).await?;
        }
        finish_twenty_ninth_continued_user_data(&config, &mut env, &mut report)?;
        if extra29 > 0 {
            if let Some(live) = live_user_data.as_mut() {
                let rows = wait_usdm_live_reconciliations(
                    &mut live.socket,
                    &report,
                    config.user_data_timeout,
                )
                .await?;
                merge_continued_reconciliation_rows(&mut env, &mut report, rows);
            }
        }
        continue_policy_demo_after_thirtieth_fills(&config, &mut env, policy, &mut report)?;
        let extra30 = append_continued_usdm_orders(&config, &mut rx, &mut report);
        if let Some(credentials) = credentials.clone() {
            place_continued_usdm_demo_orders(credentials, extra30, &mut report).await?;
        }
        Ok(report)
    }
    .await;
    if let Some(live) = live_user_data {
        let _ = live.listen_client.close().await;
    }
    finish
}

async fn prepare_spot_policy_demo_with_placer<P, F, Fut>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    place_order: &mut F,
) -> Result<
    (
        PolicyDemoConfig,
        Env<OrderOnlyEgress<SpotOrderEgress>>,
        mpsc::UnboundedReceiver<SpotPlaceOrderRequest>,
        PolicyDemoReport,
    ),
    PolicyDemoError,
>
where
    P: PolicyProvider + ?Sized,
    F: FnMut(SpotPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<SpotPlaceOrderResponse, PolicyDemoError>>,
{
    let (spot_egress, mut rx) = SpotOrderEgress::channel();
    let (env, steps) = run_env_policy_harness(&config, OrderOnlyEgress::new(spot_egress), policy)?;
    let mut orders = drain_spot_orders(&mut rx);
    assign_spot_client_order_ids(&mut orders, &config.client_order_id_prefix);

    let mut receipts = Vec::new();
    if config.execute_demo_orders {
        for order in orders.iter().cloned() {
            let response = place_order(order).await?;
            receipts.push(spot_receipt_from_response(response));
        }
    }

    let depth_source = policy_demo_depth_source_label(&config).to_string();
    let report = PolicyDemoReport {
        venue: DemoVenue::Spot,
        symbol: config.symbol.clone(),
        observation_symbols: config.all_symbols(),
        dispatch_symbol: policy_demo_dispatch_symbol(&config),
        policy_source: policy_source.into(),
        depth_source,
        steps,
        execute_demo_orders: config.execute_demo_orders,
        placed_orders: receipts.len(),
        receipts,
        reconciliations: Vec::new(),
        extra_symbol_inventory: Vec::new(),
        continued_steps: 0,
        continued_observation: Vec::new(),
        second_continued_steps: 0,
        second_continued_observation: Vec::new(),
        third_continued_steps: 0,
        third_continued_observation: Vec::new(),
        fourth_continued_steps: 0,
        fourth_continued_observation: Vec::new(),
        fifth_continued_steps: 0,
        fifth_continued_observation: Vec::new(),
        sixth_continued_steps: 0,
        sixth_continued_observation: Vec::new(),
        seventh_continued_steps: 0,
        seventh_continued_observation: Vec::new(),
        eighth_continued_steps: 0,
        eighth_continued_observation: Vec::new(),
        ninth_continued_steps: 0,
        ninth_continued_observation: Vec::new(),
        tenth_continued_steps: 0,
        tenth_continued_observation: Vec::new(),
        eleventh_continued_steps: 0,
        eleventh_continued_observation: Vec::new(),
        twelfth_continued_steps: 0,
        twelfth_continued_observation: Vec::new(),
        thirteenth_continued_steps: 0,
        thirteenth_continued_observation: Vec::new(),
        fourteenth_continued_steps: 0,
        fourteenth_continued_observation: Vec::new(),
        fifteenth_continued_steps: 0,
        fifteenth_continued_observation: Vec::new(),
        sixteenth_continued_steps: 0,
        sixteenth_continued_observation: Vec::new(),
        seventeenth_continued_steps: 0,
        seventeenth_continued_observation: Vec::new(),
        eighteenth_continued_steps: 0,
        eighteenth_continued_observation: Vec::new(),
        nineteenth_continued_steps: 0,
        nineteenth_continued_observation: Vec::new(),
        twentieth_continued_steps: 0,
        twentieth_continued_observation: Vec::new(),
        twenty_first_continued_steps: 0,
        twenty_first_continued_observation: Vec::new(),
        twenty_second_continued_steps: 0,
        twenty_second_continued_observation: Vec::new(),
        twenty_third_continued_steps: 0,
        twenty_third_continued_observation: Vec::new(),
        twenty_fourth_continued_steps: 0,
        twenty_fourth_continued_observation: Vec::new(),
        twenty_fifth_continued_steps: 0,
        twenty_fifth_continued_observation: Vec::new(),
        twenty_sixth_continued_steps: 0,
        twenty_sixth_continued_observation: Vec::new(),
        twenty_seventh_continued_steps: 0,
        twenty_seventh_continued_observation: Vec::new(),
        twenty_eighth_continued_steps: 0,
        twenty_eighth_continued_observation: Vec::new(),
        twenty_ninth_continued_steps: 0,
        twenty_ninth_continued_observation: Vec::new(),
        thirtieth_continued_steps: 0,
        thirtieth_continued_observation: Vec::new(),
        orders: PolicyDemoOrders::Spot(orders),
    };
    Ok((config, env, rx, report))
}

async fn prepare_usdm_policy_demo_with_placer<P, F, Fut>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    place_order: &mut F,
) -> Result<
    (
        PolicyDemoConfig,
        Env<OrderOnlyEgress<UsdmOrderEgress>>,
        mpsc::UnboundedReceiver<UsdmPlaceOrderRequest>,
        PolicyDemoReport,
    ),
    PolicyDemoError,
>
where
    P: PolicyProvider + ?Sized,
    F: FnMut(UsdmPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<UsdmPlaceOrderResponse, PolicyDemoError>>,
{
    let (usdm_egress, mut rx) = UsdmOrderEgress::channel();
    let (env, steps) = run_env_policy_harness(&config, OrderOnlyEgress::new(usdm_egress), policy)?;
    let mut orders = drain_usdm_orders(&mut rx);
    assign_usdm_client_order_ids(&mut orders, &config.client_order_id_prefix);

    let mut receipts = Vec::new();
    if config.execute_demo_orders {
        for order in orders.iter().cloned() {
            let response = place_order(order).await?;
            receipts.push(usdm_receipt_from_response(response));
        }
    }

    let depth_source = policy_demo_depth_source_label(&config).to_string();
    let report = PolicyDemoReport {
        venue: DemoVenue::Usdm,
        symbol: config.symbol.clone(),
        observation_symbols: config.all_symbols(),
        dispatch_symbol: policy_demo_dispatch_symbol(&config),
        policy_source: policy_source.into(),
        depth_source,
        steps,
        execute_demo_orders: config.execute_demo_orders,
        placed_orders: receipts.len(),
        receipts,
        reconciliations: Vec::new(),
        extra_symbol_inventory: Vec::new(),
        continued_steps: 0,
        continued_observation: Vec::new(),
        second_continued_steps: 0,
        second_continued_observation: Vec::new(),
        third_continued_steps: 0,
        third_continued_observation: Vec::new(),
        fourth_continued_steps: 0,
        fourth_continued_observation: Vec::new(),
        fifth_continued_steps: 0,
        fifth_continued_observation: Vec::new(),
        sixth_continued_steps: 0,
        sixth_continued_observation: Vec::new(),
        seventh_continued_steps: 0,
        seventh_continued_observation: Vec::new(),
        eighth_continued_steps: 0,
        eighth_continued_observation: Vec::new(),
        ninth_continued_steps: 0,
        ninth_continued_observation: Vec::new(),
        tenth_continued_steps: 0,
        tenth_continued_observation: Vec::new(),
        eleventh_continued_steps: 0,
        eleventh_continued_observation: Vec::new(),
        twelfth_continued_steps: 0,
        twelfth_continued_observation: Vec::new(),
        thirteenth_continued_steps: 0,
        thirteenth_continued_observation: Vec::new(),
        fourteenth_continued_steps: 0,
        fourteenth_continued_observation: Vec::new(),
        fifteenth_continued_steps: 0,
        fifteenth_continued_observation: Vec::new(),
        sixteenth_continued_steps: 0,
        sixteenth_continued_observation: Vec::new(),
        seventeenth_continued_steps: 0,
        seventeenth_continued_observation: Vec::new(),
        eighteenth_continued_steps: 0,
        eighteenth_continued_observation: Vec::new(),
        nineteenth_continued_steps: 0,
        nineteenth_continued_observation: Vec::new(),
        twentieth_continued_steps: 0,
        twentieth_continued_observation: Vec::new(),
        twenty_first_continued_steps: 0,
        twenty_first_continued_observation: Vec::new(),
        twenty_second_continued_steps: 0,
        twenty_second_continued_observation: Vec::new(),
        twenty_third_continued_steps: 0,
        twenty_third_continued_observation: Vec::new(),
        twenty_fourth_continued_steps: 0,
        twenty_fourth_continued_observation: Vec::new(),
        twenty_fifth_continued_steps: 0,
        twenty_fifth_continued_observation: Vec::new(),
        twenty_sixth_continued_steps: 0,
        twenty_sixth_continued_observation: Vec::new(),
        twenty_seventh_continued_steps: 0,
        twenty_seventh_continued_observation: Vec::new(),
        twenty_eighth_continued_steps: 0,
        twenty_eighth_continued_observation: Vec::new(),
        twenty_ninth_continued_steps: 0,
        twenty_ninth_continued_observation: Vec::new(),
        thirtieth_continued_steps: 0,
        thirtieth_continued_observation: Vec::new(),
        orders: PolicyDemoOrders::Usdm(orders),
    };
    Ok((config, env, rx, report))
}

#[doc(hidden)]
pub async fn run_spot_policy_demo_with_placer<P, F, Fut>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    mut place_order: F,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
    F: FnMut(SpotPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<SpotPlaceOrderResponse, PolicyDemoError>>,
{
    let (config, mut env, mut rx, report) =
        prepare_spot_policy_demo_with_placer(config, policy, policy_source, &mut place_order)
            .await?;
    let mut report = finish_policy_demo_report(&config, &mut env, policy, report)?;
    let extra = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra, &mut report).await?;
    finish_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_second_fills(&config, &mut env, policy, &mut report)?;
    let extra2 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra2, &mut report).await?;
    finish_second_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_third_fills(&config, &mut env, policy, &mut report)?;
    let extra3 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra3, &mut report).await?;
    finish_third_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra4 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra4, &mut report).await?;
    finish_fourth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra5 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra5, &mut report).await?;
    finish_fifth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra6 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra6, &mut report).await?;
    finish_sixth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra7 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra7, &mut report).await?;
    finish_seventh_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra8 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra8, &mut report).await?;
    finish_eighth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra9 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra9, &mut report).await?;
    finish_ninth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_tenth_fills(&config, &mut env, policy, &mut report)?;
    let extra10 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra10, &mut report).await?;
    finish_tenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_eleventh_fills(&config, &mut env, policy, &mut report)?;
    let extra11 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra11, &mut report).await?;
    finish_eleventh_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twelfth_fills(&config, &mut env, policy, &mut report)?;
    let extra12 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra12, &mut report).await?;
    finish_twelfth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_thirteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra13 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra13, &mut report).await?;
    finish_thirteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fourteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra14 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra14, &mut report).await?;
    finish_fourteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fifteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra15 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra15, &mut report).await?;
    finish_fifteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_sixteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra16 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra16, &mut report).await?;
    finish_sixteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_seventeenth_fills(&config, &mut env, policy, &mut report)?;
    let extra17 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra17, &mut report).await?;
    finish_seventeenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_eighteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra18 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra18, &mut report).await?;
    finish_eighteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_nineteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra19 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra19, &mut report).await?;
    finish_nineteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twentieth_fills(&config, &mut env, policy, &mut report)?;
    let extra20 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra20, &mut report).await?;
    finish_twentieth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_first_fills(&config, &mut env, policy, &mut report)?;
    let extra21 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra21, &mut report).await?;
    finish_twenty_first_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_second_fills(&config, &mut env, policy, &mut report)?;
    let extra22 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra22, &mut report).await?;
    finish_twenty_second_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_third_fills(&config, &mut env, policy, &mut report)?;
    let extra23 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra23, &mut report).await?;
    finish_twenty_third_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra24 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra24, &mut report).await?;
    finish_twenty_fourth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra25 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra25, &mut report).await?;
    finish_twenty_fifth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra26 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra26, &mut report).await?;
    finish_twenty_sixth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra27 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra27, &mut report).await?;
    finish_twenty_seventh_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra28 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra28, &mut report).await?;
    finish_twenty_eighth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra29 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra29, &mut report).await?;
    finish_twenty_ninth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_thirtieth_fills(&config, &mut env, policy, &mut report)?;
    let extra30 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra30, &mut report).await?;
    Ok(report)
}

#[doc(hidden)]
pub async fn run_usdm_policy_demo_with_placer<P, F, Fut>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    mut place_order: F,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
    F: FnMut(UsdmPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<UsdmPlaceOrderResponse, PolicyDemoError>>,
{
    let (config, mut env, mut rx, report) =
        prepare_usdm_policy_demo_with_placer(config, policy, policy_source, &mut place_order)
            .await?;
    let mut report = finish_policy_demo_report(&config, &mut env, policy, report)?;
    let extra = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra, &mut report).await?;
    finish_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_second_fills(&config, &mut env, policy, &mut report)?;
    let extra2 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra2, &mut report).await?;
    finish_second_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_third_fills(&config, &mut env, policy, &mut report)?;
    let extra3 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra3, &mut report).await?;
    finish_third_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra4 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra4, &mut report).await?;
    finish_fourth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra5 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra5, &mut report).await?;
    finish_fifth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra6 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra6, &mut report).await?;
    finish_sixth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra7 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra7, &mut report).await?;
    finish_seventh_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra8 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra8, &mut report).await?;
    finish_eighth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra9 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra9, &mut report).await?;
    finish_ninth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_tenth_fills(&config, &mut env, policy, &mut report)?;
    let extra10 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra10, &mut report).await?;
    finish_tenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_eleventh_fills(&config, &mut env, policy, &mut report)?;
    let extra11 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra11, &mut report).await?;
    finish_eleventh_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twelfth_fills(&config, &mut env, policy, &mut report)?;
    let extra12 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra12, &mut report).await?;
    finish_twelfth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_thirteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra13 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra13, &mut report).await?;
    finish_thirteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fourteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra14 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra14, &mut report).await?;
    finish_fourteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_fifteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra15 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra15, &mut report).await?;
    finish_fifteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_sixteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra16 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra16, &mut report).await?;
    finish_sixteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_seventeenth_fills(&config, &mut env, policy, &mut report)?;
    let extra17 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra17, &mut report).await?;
    finish_seventeenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_eighteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra18 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra18, &mut report).await?;
    finish_eighteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_nineteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra19 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra19, &mut report).await?;
    finish_nineteenth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twentieth_fills(&config, &mut env, policy, &mut report)?;
    let extra20 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra20, &mut report).await?;
    finish_twentieth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_first_fills(&config, &mut env, policy, &mut report)?;
    let extra21 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra21, &mut report).await?;
    finish_twenty_first_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_second_fills(&config, &mut env, policy, &mut report)?;
    let extra22 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra22, &mut report).await?;
    finish_twenty_second_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_third_fills(&config, &mut env, policy, &mut report)?;
    let extra23 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra23, &mut report).await?;
    finish_twenty_third_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra24 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra24, &mut report).await?;
    finish_twenty_fourth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra25 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra25, &mut report).await?;
    finish_twenty_fifth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra26 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra26, &mut report).await?;
    finish_twenty_sixth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra27 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra27, &mut report).await?;
    finish_twenty_seventh_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra28 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra28, &mut report).await?;
    finish_twenty_eighth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_twenty_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra29 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra29, &mut report).await?;
    finish_twenty_ninth_continued_user_data(&config, &mut env, &mut report)?;
    continue_policy_demo_after_thirtieth_fills(&config, &mut env, policy, &mut report)?;
    let extra30 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra30, &mut report).await?;
    Ok(report)
}

#[doc(hidden)]
pub async fn run_spot_policy_demo_with_placer_and_user_data<P, F, Fut, S, SFut>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    place_order: F,
    user_data_messages: S,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
    F: FnMut(SpotPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<SpotPlaceOrderResponse, PolicyDemoError>>,
    S: FnMut(&PolicyDemoReport) -> SFut,
    SFut: Future<Output = Result<Vec<Message>, PolicyDemoError>>,
{
    ensure_live_reconciliation_config(&config)?;
    let should_wait = config.wait_for_user_data;
    let mut place_order = place_order;
    let mut user_data_messages = user_data_messages;
    let (config, mut env, mut rx, mut report) =
        prepare_spot_policy_demo_with_placer(config, policy, policy_source, &mut place_order)
            .await?;
    if should_wait {
        let messages = user_data_messages(&report).await?;
        reconcile_policy_demo_report(&mut report, messages);
    }
    let mut report = finish_policy_demo_report(&config, &mut env, policy, report)?;
    let extra = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra, &mut report).await?;
    finish_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_second_fills(&config, &mut env, policy, &mut report)?;
    let extra2 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra2, &mut report).await?;
    finish_second_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra2 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_third_fills(&config, &mut env, policy, &mut report)?;
    let extra3 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra3, &mut report).await?;
    finish_third_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra3 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra4 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra4, &mut report).await?;
    finish_fourth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra4 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra5 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra5, &mut report).await?;
    finish_fifth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra5 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra6 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra6, &mut report).await?;
    finish_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra6 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra7 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra7, &mut report).await?;
    finish_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra7 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra8 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra8, &mut report).await?;
    finish_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra8 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra9 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra9, &mut report).await?;
    finish_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra9 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_tenth_fills(&config, &mut env, policy, &mut report)?;
    let extra10 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra10, &mut report).await?;
    finish_tenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra10 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_eleventh_fills(&config, &mut env, policy, &mut report)?;
    let extra11 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra11, &mut report).await?;
    finish_eleventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra11 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twelfth_fills(&config, &mut env, policy, &mut report)?;
    let extra12 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra12, &mut report).await?;
    finish_twelfth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra12 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_thirteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra13 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra13, &mut report).await?;
    finish_thirteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra13 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_fourteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra14 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra14, &mut report).await?;
    finish_fourteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra14 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_fifteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra15 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra15, &mut report).await?;
    finish_fifteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra15 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_sixteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra16 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra16, &mut report).await?;
    finish_sixteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra16 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_seventeenth_fills(&config, &mut env, policy, &mut report)?;
    let extra17 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra17, &mut report).await?;
    finish_seventeenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra17 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_eighteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra18 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra18, &mut report).await?;
    finish_eighteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra18 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_nineteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra19 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra19, &mut report).await?;
    finish_nineteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra19 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twentieth_fills(&config, &mut env, policy, &mut report)?;
    let extra20 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra20, &mut report).await?;
    finish_twentieth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra20 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_first_fills(&config, &mut env, policy, &mut report)?;
    let extra21 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra21, &mut report).await?;
    finish_twenty_first_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra21 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_second_fills(&config, &mut env, policy, &mut report)?;
    let extra22 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra22, &mut report).await?;
    finish_twenty_second_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra22 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_third_fills(&config, &mut env, policy, &mut report)?;
    let extra23 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra23, &mut report).await?;
    finish_twenty_third_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra23 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra24 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra24, &mut report).await?;
    finish_twenty_fourth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra24 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra25 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra25, &mut report).await?;
    finish_twenty_fifth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra25 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra26 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra26, &mut report).await?;
    finish_twenty_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra26 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra27 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra27, &mut report).await?;
    finish_twenty_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra27 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra28 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra28, &mut report).await?;
    finish_twenty_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra28 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra29 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra29, &mut report).await?;
    finish_twenty_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra29 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_thirtieth_fills(&config, &mut env, policy, &mut report)?;
    let extra30 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra30, &mut report).await?;
    Ok(report)
}

#[doc(hidden)]
pub async fn run_usdm_policy_demo_with_placer_and_user_data<P, F, Fut, S, SFut>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    place_order: F,
    user_data_messages: S,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
    F: FnMut(UsdmPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<UsdmPlaceOrderResponse, PolicyDemoError>>,
    S: FnMut(&PolicyDemoReport) -> SFut,
    SFut: Future<Output = Result<Vec<Message>, PolicyDemoError>>,
{
    ensure_live_reconciliation_config(&config)?;
    let should_wait = config.wait_for_user_data;
    let mut place_order = place_order;
    let mut user_data_messages = user_data_messages;
    let (config, mut env, mut rx, mut report) =
        prepare_usdm_policy_demo_with_placer(config, policy, policy_source, &mut place_order)
            .await?;
    if should_wait {
        let messages = user_data_messages(&report).await?;
        reconcile_policy_demo_report(&mut report, messages);
    }
    let mut report = finish_policy_demo_report(&config, &mut env, policy, report)?;
    let extra = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra, &mut report).await?;
    finish_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_second_fills(&config, &mut env, policy, &mut report)?;
    let extra2 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra2, &mut report).await?;
    finish_second_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra2 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_third_fills(&config, &mut env, policy, &mut report)?;
    let extra3 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra3, &mut report).await?;
    finish_third_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra3 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra4 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra4, &mut report).await?;
    finish_fourth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra4 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra5 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra5, &mut report).await?;
    finish_fifth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra5 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra6 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra6, &mut report).await?;
    finish_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra6 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra7 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra7, &mut report).await?;
    finish_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra7 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra8 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra8, &mut report).await?;
    finish_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra8 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra9 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra9, &mut report).await?;
    finish_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra9 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_tenth_fills(&config, &mut env, policy, &mut report)?;
    let extra10 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra10, &mut report).await?;
    finish_tenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra10 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_eleventh_fills(&config, &mut env, policy, &mut report)?;
    let extra11 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra11, &mut report).await?;
    finish_eleventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra11 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twelfth_fills(&config, &mut env, policy, &mut report)?;
    let extra12 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra12, &mut report).await?;
    finish_twelfth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra12 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_thirteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra13 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra13, &mut report).await?;
    finish_thirteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra13 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_fourteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra14 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra14, &mut report).await?;
    finish_fourteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra14 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_fifteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra15 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra15, &mut report).await?;
    finish_fifteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra15 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_sixteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra16 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra16, &mut report).await?;
    finish_sixteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra16 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_seventeenth_fills(&config, &mut env, policy, &mut report)?;
    let extra17 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra17, &mut report).await?;
    finish_seventeenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra17 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_eighteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra18 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra18, &mut report).await?;
    finish_eighteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra18 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_nineteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra19 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra19, &mut report).await?;
    finish_nineteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra19 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twentieth_fills(&config, &mut env, policy, &mut report)?;
    let extra20 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra20, &mut report).await?;
    finish_twentieth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra20 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_first_fills(&config, &mut env, policy, &mut report)?;
    let extra21 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra21, &mut report).await?;
    finish_twenty_first_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra21 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_second_fills(&config, &mut env, policy, &mut report)?;
    let extra22 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra22, &mut report).await?;
    finish_twenty_second_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra22 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_third_fills(&config, &mut env, policy, &mut report)?;
    let extra23 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra23, &mut report).await?;
    finish_twenty_third_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra23 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra24 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra24, &mut report).await?;
    finish_twenty_fourth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra24 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra25 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra25, &mut report).await?;
    finish_twenty_fifth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra25 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra26 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra26, &mut report).await?;
    finish_twenty_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra26 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra27 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra27, &mut report).await?;
    finish_twenty_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra27 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra28 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra28, &mut report).await?;
    finish_twenty_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra28 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_twenty_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra29 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra29, &mut report).await?;
    finish_twenty_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra29 > 0 {
        let messages = user_data_messages(&report).await?;
        merge_continued_reconciliations(&mut env, &mut report, messages);
    }
    continue_policy_demo_after_thirtieth_fills(&config, &mut env, policy, &mut report)?;
    let extra30 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra30, &mut report).await?;
    Ok(report)
}

/// Offline stand-in for the live demo user-data socket: one shared frame source
/// is drained by the same wait helper used after first-tape REST place, then
/// after continued-tape placement (WP-061), then after second-continued
/// placement (WP-067), then after third-continued placement (WP-073), then
/// after fourth-continued placement (WP-079), then after fifth-continued
/// placement (WP-085), then after sixth-continued placement (WP-091), then
/// after seventh-continued placement (WP-097), then after eighth-continued
/// placement (WP-103), then after ninth-continued placement (WP-109), then
/// after tenth-continued placement (WP-115), then after eleventh-continued
/// placement (WP-121), then after twelfth-continued placement (WP-127),
/// then after thirteenth-continued placement (WP-133), then after
/// fourteenth-continued placement (WP-139), then after
/// fifteenth-continued placement (WP-145), then after
/// sixteenth-continued placement (WP-151), then after
/// seventeenth-continued placement (WP-157), then after
/// eighteenth-continued placement (WP-163), then after
/// nineteenth-continued placement (WP-169), then after
/// twentieth-continued placement (WP-175), then after
/// twenty-first-continued placement (WP-181), then after
/// twenty-second-continued placement (WP-187), then after
/// twenty-third-continued placement (WP-193), then after
/// twenty-fourth-continued placement (WP-199), then after
/// twenty-fifth-continued placement (WP-205), then after
/// twenty-sixth-continued placement (WP-211).
/// After that twenty-seventh wait, captured
/// `--twenty-sixth-continued-user-data-json` can still match without a live wait
/// (WP-209). `--eighth-continued-depth-json` steps the same Env
/// after the eighth wait (WP-098). `--ninth-continued-depth-json` steps
/// the same Env after the ninth wait (WP-104). `--tenth-continued-depth-json`
/// steps the same Env after the tenth wait (WP-110).
/// `--eleventh-continued-depth-json` steps the same Env after the eleventh
/// wait (WP-116). `--twelfth-continued-depth-json` steps the same Env after
/// the twelfth wait (WP-122). `--thirteenth-continued-depth-json` steps the
/// same Env after the thirteenth wait (WP-128). `--fourteenth-continued-depth-json`
/// steps the same Env after the fourteenth wait (WP-134). `--fifteenth-continued-depth-json`
/// steps the same Env after the fifteenth wait (WP-140). `--sixteenth-continued-depth-json`
/// steps the same Env after the sixteenth wait (WP-146). `--seventeenth-continued-depth-json`
/// steps the same Env after the seventeenth wait (WP-152). `--eighteenth-continued-depth-json`
/// steps the same Env after the eighteenth wait (WP-158). `--nineteenth-continued-depth-json`
/// steps the same Env after the nineteenth wait (WP-164). `--twentieth-continued-depth-json`
/// steps the same Env after the twentieth wait (WP-170). `--twenty-first-continued-depth-json`
/// steps the same Env after the twenty-first wait (WP-176). `--twenty-second-continued-depth-json`
/// steps the same Env after the twenty-second wait (WP-182). `--twenty-third-continued-depth-json`
/// steps the same Env after the twenty-third wait (WP-188). `--twenty-fourth-continued-depth-json`
/// steps the same Env after the twenty-fourth wait (WP-194). `--twenty-fifth-continued-depth-json`
/// steps the same Env after the twenty-fifth wait (WP-200). `--twenty-sixth-continued-depth-json`
/// steps the same Env after the twenty-sixth wait (WP-206). `--twenty-seventh-continued-depth-json`
/// steps the same Env after the twenty-seventh wait (WP-212). `--twenty-eighth-continued-depth-json`
/// steps the same Env after the twenty-eighth wait (WP-218). `--twenty-ninth-continued-depth-json`
/// steps the same Env after the twenty-ninth wait (WP-224). `--thirtieth-continued-depth-json`
/// steps the same Env after the thirtieth wait (WP-230).
#[doc(hidden)]
pub async fn run_spot_policy_demo_with_live_user_data_source<P, F, Fut>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    place_order: F,
    user_data_frames: impl IntoIterator<Item = Message>,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
    F: FnMut(SpotPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<SpotPlaceOrderResponse, PolicyDemoError>>,
{
    ensure_live_reconciliation_config(&config)?;
    let should_wait = config.wait_for_user_data;
    let mut place_order = place_order;
    let mut frames: VecDeque<Message> = user_data_frames.into_iter().collect();
    let (config, mut env, mut rx, mut report) =
        prepare_spot_policy_demo_with_placer(config, policy, policy_source, &mut place_order)
            .await?;
    if should_wait {
        report.reconciliations = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
    }
    let mut report = finish_policy_demo_report(&config, &mut env, policy, report)?;
    let extra = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra, &mut report).await?;
    finish_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_second_fills(&config, &mut env, policy, &mut report)?;
    let extra2 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra2, &mut report).await?;
    finish_second_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra2 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_third_fills(&config, &mut env, policy, &mut report)?;
    let extra3 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra3, &mut report).await?;
    finish_third_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra3 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra4 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra4, &mut report).await?;
    finish_fourth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra4 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra5 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra5, &mut report).await?;
    finish_fifth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra5 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra6 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra6, &mut report).await?;
    finish_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra6 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra7 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra7, &mut report).await?;
    finish_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra7 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra8 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra8, &mut report).await?;
    finish_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra8 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra9 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra9, &mut report).await?;
    finish_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra9 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_tenth_fills(&config, &mut env, policy, &mut report)?;
    let extra10 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra10, &mut report).await?;
    finish_tenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra10 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_eleventh_fills(&config, &mut env, policy, &mut report)?;
    let extra11 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra11, &mut report).await?;
    finish_eleventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra11 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twelfth_fills(&config, &mut env, policy, &mut report)?;
    let extra12 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra12, &mut report).await?;
    finish_twelfth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra12 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_thirteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra13 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra13, &mut report).await?;
    finish_thirteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra13 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_fourteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra14 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra14, &mut report).await?;
    finish_fourteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra14 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_fifteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra15 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra15, &mut report).await?;
    finish_fifteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra15 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_sixteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra16 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra16, &mut report).await?;
    finish_sixteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra16 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_seventeenth_fills(&config, &mut env, policy, &mut report)?;
    let extra17 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra17, &mut report).await?;
    finish_seventeenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra17 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_eighteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra18 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra18, &mut report).await?;
    finish_eighteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra18 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_nineteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra19 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra19, &mut report).await?;
    finish_nineteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra19 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twentieth_fills(&config, &mut env, policy, &mut report)?;
    let extra20 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra20, &mut report).await?;
    finish_twentieth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra20 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_first_fills(&config, &mut env, policy, &mut report)?;
    let extra21 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra21, &mut report).await?;
    finish_twenty_first_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra21 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_second_fills(&config, &mut env, policy, &mut report)?;
    let extra22 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra22, &mut report).await?;
    finish_twenty_second_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra22 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_third_fills(&config, &mut env, policy, &mut report)?;
    let extra23 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra23, &mut report).await?;
    finish_twenty_third_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra23 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra24 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra24, &mut report).await?;
    finish_twenty_fourth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra24 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra25 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra25, &mut report).await?;
    finish_twenty_fifth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra25 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra26 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra26, &mut report).await?;
    finish_twenty_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra26 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra27 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra27, &mut report).await?;
    finish_twenty_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra27 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra28 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra28, &mut report).await?;
    finish_twenty_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra28 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra29 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra29, &mut report).await?;
    finish_twenty_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra29 > 0 {
        let rows = wait_spot_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_thirtieth_fills(&config, &mut env, policy, &mut report)?;
    let extra30 = append_continued_spot_orders(&config, &mut rx, &mut report);
    place_continued_spot_orders(&config, &mut place_order, extra30, &mut report).await?;
    Ok(report)
}

/// Offline stand-in for the live USDM user-data socket. Same wait sequence
/// as [`run_usdm_policy_demo`]: first-tape wait, continued-tape wait,
/// second-continued-tape wait, third-continued-tape wait,
/// fourth-continued-tape wait, then fifth-continued-tape wait, then
/// sixth-continued-tape wait, then seventh-continued-tape wait, then
/// eighth-continued-tape wait, then ninth-continued-tape wait, then
/// tenth-continued-tape wait, then eleventh-continued-tape wait, then
/// twelfth-continued-tape wait, then thirteenth-continued-tape wait, then
/// fourteenth-continued-tape wait, then
/// fifteenth-continued-tape wait, then
/// sixteenth-continued-tape wait, then
/// seventeenth-continued-tape wait, then
/// eighteenth-continued-tape wait, then
/// nineteenth-continued-tape wait, then
/// twentieth-continued-tape wait on leftover
/// frames (WP-175), then twenty-first-continued-tape wait on leftover
/// frames (WP-181), then twenty-second-continued-tape wait on leftover
/// frames (WP-187), then twenty-third-continued-tape wait on leftover
/// frames (WP-193), then twenty-fourth-continued-tape wait on leftover
/// frames (WP-199), then twenty-fifth-continued-tape wait on leftover
/// frames (WP-205), then twenty-sixth-continued-tape wait on leftover
/// frames (WP-211). After that twenty-seventh wait,
/// `--twenty-sixth-continued-user-data-json` can still
/// match without a live wait
/// (WP-209). `--eighth-continued-depth-json`
/// steps the same Env after the eighth wait (WP-098). `--ninth-continued-depth-json`
/// steps the same Env after the ninth wait (WP-104).
/// `--tenth-continued-depth-json` steps the same Env after the tenth wait
/// (WP-110). `--eleventh-continued-depth-json` steps the same Env after
/// the eleventh wait (WP-116). `--twelfth-continued-depth-json` steps the
/// same Env after the twelfth wait (WP-122). `--thirteenth-continued-depth-json`
/// steps the same Env after the thirteenth wait (WP-128).
/// `--fourteenth-continued-depth-json` steps the same Env after the fourteenth
/// wait (WP-134). `--fifteenth-continued-depth-json` steps the same Env after
/// the fifteenth wait (WP-140). `--sixteenth-continued-depth-json` steps the
/// same Env after the sixteenth wait (WP-146). `--seventeenth-continued-depth-json`
/// steps the same Env after the seventeenth wait (WP-152). `--eighteenth-continued-depth-json`
/// steps the same Env after the eighteenth wait (WP-158). `--nineteenth-continued-depth-json`
/// steps the same Env after the nineteenth wait (WP-164). `--twentieth-continued-depth-json`
/// steps the same Env after the twentieth wait (WP-170). `--twenty-first-continued-depth-json`
/// steps the same Env after the twenty-first wait (WP-176). `--twenty-second-continued-depth-json`
/// steps the same Env after the twenty-second wait (WP-182). `--twenty-third-continued-depth-json`
/// steps the same Env after the twenty-third wait (WP-188). `--twenty-fourth-continued-depth-json`
/// steps the same Env after the twenty-fourth wait (WP-194). `--twenty-fifth-continued-depth-json`
/// steps the same Env after the twenty-fifth wait (WP-200). `--twenty-sixth-continued-depth-json`
/// steps the same Env after the twenty-sixth wait (WP-206). `--twenty-seventh-continued-depth-json`
/// steps the same Env after the twenty-seventh wait (WP-212). `--twenty-eighth-continued-depth-json`
/// steps the same Env after the twenty-eighth wait (WP-218). `--twenty-ninth-continued-depth-json`
/// steps the same Env after the twenty-ninth wait (WP-224). `--thirtieth-continued-depth-json`
/// steps the same Env after the thirtieth wait (WP-230).
#[doc(hidden)]
pub async fn run_usdm_policy_demo_with_live_user_data_source<P, F, Fut>(
    config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    place_order: F,
    user_data_frames: impl IntoIterator<Item = Message>,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
    F: FnMut(UsdmPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<UsdmPlaceOrderResponse, PolicyDemoError>>,
{
    ensure_live_reconciliation_config(&config)?;
    let should_wait = config.wait_for_user_data;
    let mut place_order = place_order;
    let mut frames: VecDeque<Message> = user_data_frames.into_iter().collect();
    let (config, mut env, mut rx, mut report) =
        prepare_usdm_policy_demo_with_placer(config, policy, policy_source, &mut place_order)
            .await?;
    if should_wait {
        report.reconciliations = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
    }
    let mut report = finish_policy_demo_report(&config, &mut env, policy, report)?;
    let extra = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra, &mut report).await?;
    finish_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_second_fills(&config, &mut env, policy, &mut report)?;
    let extra2 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra2, &mut report).await?;
    finish_second_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra2 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_third_fills(&config, &mut env, policy, &mut report)?;
    let extra3 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra3, &mut report).await?;
    finish_third_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra3 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra4 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra4, &mut report).await?;
    finish_fourth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra4 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra5 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra5, &mut report).await?;
    finish_fifth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra5 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra6 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra6, &mut report).await?;
    finish_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra6 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra7 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra7, &mut report).await?;
    finish_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra7 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra8 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra8, &mut report).await?;
    finish_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra8 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra9 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra9, &mut report).await?;
    finish_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra9 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_tenth_fills(&config, &mut env, policy, &mut report)?;
    let extra10 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra10, &mut report).await?;
    finish_tenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra10 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_eleventh_fills(&config, &mut env, policy, &mut report)?;
    let extra11 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra11, &mut report).await?;
    finish_eleventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra11 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twelfth_fills(&config, &mut env, policy, &mut report)?;
    let extra12 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra12, &mut report).await?;
    finish_twelfth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra12 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_thirteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra13 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra13, &mut report).await?;
    finish_thirteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra13 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_fourteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra14 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra14, &mut report).await?;
    finish_fourteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra14 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_fifteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra15 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra15, &mut report).await?;
    finish_fifteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra15 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_sixteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra16 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra16, &mut report).await?;
    finish_sixteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra16 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_seventeenth_fills(&config, &mut env, policy, &mut report)?;
    let extra17 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra17, &mut report).await?;
    finish_seventeenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra17 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_eighteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra18 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra18, &mut report).await?;
    finish_eighteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra18 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_nineteenth_fills(&config, &mut env, policy, &mut report)?;
    let extra19 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra19, &mut report).await?;
    finish_nineteenth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra19 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twentieth_fills(&config, &mut env, policy, &mut report)?;
    let extra20 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra20, &mut report).await?;
    finish_twentieth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra20 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_first_fills(&config, &mut env, policy, &mut report)?;
    let extra21 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra21, &mut report).await?;
    finish_twenty_first_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra21 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_second_fills(&config, &mut env, policy, &mut report)?;
    let extra22 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra22, &mut report).await?;
    finish_twenty_second_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra22 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_third_fills(&config, &mut env, policy, &mut report)?;
    let extra23 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra23, &mut report).await?;
    finish_twenty_third_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra23 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_fourth_fills(&config, &mut env, policy, &mut report)?;
    let extra24 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra24, &mut report).await?;
    finish_twenty_fourth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra24 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_fifth_fills(&config, &mut env, policy, &mut report)?;
    let extra25 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra25, &mut report).await?;
    finish_twenty_fifth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra25 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_sixth_fills(&config, &mut env, policy, &mut report)?;
    let extra26 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra26, &mut report).await?;
    finish_twenty_sixth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra26 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_seventh_fills(&config, &mut env, policy, &mut report)?;
    let extra27 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra27, &mut report).await?;
    finish_twenty_seventh_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra27 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_eighth_fills(&config, &mut env, policy, &mut report)?;
    let extra28 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra28, &mut report).await?;
    finish_twenty_eighth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra28 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_twenty_ninth_fills(&config, &mut env, policy, &mut report)?;
    let extra29 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra29, &mut report).await?;
    finish_twenty_ninth_continued_user_data(&config, &mut env, &mut report)?;
    if should_wait && extra29 > 0 {
        let rows = wait_usdm_live_reconciliations_from(&report, || {
            let message = frames.pop_front();
            async move { Ok(message) }
        })
        .await?;
        merge_continued_reconciliation_rows(&mut env, &mut report, rows);
    }
    continue_policy_demo_after_thirtieth_fills(&config, &mut env, policy, &mut report)?;
    let extra30 = append_continued_usdm_orders(&config, &mut rx, &mut report);
    place_continued_usdm_orders(&config, &mut place_order, extra30, &mut report).await?;
    Ok(report)
}

pub fn reconcile_policy_demo_report(
    report: &mut PolicyDemoReport,
    messages: impl IntoIterator<Item = Message>,
) {
    report.reconciliations = match report.venue {
        DemoVenue::Spot => reconcile_spot_policy_demo_user_data(report, messages),
        DemoVenue::Usdm => reconcile_usdm_policy_demo_user_data(report, messages),
    };
    write_extra_symbol_fills_into_report(report);
}

/// Write extra-symbol FILLED rows into [`Env::position_for`] for that pair.
///
/// Primary-book inventory stays on the policy-step path. Unknown / non-FILLED
/// rows are ignored. The same helper seeds
/// [`PolicyDemoReport::extra_symbol_inventory`].
pub fn apply_extra_symbol_fills_to_env<E>(env: &mut Env<E>, report: &PolicyDemoReport)
where
    E: trolly_strategy::StreamEgress,
{
    for reconciliation in &report.reconciliations {
        if !reconciliation_is_extra_symbol_fill(report, reconciliation) {
            continue;
        }
        let Some(action) = Action::from_side(&reconciliation.side) else {
            continue;
        };
        env.apply_fill(&reconciliation.symbol, action);
    }
}

fn reconciliation_is_extra_symbol_fill(
    report: &PolicyDemoReport,
    reconciliation: &PolicyDemoReconciliation,
) -> bool {
    reconciliation.terminal
        && reconciliation.status.eq_ignore_ascii_case("FILLED")
        && !reconciliation.symbol.eq_ignore_ascii_case(&report.symbol)
}

fn write_extra_symbol_fills_into_report(report: &mut PolicyDemoReport) {
    let mut env = env_for_extra_symbol_fills(report);
    apply_extra_symbol_fills_to_env(&mut env, report);
    report.extra_symbol_inventory = extra_symbol_positions(&env, report);
}

fn env_for_extra_symbol_fills(report: &PolicyDemoReport) -> Env<RecordingEgress> {
    let mut config = EnvConfig::new(report.symbol.clone());
    let mut extras = report.observation_symbols.clone();
    extras.push(report.dispatch_symbol.clone());
    extras.extend(report.receipts.iter().map(|receipt| receipt.symbol.clone()));
    extras.extend(
        report
            .reconciliations
            .iter()
            .map(|reconciliation| reconciliation.symbol.clone()),
    );
    config.observe_symbols(extras);
    Env::new(config, RecordingEgress::default())
}

fn extra_symbol_positions<E: trolly_strategy::StreamEgress>(
    env: &Env<E>,
    report: &PolicyDemoReport,
) -> Vec<PolicyDemoSymbolInventory> {
    env.tracked_symbols()
        .into_iter()
        .filter(|symbol| !symbol.eq_ignore_ascii_case(&report.symbol))
        .filter(|symbol| {
            report.reconciliations.iter().any(|reconciliation| {
                reconciliation_is_extra_symbol_fill(report, reconciliation)
                    && reconciliation.symbol.eq_ignore_ascii_case(symbol)
            })
        })
        .map(|symbol| PolicyDemoSymbolInventory {
            symbol: symbol.to_string(),
            position: env.position_for(symbol),
        })
        .collect()
}

pub fn policy_demo_user_data_messages_from_json(
    input: &str,
) -> Result<Vec<Message>, PolicyDemoError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return match value {
            Value::Array(values) => values
                .into_iter()
                .map(json_value_to_message)
                .collect::<Result<Vec<_>, _>>(),
            other => Ok(vec![json_value_to_message(other)?]),
        };
    }

    Ok(input
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| Message::Text(line.to_owned().into()))
        .collect())
}

fn json_value_to_message(value: Value) -> Result<Message, PolicyDemoError> {
    match value {
        Value::String(text) => Ok(Message::Text(text.into())),
        other => serde_json::to_string(&other)
            .map(|text| Message::Text(text.into()))
            .map_err(|err| PolicyDemoError::ReconciliationInput(err.to_string())),
    }
}

fn reconcile_spot_policy_demo_user_data(
    report: &PolicyDemoReport,
    messages: impl IntoIterator<Item = Message>,
) -> Vec<PolicyDemoReconciliation> {
    let mut state = ReconciliationState::from_report(report);
    if state.is_empty() {
        return Vec::new();
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let account = Arc::new(Mutex::new(AccountBook::default()));
    let ctx = SpotExecContext {
        events: tx,
        account,
    };
    let symbols = policy_demo_reconcile_symbols(report);
    let mut hub = build_spot_multiplexor(&symbol_refs(&symbols), ctx);

    for message in messages {
        ingest_spot_user_data(&mut hub, message);
        drain_spot_reconciliation_events(&mut rx, &mut state);
    }

    state.into_reconciliations()
}

fn reconcile_usdm_policy_demo_user_data(
    report: &PolicyDemoReport,
    messages: impl IntoIterator<Item = Message>,
) -> Vec<PolicyDemoReconciliation> {
    let mut state = ReconciliationState::from_report(report);
    if state.is_empty() {
        return Vec::new();
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let ctx = UsdmExecContext::new(Some(tx));
    let symbols = policy_demo_reconcile_symbols(report);
    let mut hub = build_usdm_multiplexor_with_context(&symbol_refs(&symbols), ctx);

    for message in messages {
        ingest_usdm_user_data(&mut hub, message);
        drain_usdm_reconciliation_events(&mut rx, &mut state);
    }

    state.into_reconciliations()
}

struct ReconciliationState {
    targets: Vec<(i64, String)>,
    reconciliations: Vec<PolicyDemoReconciliation>,
    seen: HashSet<(i64, String)>,
}

impl ReconciliationState {
    fn from_report(report: &PolicyDemoReport) -> Self {
        Self {
            targets: policy_demo_reconciliation_targets(report),
            reconciliations: Vec::new(),
            seen: HashSet::new(),
        }
    }

    /// Seed already-matched rows so a second live wait only blocks on new receipts.
    fn from_report_with_existing(report: &PolicyDemoReport) -> Self {
        let mut state = Self::from_report(report);
        for row in &report.reconciliations {
            if state.matches(row.order_id, &row.client_order_id) {
                state.upsert(row.clone());
            }
        }
        state
    }

    fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    fn is_terminal_complete(&self) -> bool {
        !self.targets.is_empty()
            && self.targets.iter().all(|(order_id, client_order_id)| {
                self.reconciliations.iter().any(|reconciliation| {
                    (reconciliation.order_id == *order_id
                        || reconciliation.client_order_id == *client_order_id)
                        && reconciliation.terminal
                })
            })
    }

    fn matches(&self, order_id: i64, client_order_id: &str) -> bool {
        self.targets
            .iter()
            .any(|(target_order_id, target_client_order_id)| {
                *target_order_id == order_id || target_client_order_id == client_order_id
            })
    }

    fn upsert(&mut self, reconciliation: PolicyDemoReconciliation) {
        let key = (
            reconciliation.order_id,
            reconciliation.client_order_id.clone(),
        );
        if !self.seen.insert(key) {
            if let Some(existing) = self.reconciliations.iter_mut().find(|existing| {
                existing.order_id == reconciliation.order_id
                    && existing.client_order_id == reconciliation.client_order_id
            }) {
                *existing = reconciliation;
            }
            return;
        }
        self.reconciliations.push(reconciliation);
    }

    fn into_reconciliations(self) -> Vec<PolicyDemoReconciliation> {
        self.reconciliations
    }
}

fn drain_spot_reconciliation_events(
    rx: &mut mpsc::UnboundedReceiver<SpotUserEvent>,
    state: &mut ReconciliationState,
) {
    while let Ok(event) = rx.try_recv() {
        let SpotUserEvent::ExecutionReport(execution) = event else {
            continue;
        };
        if !state.matches(execution.order_id, &execution.client_order_id) {
            continue;
        }
        state.upsert(PolicyDemoReconciliation {
            venue: DemoVenue::Spot,
            symbol: execution.symbol,
            order_id: execution.order_id,
            client_order_id: execution.client_order_id,
            status: execution.order_status.clone(),
            side: execution.side,
            terminal: is_terminal_order_status(&execution.order_status),
        });
    }
}

fn drain_usdm_reconciliation_events(
    rx: &mut mpsc::UnboundedReceiver<UsdmExecUpdate>,
    state: &mut ReconciliationState,
) {
    while let Ok(event) = rx.try_recv() {
        let UsdmExecUpdate::OrderTrade(execution) = event else {
            continue;
        };
        if !state.matches(execution.order_id, &execution.client_order_id) {
            continue;
        }
        state.upsert(PolicyDemoReconciliation {
            venue: DemoVenue::Usdm,
            symbol: execution.symbol,
            order_id: execution.order_id,
            client_order_id: execution.client_order_id,
            status: execution.order_status.clone(),
            side: execution.side,
            terminal: is_terminal_order_status(&execution.order_status),
        });
    }
}

fn is_terminal_order_status(status: &str) -> bool {
    matches!(status, "FILLED" | "CANCELED" | "EXPIRED" | "REJECTED")
}

fn run_env_policy_harness<E, P>(
    config: &PolicyDemoConfig,
    egress: E,
    policy: &P,
) -> Result<(Env<E>, usize), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let mut env_config = EnvConfig::new(config.symbol.clone());
    env_config.observe_symbols(config.all_symbols());
    env_config.default_qty = config.qty.clone();
    env_config.window_frames = config.window_frames;
    env_config.episode_steps = config.max_steps.max(1) as u64;
    if let Some(symbol) = &config.dispatch_symbol {
        env_config.set_dispatch_symbol(symbol);
    }
    if uses_gaussian_source(config) {
        env_config.use_ladder_with_context_observation();
        // Weekday μ / gaussian_mlp stay `[1, V×5 + 6]` on the primary book.
        env_config.join_ladder_symbols = false;
    } else if config.use_ladder_observation {
        env_config.use_ladder_observation();
    }

    let mut env = Env::new(env_config, egress);
    let messages = depth_messages_for_config(config)?;
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(&mut env, &pinned, messages)
    } else {
        run_offline_policy_harness(&mut env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    Ok((env, steps.len()))
}

fn finish_policy_demo_report<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    mut report: PolicyDemoReport,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    if report.reconciliations.is_empty() {
        if let Some(input) = &config.captured_user_data_json {
            let messages = policy_demo_user_data_messages_from_json(input)?;
            reconcile_policy_demo_report(&mut report, messages);
        }
    }
    apply_extra_symbol_fills_to_env(env, &report);
    report.extra_symbol_inventory = extra_symbol_positions(env, &report);
    continue_policy_demo_after_fills(config, env, policy, &mut report)?;
    Ok(report)
}

fn finish_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_second_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.second_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_third_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.third_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_fourth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.fourth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_fifth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.fifth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_sixth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.sixth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_seventh_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.seventh_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_eighth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.eighth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_ninth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.ninth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_tenth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.tenth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_eleventh_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.eleventh_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twelfth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twelfth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_thirteenth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.thirteenth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_fourteenth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.fourteenth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_fifteenth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.fifteenth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_sixteenth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.sixteenth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_seventeenth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.seventeenth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_eighteenth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.eighteenth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}


fn finish_nineteenth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.nineteenth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twentieth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twentieth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twenty_first_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twenty_first_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twenty_second_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twenty_second_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twenty_third_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twenty_third_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twenty_fourth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twenty_fourth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twenty_fifth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twenty_fifth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twenty_sixth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twenty_sixth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twenty_seventh_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twenty_seventh_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twenty_eighth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twenty_eighth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn finish_twenty_ninth_continued_user_data<E>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
{
    let Some(input) = &config.twenty_ninth_continued_user_data_json else {
        return Ok(());
    };
    let messages = policy_demo_user_data_messages_from_json(input)?;
    if messages.is_empty() {
        return Ok(());
    }
    merge_continued_reconciliations(env, report, messages);
    Ok(())
}

fn merge_continued_reconciliations<E>(
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
    messages: impl IntoIterator<Item = Message>,
) where
    E: trolly_strategy::StreamEgress,
{
    let existing = report.reconciliations.clone();
    reconcile_policy_demo_report(report, messages);
    let continued = std::mem::take(&mut report.reconciliations);
    merge_new_reconciliation_rows(env, report, existing, continued);
}

fn merge_continued_reconciliation_rows<E>(
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
    rows: Vec<PolicyDemoReconciliation>,
) where
    E: trolly_strategy::StreamEgress,
{
    let existing = report.reconciliations.clone();
    merge_new_reconciliation_rows(env, report, existing, rows);
}

fn merge_new_reconciliation_rows<E>(
    env: &mut Env<E>,
    report: &mut PolicyDemoReport,
    existing: Vec<PolicyDemoReconciliation>,
    continued: Vec<PolicyDemoReconciliation>,
) where
    E: trolly_strategy::StreamEgress,
{
    let mut new_rows = Vec::new();
    for row in continued {
        if existing
            .iter()
            .any(|seen| seen.client_order_id == row.client_order_id)
        {
            continue;
        }
        new_rows.push(row);
    }
    report.reconciliations = existing;
    report.reconciliations.extend(new_rows.iter().cloned());
    let mut continued_report = report.clone();
    continued_report.reconciliations = new_rows;
    apply_extra_symbol_fills_to_env(env, &continued_report);
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
}

fn continue_policy_demo_after_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.continued_steps = steps.len();
    report.continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_second_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = second_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.second_continued_steps = steps.len();
    report.second_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_third_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = third_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.third_continued_steps = steps.len();
    report.third_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_fourth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = fourth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.fourth_continued_steps = steps.len();
    report.fourth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_fifth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = fifth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.fifth_continued_steps = steps.len();
    report.fifth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_sixth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = sixth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.sixth_continued_steps = steps.len();
    report.sixth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_seventh_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = seventh_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.seventh_continued_steps = steps.len();
    report.seventh_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_eighth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = eighth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.eighth_continued_steps = steps.len();
    report.eighth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_ninth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = ninth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.ninth_continued_steps = steps.len();
    report.ninth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_tenth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = tenth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.tenth_continued_steps = steps.len();
    report.tenth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_eleventh_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = eleventh_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.eleventh_continued_steps = steps.len();
    report.eleventh_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twelfth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twelfth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twelfth_continued_steps = steps.len();
    report.twelfth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_thirteenth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = thirteenth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.thirteenth_continued_steps = steps.len();
    report.thirteenth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_fourteenth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = fourteenth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.fourteenth_continued_steps = steps.len();
    report.fourteenth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_fifteenth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = fifteenth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.fifteenth_continued_steps = steps.len();
    report.fifteenth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_sixteenth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = sixteenth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.sixteenth_continued_steps = steps.len();
    report.sixteenth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_seventeenth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = seventeenth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.seventeenth_continued_steps = steps.len();
    report.seventeenth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_eighteenth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = eighteenth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.eighteenth_continued_steps = steps.len();
    report.eighteenth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_nineteenth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = nineteenth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.nineteenth_continued_steps = steps.len();
    report.nineteenth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twentieth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twentieth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twentieth_continued_steps = steps.len();
    report.twentieth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twenty_first_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twenty_first_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twenty_first_continued_steps = steps.len();
    report.twenty_first_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}


fn continue_policy_demo_after_twenty_second_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twenty_second_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twenty_second_continued_steps = steps.len();
    report.twenty_second_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twenty_eighth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twenty_eighth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twenty_eighth_continued_steps = steps.len();
    report.twenty_eighth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twenty_ninth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twenty_ninth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twenty_ninth_continued_steps = steps.len();
    report.twenty_ninth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_thirtieth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = thirtieth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.thirtieth_continued_steps = steps.len();
    report.thirtieth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twenty_seventh_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twenty_seventh_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twenty_seventh_continued_steps = steps.len();
    report.twenty_seventh_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twenty_sixth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twenty_sixth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twenty_sixth_continued_steps = steps.len();
    report.twenty_sixth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twenty_fifth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twenty_fifth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twenty_fifth_continued_steps = steps.len();
    report.twenty_fifth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twenty_fourth_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twenty_fourth_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twenty_fourth_continued_steps = steps.len();
    report.twenty_fourth_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continue_policy_demo_after_twenty_third_fills<E, P>(
    config: &PolicyDemoConfig,
    env: &mut Env<E>,
    policy: &P,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    E: trolly_strategy::StreamEgress,
    E::Error: fmt::Debug,
    P: PolicyProvider + ?Sized,
{
    let messages = twenty_third_continued_depth_messages_for_config(config)?;
    if messages.is_empty() {
        return Ok(());
    }
    env.allow_more_steps(messages.len() as u64);
    let steps = if let Some(symbol) = &config.dispatch_symbol {
        let pinned = DispatchSymbolPolicy::new(policy, symbol.clone());
        run_offline_policy_harness(env, &pinned, messages)
    } else {
        run_offline_policy_harness(env, policy, messages)
    }
    .map_err(|err| PolicyDemoError::Harness(err.to_string()))?;
    report.twenty_third_continued_steps = steps.len();
    report.twenty_third_continued_observation = env.last_observation().to_vec();
    report.extra_symbol_inventory = extra_symbol_positions(env, report);
    Ok(())
}

fn continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn second_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.second_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "second continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.second_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "second continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn third_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.third_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "third continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.third_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "third continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn fourth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.fourth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "fourth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.fourth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "fourth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn fifth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.fifth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "fifth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.fifth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "fifth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn sixth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.sixth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "sixth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.sixth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "sixth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn seventh_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.seventh_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "seventh continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.seventh_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "seventh continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn eighth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.eighth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "eighth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.eighth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "eighth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn ninth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.ninth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "ninth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.ninth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "ninth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn tenth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.tenth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "tenth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.tenth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "tenth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn eleventh_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.eleventh_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "eleventh continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.eleventh_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "eleventh continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twelfth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twelfth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twelfth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twelfth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twelfth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn thirteenth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.thirteenth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "thirteenth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.thirteenth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "thirteenth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn fourteenth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.fourteenth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "fourteenth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.fourteenth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "fourteenth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn fifteenth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.fifteenth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "fifteenth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.fifteenth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "fifteenth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn sixteenth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.sixteenth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "sixteenth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.sixteenth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "sixteenth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn seventeenth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.seventeenth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "seventeenth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.seventeenth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "seventeenth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn eighteenth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.eighteenth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "eighteenth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.eighteenth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "eighteenth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn nineteenth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.nineteenth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "nineteenth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.nineteenth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "nineteenth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twentieth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twentieth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twentieth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twentieth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twentieth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twenty_first_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twenty_first_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twenty-first continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twenty_first_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twenty-first continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twenty_second_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twenty_second_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twenty-second continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twenty_second_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twenty-second continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twenty_eighth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twenty_eighth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twenty-eighth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twenty_eighth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twenty-eighth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twenty_ninth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twenty_ninth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twenty-ninth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twenty_ninth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twenty-ninth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn thirtieth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.thirtieth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "thirtieth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.thirtieth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "thirtieth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twenty_seventh_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twenty_seventh_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twenty-seventh continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twenty_seventh_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twenty-seventh continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twenty_sixth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twenty_sixth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twenty-sixth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twenty_sixth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twenty-sixth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twenty_fifth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twenty_fifth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twenty-fifth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twenty_fifth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twenty-fifth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twenty_fourth_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twenty_fourth_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twenty-fourth continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twenty_fourth_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twenty-fourth continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}

fn twenty_third_continued_depth_messages_for_config(
    config: &PolicyDemoConfig,
) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.twenty_third_continued_depth_json {
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            let messages = policy_demo_depth_messages_from_json(trimmed, &config.symbol)?;
            if messages.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "twenty-third continued depth JSON contained no usable frames".into(),
                ));
            }
            return Ok(messages);
        }
    }
    if let Some(messages) = &config.twenty_third_continued_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "twenty-third continued depth source returned no frames".into(),
            ));
        }
        return Ok(messages.clone());
    }
    Ok(Vec::new())
}


fn depth_messages_for_config(config: &PolicyDemoConfig) -> Result<Vec<Message>, PolicyDemoError> {
    if let Some(input) = &config.captured_depth_json {
        let messages = policy_demo_depth_messages_from_json(input, &config.symbol)?;
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "captured depth JSON contained no usable frames".into(),
            ));
        }
        return Ok(truncate_depth_messages(messages, config.max_steps));
    }
    if let Some(messages) = &config.public_depth_messages {
        if messages.is_empty() {
            return Err(PolicyDemoError::DepthInput(
                "public depth source returned no frames".into(),
            ));
        }
        return Ok(truncate_depth_messages(messages.clone(), config.max_steps));
    }
    Ok(synthetic_depth_stream(&config.symbol, config.max_steps))
}

fn truncate_depth_messages(mut messages: Vec<Message>, max_steps: usize) -> Vec<Message> {
    if max_steps > 0 && messages.len() > max_steps {
        messages.truncate(max_steps);
    }
    messages
}

fn policy_demo_reconciliation_targets(report: &PolicyDemoReport) -> Vec<(i64, String)> {
    let mut targets: Vec<(i64, String)> = report
        .receipts
        .iter()
        .map(|receipt| (receipt.order_id, receipt.client_order_id.clone()))
        .collect();
    if !targets.is_empty() {
        return targets;
    }
    match &report.orders {
        PolicyDemoOrders::Spot(orders) => {
            for order in orders {
                if let Some(client_order_id) = &order.new_client_order_id {
                    targets.push((0, client_order_id.clone()));
                }
            }
        }
        PolicyDemoOrders::Usdm(orders) => {
            for order in orders {
                if let Some(client_order_id) = &order.new_client_order_id {
                    targets.push((0, client_order_id.clone()));
                }
            }
        }
    }
    targets
}

fn policy_demo_reconcile_symbols(report: &PolicyDemoReport) -> Vec<String> {
    let mut symbols = Vec::new();
    push_unique_symbol(&mut symbols, &report.symbol);
    push_unique_symbol(&mut symbols, &report.dispatch_symbol);
    for symbol in &report.observation_symbols {
        push_unique_symbol(&mut symbols, symbol);
    }
    for receipt in &report.receipts {
        push_unique_symbol(&mut symbols, &receipt.symbol);
    }
    match &report.orders {
        PolicyDemoOrders::Spot(orders) => {
            for order in orders {
                push_unique_symbol(&mut symbols, &order.symbol);
            }
        }
        PolicyDemoOrders::Usdm(orders) => {
            for order in orders {
                push_unique_symbol(&mut symbols, &order.symbol);
            }
        }
    }
    symbols
}

fn push_unique_symbol(symbols: &mut Vec<String>, symbol: &str) {
    let trimmed = symbol.trim();
    if trimmed.is_empty() {
        return;
    }
    if symbols
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(trimmed))
    {
        return;
    }
    symbols.push(trimmed.to_string());
}

fn symbol_refs(symbols: &[String]) -> Vec<&str> {
    symbols.iter().map(String::as_str).collect()
}

fn policy_demo_dispatch_symbol(config: &PolicyDemoConfig) -> String {
    config
        .dispatch_symbol
        .clone()
        .filter(|symbol| {
            config
                .all_symbols()
                .iter()
                .any(|tracked| tracked.eq_ignore_ascii_case(symbol))
        })
        .unwrap_or_else(|| config.symbol.clone())
}

pub fn policy_demo_depth_source_label(config: &PolicyDemoConfig) -> &'static str {
    if config.captured_depth_json.is_some() {
        "captured-json"
    } else if config.public_depth_messages.is_some() && config.subscribe_public_depth {
        "subscribed"
    } else if config.public_depth_messages.is_some() {
        "injected"
    } else {
        "synthetic"
    }
}

fn should_subscribe_public_depth(config: &PolicyDemoConfig) -> bool {
    config.subscribe_public_depth && config.captured_depth_json.is_none()
}

/// Demo public-depth WebSocket URL for `--subscribe-public-depth` (never production hosts).
pub fn public_depth_stream_url(venue: DemoVenue) -> String {
    match venue {
        DemoVenue::Spot => SPOT_DEMO_MARKET_STREAM_URL.to_string(),
        DemoVenue::Usdm => format!(
            "{}/stream",
            USDM_DEMO_MARKET_STREAM_URL.trim_end_matches('/')
        ),
    }
}

/// Combined-stream name `{symbol}@depth` used in the SUBSCRIBE payload.
pub fn public_depth_stream_name(symbol: &str) -> String {
    format!("{}@depth", symbol.trim().to_ascii_lowercase())
}

/// Binance public depth `SUBSCRIBE` JSON matching the existing depth providers.
pub fn public_depth_subscribe_request_json(symbol: &str) -> String {
    public_depth_subscribe_request_json_for_symbols(std::iter::once(symbol))
}

/// Subscribe one or more `{symbol}@depth` streams on the same demo connection.
pub fn public_depth_subscribe_request_json_for_symbols<I, S>(symbols: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let params: Vec<String> = symbols
        .into_iter()
        .map(|symbol| format!("\"{}\"", public_depth_stream_name(symbol.as_ref())))
        .collect();
    format!(
        r#"{{"method":"SUBSCRIBE","params":[{}],"id":1}}"#,
        params.join(",")
    )
}

/// Demo REST depth snapshot URL for `--subscribe-public-depth` (never production hosts).
pub fn public_depth_snapshot_url(venue: DemoVenue, symbol: &str) -> String {
    match venue {
        DemoVenue::Spot => spot_depth_rest_url(SPOT_DEMO_REST_BASE_URL, symbol, 100),
        DemoVenue::Usdm => usdm_depth_rest_url(USDM_DEMO_REST_BASE_URL, symbol, 100),
    }
}

/// Rebuild snapshot-style depth envelopes from a REST book plus WS diffs.
///
/// Qty `0` removes a level. Diffs with `u`/`lastUpdateId` ≤ the snapshot id are
/// skipped. Each applied snapshot or diff emits the current top of book so
/// `Env` `features_from_event` (`.first()` bid/ask) sees a coherent book.
pub fn policy_demo_messages_from_public_depth_book(
    snapshot_json: &str,
    diff_texts: impl IntoIterator<Item = impl AsRef<str>>,
    default_symbol: &str,
) -> Result<Vec<Message>, PolicyDemoError> {
    policy_demo_messages_from_public_depth_books([snapshot_json], diff_texts, default_symbol)
}

/// Rebuild one local book per snapshot, then apply WS diffs to the matching symbol.
pub fn policy_demo_messages_from_public_depth_books<I, T>(
    snapshot_jsons: I,
    diff_texts: impl IntoIterator<Item = impl AsRef<str>>,
    default_symbol: &str,
) -> Result<Vec<Message>, PolicyDemoError>
where
    I: IntoIterator<Item = T>,
    T: AsRef<str>,
{
    let mut books = BTreeMap::new();
    let mut messages = Vec::new();
    for snapshot_json in snapshot_jsons {
        let snapshot_messages =
            policy_demo_depth_messages_from_json(snapshot_json.as_ref(), default_symbol)?;
        let Some(first) = snapshot_messages.into_iter().next() else {
            continue;
        };
        let snapshot_event = parse_envelope(first).map_err(|err| {
            PolicyDemoError::DepthInput(format!("public depth snapshot envelope: {err}"))
        })?;
        let StreamEvent::Depth(snapshot) = snapshot_event else {
            return Err(PolicyDemoError::DepthInput(
                "public depth snapshot is not a depth frame".into(),
            ));
        };
        let book = PublicDepthBook::from_snapshot(snapshot);
        messages.push(envelope_message(&StreamEvent::Depth(
            book.to_depth_update(),
        )));
        books.insert(book.symbol.clone(), book);
    }
    if books.is_empty() {
        return Err(PolicyDemoError::DepthInput(
            "public depth snapshot contained no usable frames".into(),
        ));
    }
    let diffs = policy_demo_public_depth_messages_from_texts(diff_texts, default_symbol)?;
    for message in diffs {
        let event = parse_envelope(message).map_err(|err| {
            PolicyDemoError::DepthInput(format!("public depth diff envelope: {err}"))
        })?;
        let StreamEvent::Depth(diff) = event else {
            continue;
        };
        let symbol = if diff.symbol.is_empty() {
            default_symbol.to_string()
        } else {
            diff.symbol.clone()
        };
        let applied = if let Some(book) = books.get_mut(&symbol) {
            book.apply_diff(diff).then(|| book.to_depth_update())
        } else {
            let book = PublicDepthBook::from_snapshot(diff);
            let update = book.to_depth_update();
            books.insert(symbol, book);
            Some(update)
        };
        if let Some(update) = applied {
            messages.push(envelope_message(&StreamEvent::Depth(update)));
        }
    }
    Ok(messages)
}

#[derive(Debug, Clone)]
struct PublicDepthBook {
    symbol: String,
    last_update_id: Option<u64>,
    bids: BTreeMap<(i64, String), String>,
    asks: BTreeMap<(i64, String), String>,
}

impl PublicDepthBook {
    fn from_snapshot(snapshot: DepthUpdate) -> Self {
        let mut book = Self {
            symbol: snapshot.symbol,
            last_update_id: snapshot.update_id,
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
        };
        book.replace_side(true, snapshot.bids);
        book.replace_side(false, snapshot.asks);
        book
    }

    fn apply_diff(&mut self, diff: DepthUpdate) -> bool {
        if let Some(update_id) = diff.update_id {
            if let Some(last) = self.last_update_id {
                if update_id <= last {
                    return false;
                }
            }
            self.last_update_id = Some(update_id);
        }
        if !diff.symbol.is_empty() {
            self.symbol = diff.symbol;
        }
        self.apply_side(true, diff.bids);
        self.apply_side(false, diff.asks);
        true
    }

    fn replace_side(&mut self, bids: bool, levels: Vec<PriceLevel>) {
        let side = if bids { &mut self.bids } else { &mut self.asks };
        side.clear();
        for level in levels {
            upsert_level(side, level);
        }
    }

    fn apply_side(&mut self, bids: bool, levels: Vec<PriceLevel>) {
        let side = if bids { &mut self.bids } else { &mut self.asks };
        for level in levels {
            upsert_level(side, level);
        }
    }

    fn to_depth_update(&self) -> DepthUpdate {
        DepthUpdate {
            symbol: self.symbol.clone(),
            bids: self
                .bids
                .iter()
                .rev()
                .map(|((_, price), qty)| PriceLevel {
                    price: price.clone(),
                    qty: qty.clone(),
                })
                .collect(),
            asks: self
                .asks
                .iter()
                .map(|((_, price), qty)| PriceLevel {
                    price: price.clone(),
                    qty: qty.clone(),
                })
                .collect(),
            update_id: self.last_update_id,
        }
    }
}

fn upsert_level(side: &mut BTreeMap<(i64, String), String>, level: PriceLevel) {
    if level.price.is_empty() {
        return;
    }
    let key = price_sort_key(&level.price);
    if is_removed_qty(&level.qty) {
        side.remove(&key);
        return;
    }
    side.insert(key, level.qty);
}

fn price_sort_key(price: &str) -> (i64, String) {
    let value = price.parse::<f64>().unwrap_or(0.0);
    let scaled = (value * 100_000_000.0).round() as i64;
    (scaled, price.to_string())
}

fn is_removed_qty(qty: &str) -> bool {
    qty.trim().is_empty()
        || qty
            .parse::<f64>()
            .map(|value| value == 0.0)
            .unwrap_or(false)
}

/// Parse raw public-depth WebSocket texts. Subscribe acks and empty frames are skipped.
pub fn policy_demo_public_depth_messages_from_texts<I, S>(
    frames: I,
    default_symbol: &str,
) -> Result<Vec<Message>, PolicyDemoError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut messages = Vec::new();
    for frame in frames {
        let text = frame.as_ref().trim();
        if text.is_empty() || is_public_depth_control_frame(text) {
            continue;
        }
        match policy_demo_depth_messages_from_json(text, default_symbol) {
            Ok(parsed) => messages.extend(parsed),
            Err(_) => continue,
        }
    }
    Ok(messages)
}

fn is_public_depth_control_frame(text: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    value.get("result").is_some()
        && value.get("id").is_some()
        && value.get("e").is_none()
        && value.get("data").is_none()
        && value.get("b").is_none()
        && value.get("bids").is_none()
        && value.get("kind").is_none()
}

/// Collect public depth through a mockable text-frame source (offline tests).
pub async fn collect_subscribed_public_depth<S, Fut>(
    symbol: &str,
    max_frames: usize,
    timeout_duration: Duration,
    source: S,
) -> Result<Vec<Message>, PolicyDemoError>
where
    S: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<String>, PolicyDemoError>>,
{
    if timeout_duration.is_zero() {
        return Err(PolicyDemoError::DepthInput(
            "--public-depth-timeout-secs must be greater than zero".into(),
        ));
    }
    let texts = source().await?;
    let messages = policy_demo_public_depth_messages_from_texts(texts, symbol)?;
    if messages.is_empty() {
        return Err(PolicyDemoError::DepthInput(
            "public depth source returned no frames".into(),
        ));
    }
    Ok(truncate_depth_messages(messages, max_frames))
}

/// Split a REST-style snapshot object or a JSON array of snapshots.
pub fn policy_demo_public_depth_snapshot_jsons(
    input: &str,
) -> Result<Vec<String>, PolicyDemoError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(PolicyDemoError::DepthInput(
            "public depth snapshot JSON is empty".into(),
        ));
    }
    let value = serde_json::from_str::<Value>(trimmed).map_err(|err| {
        PolicyDemoError::DepthInput(format!("invalid public depth snapshot JSON: {err}"))
    })?;
    match value {
        Value::Array(values) => {
            if values.is_empty() {
                return Err(PolicyDemoError::DepthInput(
                    "public depth snapshot array is empty".into(),
                ));
            }
            values
                .into_iter()
                .map(|value| {
                    serde_json::to_string(&value).map_err(|err| {
                        PolicyDemoError::DepthInput(format!(
                            "public depth snapshot encode failed: {err}"
                        ))
                    })
                })
                .collect()
        }
        other => serde_json::to_string(&other)
            .map(|text| vec![text])
            .map_err(|err| {
                PolicyDemoError::DepthInput(format!("public depth snapshot encode failed: {err}"))
            }),
    }
}

/// Collect public depth texts and rebuild a local book from a REST-style snapshot.
pub async fn collect_subscribed_public_depth_book<S, Fut>(
    symbol: &str,
    snapshot_json: &str,
    max_frames: usize,
    timeout_duration: Duration,
    source: S,
) -> Result<Vec<Message>, PolicyDemoError>
where
    S: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<String>, PolicyDemoError>>,
{
    if timeout_duration.is_zero() {
        return Err(PolicyDemoError::DepthInput(
            "--public-depth-timeout-secs must be greater than zero".into(),
        ));
    }
    let texts = source().await?;
    let snapshots = policy_demo_public_depth_snapshot_jsons(snapshot_json)?;
    let messages = policy_demo_messages_from_public_depth_books(snapshots, texts, symbol)?;
    if messages.is_empty() {
        return Err(PolicyDemoError::DepthInput(
            "public depth book produced no frames".into(),
        ));
    }
    Ok(truncate_depth_messages(messages, max_frames))
}

/// Live Binance public-depth collector used by `--subscribe-public-depth`.
pub async fn subscribe_binance_public_depth(
    venue: DemoVenue,
    symbol: impl AsRef<str>,
    max_frames: usize,
    timeout_duration: Duration,
) -> Result<Vec<Message>, PolicyDemoError> {
    subscribe_binance_public_depth_symbols(
        venue,
        &[symbol.as_ref().to_string()],
        max_frames,
        timeout_duration,
    )
    .await
}

/// Subscribe and rebuild a local book for each configured policy-demo symbol.
pub async fn subscribe_binance_public_depth_symbols(
    venue: DemoVenue,
    symbols: &[String],
    max_frames: usize,
    timeout_duration: Duration,
) -> Result<Vec<Message>, PolicyDemoError> {
    if timeout_duration.is_zero() {
        return Err(PolicyDemoError::DepthInput(
            "--public-depth-timeout-secs must be greater than zero".into(),
        ));
    }
    let symbols: Vec<String> = if symbols.is_empty() {
        vec!["BTCUSDT".into()]
    } else {
        symbols.to_vec()
    };
    let mut snapshots = Vec::new();
    for symbol in &symbols {
        snapshots.push(fetch_public_depth_snapshot(venue, symbol).await?);
    }
    let mut socket = connect_public_depth_websocket(&public_depth_stream_url(venue)).await?;
    socket
        .send(Message::Text(
            public_depth_subscribe_request_json_for_symbols(&symbols).into(),
        ))
        .await
        .map_err(|err| {
            PolicyDemoError::DepthInput(format!("public depth subscribe send failed: {err}"))
        })?;

    let deadline = Instant::now() + timeout_duration;
    let want = max_frames.max(1);
    let mut texts = Vec::new();
    while texts.len() + snapshots.len() < want {
        let Some(frame) = next_public_depth_message(&mut socket, deadline).await? else {
            break;
        };
        let Message::Text(text) = frame else {
            continue;
        };
        if is_public_depth_control_frame(text.as_str()) {
            continue;
        }
        texts.push(text.to_string());
    }
    let default_symbol = symbols[0].as_str();
    let messages = policy_demo_messages_from_public_depth_books(snapshots, texts, default_symbol)?;
    if messages.is_empty() {
        return Err(PolicyDemoError::DepthInput(
            "timed out waiting for public depth frames".into(),
        ));
    }
    Ok(truncate_depth_messages(messages, max_frames))
}

async fn fetch_public_depth_snapshot(
    venue: DemoVenue,
    symbol: &str,
) -> Result<String, PolicyDemoError> {
    let url = public_depth_snapshot_url(venue, symbol);
    let response = reqwest::Client::new()
        .get(&url)
        .send()
        .await
        .map_err(|err| {
            PolicyDemoError::DepthInput(format!("public depth snapshot request failed: {err}"))
        })?;
    if !response.status().is_success() {
        return Err(PolicyDemoError::DepthInput(format!(
            "public depth snapshot HTTP {}",
            response.status()
        )));
    }
    response.text().await.map_err(|err| {
        PolicyDemoError::DepthInput(format!("public depth snapshot body failed: {err}"))
    })
}

/// Run the harness from mock public-depth WebSocket texts (subscribe acks skipped).
pub async fn run_policy_demo_with_subscribed_public_depth_texts<P, S, Fut>(
    mut config: PolicyDemoConfig,
    policy: &P,
    policy_source: impl Into<String>,
    source: S,
) -> Result<PolicyDemoReport, PolicyDemoError>
where
    P: PolicyProvider + ?Sized,
    S: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<String>, PolicyDemoError>>,
{
    config.subscribe_public_depth = true;
    ensure_public_depth_subscribe_config(&config)?;
    let symbol = config.symbol.clone();
    let max_steps = config.max_steps;
    let timeout = config.public_depth_timeout;
    let snapshot = config.public_depth_snapshot_json.clone();
    run_policy_demo_with_public_depth(config, policy, policy_source, move || async move {
        if let Some(snapshot) = snapshot {
            collect_subscribed_public_depth_book(&symbol, &snapshot, max_steps, timeout, source)
                .await
        } else {
            collect_subscribed_public_depth(&symbol, max_steps, timeout, source).await
        }
    })
    .await
}

pub fn synthetic_depth_stream(symbol: &str, max_steps: usize) -> Vec<Message> {
    (0..max_steps)
        .map(|idx| {
            let bid = 100.0 + idx as f64 * 0.25;
            let ask = bid + 1.0;
            envelope_message(&StreamEvent::Depth(DepthUpdate {
                symbol: symbol.into(),
                bids: vec![PriceLevel {
                    price: format!("{bid:.2}"),
                    qty: "1.0".into(),
                }],
                asks: vec![PriceLevel {
                    price: format!("{ask:.2}"),
                    qty: "1.0".into(),
                }],
                update_id: Some(idx as u64 + 1),
            }))
        })
        .collect()
}

/// Parse captured depth JSON/NDJSON the same way `--reconcile-user-data-json` does:
/// one object, a JSON array, or newline-delimited frames.
///
/// Each frame may already be a normalized [`StreamEvent`] envelope, or a captured
/// Binance combined-stream / raw `depthUpdate` / REST snapshot book. Missing
/// symbols fall back to `default_symbol` so REST snapshots can feed `Env`.
pub fn policy_demo_depth_messages_from_json(
    input: &str,
    default_symbol: &str,
) -> Result<Vec<Message>, PolicyDemoError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(PolicyDemoError::DepthInput(
            "captured depth JSON is empty".into(),
        ));
    }

    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return match value {
            Value::Array(values) => values
                .into_iter()
                .map(|value| json_value_to_depth_message(value, default_symbol))
                .collect::<Result<Vec<_>, _>>(),
            other => Ok(vec![json_value_to_depth_message(other, default_symbol)?]),
        };
    }

    input
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let value = serde_json::from_str(line).map_err(|err| {
                PolicyDemoError::DepthInput(format!("invalid captured depth NDJSON: {err}"))
            })?;
            json_value_to_depth_message(value, default_symbol)
        })
        .collect()
}

fn json_value_to_depth_message(
    value: Value,
    default_symbol: &str,
) -> Result<Message, PolicyDemoError> {
    match value {
        Value::String(text) => {
            let inner = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
            if let Value::String(_) = &inner {
                return Err(PolicyDemoError::DepthInput(
                    "captured depth string frame is not JSON".into(),
                ));
            }
            json_value_to_depth_message(inner, default_symbol)
        }
        other => {
            let event = stream_event_from_captured_depth(&other, default_symbol)?;
            Ok(envelope_message(&event))
        }
    }
}

fn stream_event_from_captured_depth(
    value: &Value,
    default_symbol: &str,
) -> Result<StreamEvent, PolicyDemoError> {
    if value.get("kind").is_some() {
        return serde_json::from_value(value.clone()).map_err(|err| {
            PolicyDemoError::DepthInput(format!("invalid normalized depth envelope: {err}"))
        });
    }

    let data = value.get("data").unwrap_or(value);
    let symbol = data
        .get("s")
        .or_else(|| data.get("symbol"))
        .and_then(json_as_string)
        .filter(|symbol| !symbol.is_empty())
        .unwrap_or_else(|| default_symbol.to_owned());
    let bids = parse_captured_levels(
        data.get("b")
            .or_else(|| data.get("bids"))
            .or_else(|| value.get("bids")),
    );
    let asks = parse_captured_levels(
        data.get("a")
            .or_else(|| data.get("asks"))
            .or_else(|| value.get("asks")),
    );
    if bids.is_empty() && asks.is_empty() {
        return Err(PolicyDemoError::DepthInput(
            "captured depth frame has no bids or asks".into(),
        ));
    }
    let update_id = json_as_u64(
        data.get("u")
            .or_else(|| data.get("lastUpdateId"))
            .or_else(|| data.get("update_id"))
            .or_else(|| value.get("lastUpdateId")),
    );

    Ok(StreamEvent::Depth(DepthUpdate {
        symbol,
        bids,
        asks,
        update_id,
    }))
}

fn parse_captured_levels(value: Option<&Value>) -> Vec<PriceLevel> {
    let Some(Value::Array(levels)) = value else {
        return Vec::new();
    };
    levels
        .iter()
        .filter_map(|level| match level {
            Value::Array(pair) if pair.len() >= 2 => Some(PriceLevel {
                price: json_as_string(&pair[0]).unwrap_or_default(),
                qty: json_as_string(&pair[1]).unwrap_or_default(),
            }),
            Value::Object(map) => Some(PriceLevel {
                price: map
                    .get("price")
                    .and_then(json_as_string)
                    .unwrap_or_default(),
                qty: map.get("qty").and_then(json_as_string).unwrap_or_default(),
            }),
            _ => None,
        })
        .filter(|level| !level.price.is_empty())
        .collect()
}

fn json_as_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn json_as_u64(value: Option<&Value>) -> Option<u64> {
    value.and_then(|value| match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    })
}

fn ensure_demo_order_guard(var: &str) -> Result<(), PolicyDemoError> {
    match env::var(var) {
        Ok(value) if value == "1" => Ok(()),
        _ => Err(PolicyDemoError::MissingDemoOrderGuard { var: var.into() }),
    }
}

fn ensure_public_depth_subscribe_config(config: &PolicyDemoConfig) -> Result<(), PolicyDemoError> {
    if !config.subscribe_public_depth {
        return Ok(());
    }
    if config.public_depth_timeout.is_zero() {
        return Err(PolicyDemoError::DepthInput(
            "--public-depth-timeout-secs must be greater than zero".into(),
        ));
    }
    Ok(())
}

fn ensure_live_reconciliation_config(config: &PolicyDemoConfig) -> Result<(), PolicyDemoError> {
    if !config.wait_for_user_data {
        return Ok(());
    }
    if !config.execute_demo_orders {
        return Err(PolicyDemoError::LiveReconciliation(
            "--wait-for-user-data requires --execute-demo-orders".into(),
        ));
    }
    if config.user_data_timeout.is_zero() {
        return Err(PolicyDemoError::LiveReconciliation(
            "--user-data-timeout-secs must be greater than zero".into(),
        ));
    }
    Ok(())
}

fn drain_spot_orders(
    rx: &mut mpsc::UnboundedReceiver<SpotPlaceOrderRequest>,
) -> Vec<SpotPlaceOrderRequest> {
    let mut orders = Vec::new();
    while let Ok(order) = rx.try_recv() {
        orders.push(order);
    }
    orders
}

fn append_continued_spot_orders(
    config: &PolicyDemoConfig,
    rx: &mut mpsc::UnboundedReceiver<SpotPlaceOrderRequest>,
    report: &mut PolicyDemoReport,
) -> usize {
    let extra = drain_spot_orders(rx);
    if extra.is_empty() {
        return 0;
    }
    if let PolicyDemoOrders::Spot(orders) = &mut report.orders {
        let start = orders.len();
        orders.extend(extra);
        assign_spot_client_order_ids_from(orders, &config.client_order_id_prefix, start);
        return orders.len() - start;
    }
    0
}

fn append_continued_usdm_orders(
    config: &PolicyDemoConfig,
    rx: &mut mpsc::UnboundedReceiver<UsdmPlaceOrderRequest>,
    report: &mut PolicyDemoReport,
) -> usize {
    let extra = drain_usdm_orders(rx);
    if extra.is_empty() {
        return 0;
    }
    if let PolicyDemoOrders::Usdm(orders) = &mut report.orders {
        let start = orders.len();
        orders.extend(extra);
        assign_usdm_client_order_ids_from(orders, &config.client_order_id_prefix, start);
        return orders.len() - start;
    }
    0
}

fn continued_spot_orders(
    report: &PolicyDemoReport,
    extra_count: usize,
) -> Vec<SpotPlaceOrderRequest> {
    match &report.orders {
        PolicyDemoOrders::Spot(orders) if extra_count > 0 && orders.len() >= extra_count => {
            orders[orders.len() - extra_count..].to_vec()
        }
        _ => Vec::new(),
    }
}

fn continued_usdm_orders(
    report: &PolicyDemoReport,
    extra_count: usize,
) -> Vec<UsdmPlaceOrderRequest> {
    match &report.orders {
        PolicyDemoOrders::Usdm(orders) if extra_count > 0 && orders.len() >= extra_count => {
            orders[orders.len() - extra_count..].to_vec()
        }
        _ => Vec::new(),
    }
}

async fn place_continued_spot_orders<F, Fut>(
    config: &PolicyDemoConfig,
    place_order: &mut F,
    extra_count: usize,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    F: FnMut(SpotPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<SpotPlaceOrderResponse, PolicyDemoError>>,
{
    if !config.execute_demo_orders {
        return Ok(());
    }
    for order in continued_spot_orders(report, extra_count) {
        let response = place_order(order).await?;
        report.receipts.push(spot_receipt_from_response(response));
    }
    report.placed_orders = report.receipts.len();
    Ok(())
}

async fn place_continued_usdm_orders<F, Fut>(
    config: &PolicyDemoConfig,
    place_order: &mut F,
    extra_count: usize,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError>
where
    F: FnMut(UsdmPlaceOrderRequest) -> Fut,
    Fut: Future<Output = Result<UsdmPlaceOrderResponse, PolicyDemoError>>,
{
    if !config.execute_demo_orders {
        return Ok(());
    }
    for order in continued_usdm_orders(report, extra_count) {
        let response = place_order(order).await?;
        report.receipts.push(usdm_receipt_from_response(response));
    }
    report.placed_orders = report.receipts.len();
    Ok(())
}

async fn place_continued_spot_demo_orders(
    credentials: DemoCredentials,
    extra_count: usize,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError> {
    let extra = continued_spot_orders(report, extra_count);
    if extra.is_empty() {
        return Ok(());
    }
    let extra_receipts = place_spot_demo_orders(credentials, &extra).await?;
    report.receipts.extend(extra_receipts);
    report.placed_orders = report.receipts.len();
    Ok(())
}

async fn place_continued_usdm_demo_orders(
    credentials: DemoCredentials,
    extra_count: usize,
    report: &mut PolicyDemoReport,
) -> Result<(), PolicyDemoError> {
    let extra = continued_usdm_orders(report, extra_count);
    if extra.is_empty() {
        return Ok(());
    }
    let extra_receipts = place_usdm_demo_orders(credentials, &extra).await?;
    report.receipts.extend(extra_receipts);
    report.placed_orders = report.receipts.len();
    Ok(())
}

fn drain_usdm_orders(
    rx: &mut mpsc::UnboundedReceiver<UsdmPlaceOrderRequest>,
) -> Vec<UsdmPlaceOrderRequest> {
    let mut orders = Vec::new();
    while let Ok(order) = rx.try_recv() {
        orders.push(order);
    }
    orders
}

async fn place_spot_demo_orders(
    credentials: DemoCredentials,
    orders: &[SpotPlaceOrderRequest],
) -> Result<Vec<PolicyDemoReceipt>, PolicyDemoError> {
    let client = SpotOrderClient::new(
        SpotCredentials {
            api_key: credentials.api_key,
            secret_key: credentials.secret_key,
        },
        SpotNativeTlsTransport::new(),
    )
    .with_base_url(SPOT_DEMO_ORDER_BASE_URL);

    let mut receipts = Vec::new();
    for order in orders.iter().cloned() {
        let response = client
            .place_order(order)
            .await
            .map_err(PolicyDemoError::SpotPlaceOrder)?;
        receipts.push(spot_receipt_from_response(response));
    }
    Ok(receipts)
}

async fn place_usdm_demo_orders(
    credentials: DemoCredentials,
    orders: &[UsdmPlaceOrderRequest],
) -> Result<Vec<PolicyDemoReceipt>, PolicyDemoError> {
    let client = UsdmOrderClient::new(
        UsdmCredentials {
            api_key: credentials.api_key,
            secret_key: credentials.secret_key,
        },
        UsdmNativeTlsTransport::new(),
    )
    .with_base_url(USDM_DEMO_REST_BASE_URL);

    let mut receipts = Vec::new();
    for order in orders.iter().cloned() {
        let response = client
            .place_order(order)
            .await
            .map_err(PolicyDemoError::UsdmPlaceOrder)?;
        receipts.push(usdm_receipt_from_response(response));
    }
    Ok(receipts)
}

async fn prepare_spot_live_user_data(
    credentials: &DemoCredentials,
    timeout_duration: Duration,
) -> Result<DemoWebSocket, PolicyDemoError> {
    let stream = BinanceSpotUserStream::demo(SpotCredentials {
        api_key: credentials.api_key.clone(),
        secret_key: credentials.secret_key.clone(),
    });
    let mut socket = connect_demo_websocket(&stream.websocket_url()).await?;
    socket
        .send(Message::Text(stream.subscribe_request_json().into()))
        .await
        .map_err(|err| {
            PolicyDemoError::LiveReconciliation(format!(
                "spot demo user-data subscribe send failed: {err}"
            ))
        })?;
    wait_for_spot_subscribe_ack(&mut socket, timeout_duration).await?;
    Ok(socket)
}

async fn wait_for_spot_subscribe_ack(
    socket: &mut DemoWebSocket,
    timeout_duration: Duration,
) -> Result<(), PolicyDemoError> {
    timeout(timeout_duration, async {
        while let Some(frame) = socket.next().await {
            let frame = frame.map_err(|err| {
                PolicyDemoError::LiveReconciliation(format!(
                    "spot demo user-data subscribe ack read failed: {err}"
                ))
            })?;
            let Message::Text(text) = frame else {
                continue;
            };
            let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if value.get("result").is_some() && value.get("id").is_some() {
                return Ok(());
            }
        }
        Err(PolicyDemoError::LiveReconciliation(
            "spot demo user-data stream closed before subscribe ack".into(),
        ))
    })
    .await
    .map_err(|_| {
        PolicyDemoError::LiveReconciliation(
            "timed out waiting for spot demo user-data subscribe ack".into(),
        )
    })?
}

struct UsdmLiveUserData {
    socket: DemoWebSocket,
    listen_client: ListenKeyClient,
}

async fn prepare_usdm_live_user_data(
    credentials: &DemoCredentials,
) -> Result<UsdmLiveUserData, PolicyDemoError> {
    let credentials = UsdmCredentials {
        api_key: credentials.api_key.clone(),
        secret_key: credentials.secret_key.clone(),
    };
    let listen_client = ListenKeyClient::demo(credentials);
    let listen_key = listen_client
        .create()
        .await
        .map_err(usdm_listen_key_error)?;
    let stream = UsdmUserDataStream::demo(&listen_key)
        .with_events_filter("ORDER_TRADE_UPDATE/ACCOUNT_UPDATE");
    let socket = connect_demo_websocket(&stream.websocket_url()).await?;
    listen_client
        .keepalive()
        .await
        .map_err(usdm_listen_key_error)?;
    Ok(UsdmLiveUserData {
        socket,
        listen_client,
    })
}

async fn connect_demo_websocket(url: &str) -> Result<DemoWebSocket, PolicyDemoError> {
    let uri: Uri = url.parse().map_err(|err| {
        PolicyDemoError::LiveReconciliation(format!("invalid demo user-data websocket URL: {err}"))
    })?;
    trolly_stream::connect(uri).await.map_err(|err| {
        PolicyDemoError::LiveReconciliation(format!(
            "demo user-data websocket connect failed: {err}"
        ))
    })
}

async fn connect_public_depth_websocket(url: &str) -> Result<DemoWebSocket, PolicyDemoError> {
    let uri: Uri = url.parse().map_err(|err| {
        PolicyDemoError::DepthInput(format!("invalid public depth websocket URL: {err}"))
    })?;
    trolly_stream::connect(uri).await.map_err(|err| {
        PolicyDemoError::DepthInput(format!("public depth websocket connect failed: {err}"))
    })
}

async fn next_public_depth_message(
    socket: &mut DemoWebSocket,
    deadline: Instant,
) -> Result<Option<Message>, PolicyDemoError> {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        let remaining = deadline.saturating_duration_since(now);
        let frame = match timeout(remaining, socket.next()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(Some(Err(err))) => {
                return Err(PolicyDemoError::DepthInput(format!(
                    "public depth stream read failed: {err}"
                )));
            }
            Ok(None) | Err(_) => return Ok(None),
        };
        match frame {
            Message::Text(_) | Message::Binary(_) => return Ok(Some(frame)),
            _ => continue,
        }
    }
}

fn usdm_listen_key_error(err: ListenKeyError) -> PolicyDemoError {
    PolicyDemoError::LiveReconciliation(format!("USDM demo listenKey lifecycle failed: {err}"))
}

async fn wait_spot_live_reconciliations(
    socket: &mut DemoWebSocket,
    report: &PolicyDemoReport,
    timeout_duration: Duration,
) -> Result<Vec<PolicyDemoReconciliation>, PolicyDemoError> {
    let mut state = ReconciliationState::from_report_with_existing(report);
    if state.is_empty() || state.is_terminal_complete() {
        return Ok(state.into_reconciliations());
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let account = Arc::new(Mutex::new(AccountBook::default()));
    let ctx = SpotExecContext {
        events: tx,
        account,
    };
    let symbols = policy_demo_reconcile_symbols(report);
    let mut hub = build_spot_multiplexor(&symbol_refs(&symbols), ctx);
    let deadline = Instant::now() + timeout_duration;

    while !state.is_terminal_complete() {
        let Some(message) = next_live_user_data_message(socket, deadline, "spot").await? else {
            break;
        };
        ingest_spot_user_data(&mut hub, message);
        drain_spot_reconciliation_events(&mut rx, &mut state);
    }

    Ok(state.into_reconciliations())
}

async fn wait_usdm_live_reconciliations(
    socket: &mut DemoWebSocket,
    report: &PolicyDemoReport,
    timeout_duration: Duration,
) -> Result<Vec<PolicyDemoReconciliation>, PolicyDemoError> {
    let mut state = ReconciliationState::from_report_with_existing(report);
    if state.is_empty() || state.is_terminal_complete() {
        return Ok(state.into_reconciliations());
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let ctx = UsdmExecContext::new(Some(tx));
    let symbols = policy_demo_reconcile_symbols(report);
    let mut hub = build_usdm_multiplexor_with_context(&symbol_refs(&symbols), ctx);
    let deadline = Instant::now() + timeout_duration;

    while !state.is_terminal_complete() {
        let Some(message) = next_live_user_data_message(socket, deadline, "USDM").await? else {
            break;
        };
        ingest_usdm_user_data(&mut hub, message);
        drain_usdm_reconciliation_events(&mut rx, &mut state);
    }

    Ok(state.into_reconciliations())
}

async fn wait_spot_live_reconciliations_from<S, Fut>(
    report: &PolicyDemoReport,
    mut next_message: S,
) -> Result<Vec<PolicyDemoReconciliation>, PolicyDemoError>
where
    S: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<Message>, PolicyDemoError>>,
{
    let mut state = ReconciliationState::from_report_with_existing(report);
    if state.is_empty() || state.is_terminal_complete() {
        return Ok(state.into_reconciliations());
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let account = Arc::new(Mutex::new(AccountBook::default()));
    let ctx = SpotExecContext {
        events: tx,
        account,
    };
    let symbols = policy_demo_reconcile_symbols(report);
    let mut hub = build_spot_multiplexor(&symbol_refs(&symbols), ctx);

    while !state.is_terminal_complete() {
        let Some(message) = next_message().await? else {
            break;
        };
        ingest_spot_user_data(&mut hub, message);
        drain_spot_reconciliation_events(&mut rx, &mut state);
    }

    Ok(state.into_reconciliations())
}

async fn wait_usdm_live_reconciliations_from<S, Fut>(
    report: &PolicyDemoReport,
    mut next_message: S,
) -> Result<Vec<PolicyDemoReconciliation>, PolicyDemoError>
where
    S: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<Message>, PolicyDemoError>>,
{
    let mut state = ReconciliationState::from_report_with_existing(report);
    if state.is_empty() || state.is_terminal_complete() {
        return Ok(state.into_reconciliations());
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let ctx = UsdmExecContext::new(Some(tx));
    let symbols = policy_demo_reconcile_symbols(report);
    let mut hub = build_usdm_multiplexor_with_context(&symbol_refs(&symbols), ctx);

    while !state.is_terminal_complete() {
        let Some(message) = next_message().await? else {
            break;
        };
        ingest_usdm_user_data(&mut hub, message);
        drain_usdm_reconciliation_events(&mut rx, &mut state);
    }

    Ok(state.into_reconciliations())
}

async fn next_live_user_data_message(
    socket: &mut DemoWebSocket,
    deadline: Instant,
    venue: &str,
) -> Result<Option<Message>, PolicyDemoError> {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        let remaining = deadline.saturating_duration_since(now);
        let frame = match timeout(remaining, socket.next()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(Some(Err(err))) => {
                return Err(PolicyDemoError::LiveReconciliation(format!(
                    "{venue} demo user-data stream read failed: {err}"
                )));
            }
            Ok(None) | Err(_) => return Ok(None),
        };
        match frame {
            Message::Text(_) | Message::Binary(_) => return Ok(Some(frame)),
            _ => continue,
        }
    }
}

fn assign_spot_client_order_ids(orders: &mut [SpotPlaceOrderRequest], prefix: &str) {
    assign_spot_client_order_ids_from(orders, prefix, 0);
}

fn assign_spot_client_order_ids_from(
    orders: &mut [SpotPlaceOrderRequest],
    prefix: &str,
    start_idx: usize,
) {
    for (idx, order) in orders.iter_mut().enumerate().skip(start_idx) {
        if order.new_client_order_id.is_none() {
            order.new_client_order_id = Some(demo_client_order_id(prefix, DemoVenue::Spot, idx));
        }
    }
}

fn assign_usdm_client_order_ids(orders: &mut [UsdmPlaceOrderRequest], prefix: &str) {
    assign_usdm_client_order_ids_from(orders, prefix, 0);
}

fn assign_usdm_client_order_ids_from(
    orders: &mut [UsdmPlaceOrderRequest],
    prefix: &str,
    start_idx: usize,
) {
    for (idx, order) in orders.iter_mut().enumerate().skip(start_idx) {
        if order.new_client_order_id.is_none() {
            order.new_client_order_id = Some(demo_client_order_id(prefix, DemoVenue::Usdm, idx));
        }
    }
}

fn demo_client_order_id(prefix: &str, venue: DemoVenue, idx: usize) -> String {
    let venue = match venue {
        DemoVenue::Spot => "spot",
        DemoVenue::Usdm => "usdm",
    };
    let suffix = format!("{venue}-{idx:04}");
    let mut clean_prefix: String = prefix
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
        .collect();
    if clean_prefix.is_empty() {
        clean_prefix.push_str("trolly-demo");
    }

    let max_prefix_len = 36usize.saturating_sub(suffix.len() + 1);
    clean_prefix.truncate(max_prefix_len);
    format!("{clean_prefix}-{suffix}")
}

fn spot_receipt_from_response(response: SpotPlaceOrderResponse) -> PolicyDemoReceipt {
    PolicyDemoReceipt {
        venue: DemoVenue::Spot,
        symbol: response.symbol,
        order_id: response.order_id,
        client_order_id: response.client_order_id,
        status: response.status,
        side: response.side,
    }
}

fn usdm_receipt_from_response(response: UsdmPlaceOrderResponse) -> PolicyDemoReceipt {
    PolicyDemoReceipt {
        venue: DemoVenue::Usdm,
        symbol: response.symbol,
        order_id: response.order_id,
        client_order_id: response.client_order_id,
        status: response.status,
        side: response.side,
    }
}

fn load_policy(config: &PolicyDemoConfig) -> (CheckpointOrHoldPolicy, String) {
    let window_frames = config.window_frames;
    #[cfg(any(feature = "gym-ort", feature = "gym-torch"))]
    let obs_dim = trolly_gym::sim::microstructure_obs_dim(window_frames);
    #[cfg(not(any(feature = "gym-ort", feature = "gym-torch")))]
    let _ = window_frames;

    let hold_deadzone = inventory_hold_deadzone(config);

    #[cfg(feature = "gym-ort")]
    if let Some(path) = env::var_os("ONNX_MODEL_PATH") {
        return match CheckpointOrHoldPolicy::from_onnx_model(&path, obs_dim) {
            Ok(policy) => (policy, format!("onnx:{}", path.to_string_lossy())),
            Err(err) => (
                CheckpointOrHoldPolicy::hold(),
                format!("hold (ONNX load failed: {err})"),
            ),
        };
    }

    #[cfg(not(feature = "gym-ort"))]
    if env::var_os("ONNX_MODEL_PATH").is_some() {
        return (
            CheckpointOrHoldPolicy::hold(),
            "hold (ONNX_MODEL_PATH ignored; build with --features gym-ort)".into(),
        );
    }

    if let Some(path) = onnx_gaussian_model_path(config) {
        return load_onnx_gaussian_policy(&path, hold_deadzone);
    }

    if let Some(spec) = gaussian_mean_actions_spec(config) {
        return match CheckpointOrHoldPolicy::from_mean_actions_csv(&spec, hold_deadzone) {
            Ok(policy) => (policy, format!("gaussian-mean-actions:{spec}")),
            Err(err) => (
                CheckpointOrHoldPolicy::hold(),
                format!("hold (gaussian mean-actions parse failed: {err})"),
            ),
        };
    }

    if let Some(dir) = gaussian_checkpoint_dir(config) {
        if checkpoint_dir_is_retired(&dir) {
            return (
                CheckpointOrHoldPolicy::hold(),
                format!(
                    "hold (refusing retired unit-lot checkpoint {})",
                    dir.to_string_lossy()
                ),
            );
        }
        if let Some(mu) = exported_mu_onnx_path(&dir) {
            return load_onnx_gaussian_policy(&mu, hold_deadzone);
        }
        return load_gaussian_checkpoint_policy(&dir, hold_deadzone);
    }

    if let Some(mu) = weekday_exported_mu_onnx() {
        return load_onnx_gaussian_policy(&mu, hold_deadzone);
    }

    #[cfg(feature = "gym-torch")]
    {
        if let Some(dir) = env::var_os("CHECKPOINT_DIR") {
            if checkpoint_dir_is_retired(&dir) {
                return (
                    CheckpointOrHoldPolicy::hold(),
                    format!(
                        "hold (refusing retired unit-lot checkpoint {})",
                        dir.to_string_lossy()
                    ),
                );
            }
            if checkpoint_dir_looks_gaussian(&dir) {
                if let Some(mu) = exported_mu_onnx_path(&dir) {
                    return load_onnx_gaussian_policy(&mu, hold_deadzone);
                }
                return load_gaussian_checkpoint_policy(&dir, hold_deadzone);
            }
            return match CheckpointOrHoldPolicy::from_latest_checkpoint_dir(
                &dir,
                obs_dim,
                Default::default(),
            ) {
                Ok(policy) => (policy, format!("torch:{}", dir.to_string_lossy())),
                Err(err) => (
                    CheckpointOrHoldPolicy::hold(),
                    format!("hold (checkpoint load failed: {err})"),
                ),
            };
        }
    }

    #[cfg(not(feature = "gym-torch"))]
    if let Some(dir) = env::var_os("CHECKPOINT_DIR") {
        if checkpoint_dir_looks_gaussian(&dir) {
            if let Some(mu) = exported_mu_onnx_path(&dir) {
                return load_onnx_gaussian_policy(&mu, hold_deadzone);
            }
            return (
                CheckpointOrHoldPolicy::hold(),
                format!(
                    "hold (gaussian checkpoint {} ignored; build with --features gym-torch)",
                    dir.to_string_lossy()
                ),
            );
        }
        return (
            CheckpointOrHoldPolicy::hold(),
            "hold (CHECKPOINT_DIR ignored; build with --features gym-torch)".into(),
        );
    }

    (CheckpointOrHoldPolicy::hold(), "hold".into())
}

fn inventory_hold_deadzone(config: &PolicyDemoConfig) -> f32 {
    env::var("GAUSSIAN_HOLD_DEADZONE")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(config.inventory_hold_deadzone)
}

fn uses_gaussian_source(config: &PolicyDemoConfig) -> bool {
    gaussian_mean_actions_spec(config).is_some()
        || gaussian_checkpoint_dir(config).is_some()
        || onnx_gaussian_model_path(config).is_some()
        || weekday_exported_mu_onnx().is_some()
}

/// Weekday GPU job dir. Used only when `mu.onnx` is already on disk and no
/// other Gaussian source is selected.
pub const WEEKDAY_GAUSSIAN_MLP_DIR: &str =
    "checkpoints/gpu_train_orchestrator/microstructure/gaussian_mlp";

fn weekday_exported_mu_onnx() -> Option<std::ffi::OsString> {
    exported_mu_onnx_path(std::ffi::OsStr::new(WEEKDAY_GAUSSIAN_MLP_DIR))
}

fn exported_mu_onnx_path(dir: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    let path = Path::new(dir).join("mu.onnx");
    path.is_file().then(|| path.into_os_string())
}

fn onnx_gaussian_model_path(config: &PolicyDemoConfig) -> Option<std::ffi::OsString> {
    if let Some(path) = &config.onnx_gaussian_model_path {
        if !path.trim().is_empty() {
            return Some(std::ffi::OsString::from(path));
        }
    }
    env::var_os("ONNX_GAUSSIAN_MODEL_PATH")
}

fn load_onnx_gaussian_policy(
    path: &std::ffi::OsStr,
    hold_deadzone: f32,
) -> (CheckpointOrHoldPolicy, String) {
    #[cfg(feature = "gym-ort")]
    {
        let obs_dim = trolly_gym::sim::ladder_obs_dim(8);
        return match CheckpointOrHoldPolicy::from_onnx_gaussian_model(path, obs_dim, hold_deadzone)
        {
            Ok(policy) => (policy, format!("onnx-gaussian:{}", path.to_string_lossy())),
            Err(err) => (
                CheckpointOrHoldPolicy::hold(),
                format!("hold (ONNX Gaussian load failed: {err})"),
            ),
        };
    }

    #[cfg(not(feature = "gym-ort"))]
    {
        let _ = hold_deadzone;
        (
            CheckpointOrHoldPolicy::hold(),
            format!(
                "hold (ONNX_GAUSSIAN_MODEL_PATH {} ignored; build with --features gym-ort)",
                path.to_string_lossy()
            ),
        )
    }
}

fn gaussian_mean_actions_spec(config: &PolicyDemoConfig) -> Option<String> {
    config
        .gaussian_mean_actions
        .clone()
        .or_else(|| env::var("GAUSSIAN_MEAN_ACTIONS").ok())
        .filter(|spec| !spec.trim().is_empty())
}

fn gaussian_checkpoint_dir(config: &PolicyDemoConfig) -> Option<std::ffi::OsString> {
    if let Some(dir) = &config.gaussian_checkpoint_dir {
        if !dir.trim().is_empty() {
            return Some(std::ffi::OsString::from(dir));
        }
    }
    env::var_os("GAUSSIAN_CHECKPOINT_DIR")
}

fn checkpoint_dir_looks_gaussian(dir: &std::ffi::OsStr) -> bool {
    let text = dir.to_string_lossy();
    text.contains("gaussian_mlp") || text.contains("gaussian_liquid")
}

fn checkpoint_dir_is_retired(dir: &std::ffi::OsStr) -> bool {
    dir.to_string_lossy()
        .contains("_retired_unit_lot_microstructure")
}

fn load_gaussian_checkpoint_policy(
    dir: &std::ffi::OsStr,
    hold_deadzone: f32,
) -> (CheckpointOrHoldPolicy, String) {
    if checkpoint_dir_is_retired(dir) {
        return (
            CheckpointOrHoldPolicy::hold(),
            format!(
                "hold (refusing retired unit-lot checkpoint {})",
                dir.to_string_lossy()
            ),
        );
    }

    #[cfg(feature = "gym-torch")]
    {
        return match CheckpointOrHoldPolicy::from_latest_gaussian_checkpoint_dir(dir, hold_deadzone)
        {
            Ok(policy) => (policy, format!("gaussian-torch:{}", dir.to_string_lossy())),
            Err(err) => (
                CheckpointOrHoldPolicy::hold(),
                format!("hold (gaussian checkpoint load failed: {err})"),
            ),
        };
    }

    #[cfg(not(feature = "gym-torch"))]
    {
        let _ = hold_deadzone;
        (
            CheckpointOrHoldPolicy::hold(),
            format!(
                "hold (gaussian checkpoint {} ignored; build with --features gym-torch)",
                dir.to_string_lossy()
            ),
        )
    }
}
