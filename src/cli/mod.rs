use clap::{Parser, Subcommand, ValueEnum};

use binance_spot_exec::{
    ApiCredentials, NativeTlsTransport, OrderSide, PlaceOrderRequest, SpotOrderClient, TimeInForce,
};

use crate::policy_demo::{
    run_policy_demo, DemoVenue, PolicyDemoConfig, PolicyDemoOrders, PolicyDemoReport,
};

#[derive(Parser)]
#[clap(
    about = "Toy streamer client for crypto applications.",
    long_about = "Toy streamer client for crypto applications.\n\n\
        Goals: build a global order book; stream-native execution and account \
        bookkeeping on Binance spot and USDM (no REST); a strategy layer that \
        consumes multi-symbol stream events and dispatches outbound messages; \
        groundwork for a libtorch.rs training gym fed by trolly streams."
)]
pub struct Cli {
    #[clap(subcommand)]
    command: Commands,
    #[clap(long)]
    pub enable_telemetry: bool,
}

impl Cli {
    pub async fn start(&self) {
        self.command.run().await
    }
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Stream data from an exchange and monitor a metric or structure.
    Monitor {
        #[clap(subcommand)]
        metric: super::monitor::Monitorables,
    },
    /// Place orders on an exchange.
    Execute {
        #[clap(subcommand)]
        command: ExecuteCommands,
    },
}

#[derive(Subcommand, Debug)]
enum ExecuteCommands {
    /// Place a spot order via signed REST.
    PlaceOrder(PlaceOrderArgs),
    /// Run a guarded policy-to-demo-execution bridge.
    PolicyDemo(PolicyDemoArgs),
}

#[derive(Parser, Debug)]
struct PlaceOrderArgs {
    /// Trading pair (e.g. BTCUSDT).
    #[clap(long)]
    symbol: String,
    /// Order side.
    #[clap(long, value_enum)]
    side: CliOrderSide,
    /// Order quantity.
    #[clap(long)]
    qty: String,
    /// Limit price (omit for market orders).
    #[clap(long)]
    price: Option<String>,
    /// Time in force for limit orders (default GTC).
    #[clap(long, value_enum, default_value_t = CliTimeInForce::Gtc)]
    time_in_force: CliTimeInForce,
    /// Binance API key (or set `BINANCE_API_KEY`).
    #[clap(long, env = "BINANCE_API_KEY")]
    api_key: String,
    /// Binance API secret (or set `BINANCE_SECRET_KEY`).
    #[clap(long, env = "BINANCE_SECRET_KEY")]
    secret_key: String,
}

#[derive(Parser, Debug)]
struct PolicyDemoArgs {
    /// Execution venue adapter to exercise.
    #[clap(long, value_enum, default_value_t = PolicyDemoVenue::Spot)]
    venue: PolicyDemoVenue,
    /// Trading pair, or comma-separated pairs (e.g. BTCUSDT,ETHUSDT).
    /// First symbol is the default dispatch / inventory pair; extras join the observation.
    #[clap(long, default_value = "BTCUSDT")]
    symbol: String,
    /// Optional tracked pair for Action::dispatch. Default keeps the first `--symbol`.
    /// Qty stays `--qty`; side stays the policy Buy/Sell/Hold.
    #[clap(long)]
    dispatch_symbol: Option<String>,
    /// Default order quantity emitted by Buy/Sell actions.
    #[clap(long, default_value = "0.01")]
    qty: String,
    /// Observation window frame count.
    #[clap(long, default_value_t = 1)]
    window_frames: usize,
    /// Number of depth observations to feed (synthetic fixture unless `--depth-json` or `--subscribe-public-depth`).
    #[clap(long, default_value_t = 3)]
    max_steps: usize,
    /// Captured depth JSON/NDJSON to ingest into Env instead of the synthetic tape.
    /// Accepts a normalized StreamEvent, a JSON array, NDJSON, or Binance book frames.
    #[clap(long)]
    depth_json: Option<std::path::PathBuf>,
    /// Place generated requests on Binance demo REST. Requires RUN_BINANCE_DEMO_ORDERS=1.
    #[clap(long)]
    execute_demo_orders: bool,
    /// Prefix for deterministic demo client order IDs.
    #[clap(long, default_value = "trolly-demo")]
    client_order_id_prefix: String,
    /// Captured spot executionReport or USDM ORDER_TRADE_UPDATE JSON frames to reconcile.
    #[clap(long)]
    reconcile_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after extra-symbol fill write-back.
    /// Same envelope as `--depth-json`. Unset keeps the harness ending at reconcile.
    #[clap(long)]
    continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after continued-tape placement.
    /// Same envelope as `--reconcile-user-data-json`. First-tape rows stay on the report.
    #[clap(long)]
    continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after continued-tape live/mock fills.
    /// Same envelope as `--continued-depth-json`. Unset keeps the harness ending after the second wait.
    #[clap(long)]
    second_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after second-continued-tape placement.
    /// Same envelope as `--continued-user-data-json`. First-tape and first-continue rows stay.
    #[clap(long)]
    second_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after second-continued-tape live/mock fills.
    /// Same envelope as `--second-continued-depth-json`. Unset keeps the harness ending after the third wait.
    #[clap(long)]
    third_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after third-continued-tape placement.
    /// Same envelope as `--second-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    third_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after third-continued-tape live/mock fills.
    /// Same envelope as `--third-continued-depth-json`. Unset keeps the harness ending after the fourth wait.
    #[clap(long)]
    fourth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after fourth-continued-tape placement.
    /// Same envelope as `--third-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    fourth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after fourth-continued-tape live/mock fills.
    /// Same envelope as `--fourth-continued-depth-json`. Unset keeps the harness ending after the fifth wait.
    #[clap(long)]
    fifth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after fifth-continued-tape placement.
    /// Same envelope as `--fourth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    fifth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after fifth-continued-tape live/mock fills.
    /// Same envelope as `--fifth-continued-depth-json`. Unset keeps the harness ending after the sixth wait.
    #[clap(long)]
    sixth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after sixth-continued-tape placement.
    /// Same envelope as `--fifth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    sixth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after sixth-continued-tape live/mock fills.
    /// Same envelope as `--sixth-continued-depth-json`. Unset keeps the harness ending after the seventh wait.
    #[clap(long)]
    seventh_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after seventh-continued-tape placement.
    /// Same envelope as `--sixth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    seventh_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after seventh-continued-tape live/mock fills.
    /// Same envelope as `--seventh-continued-depth-json`. Unset keeps the harness ending after the eighth wait.
    #[clap(long)]
    eighth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after eighth-continued-tape placement.
    /// Same envelope as `--seventh-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    eighth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after eighth-continued-tape live/mock fills.
    /// Same envelope as `--eighth-continued-depth-json`. Unset keeps the harness ending after the ninth wait.
    #[clap(long)]
    ninth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after ninth-continued-tape placement.
    /// Same envelope as `--eighth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    ninth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after ninth-continued-tape live/mock fills.
    /// Same envelope as `--ninth-continued-depth-json`. Unset keeps the harness ending after the tenth wait.
    #[clap(long)]
    tenth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after tenth-continued-tape placement.
    /// Same envelope as `--ninth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    tenth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after tenth-continued-tape live/mock fills.
    /// Same envelope as `--tenth-continued-depth-json`. Unset keeps the harness ending after the eleventh wait.
    #[clap(long)]
    eleventh_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after eleventh-continued-tape placement.
    /// Same envelope as `--tenth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    eleventh_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after eleventh-continued-tape live/mock fills.
    /// Same envelope as `--eleventh-continued-depth-json`. Unset keeps the harness ending after the twelfth wait.
    #[clap(long)]
    twelfth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twelfth-continued-tape placement.
    /// Same envelope as `--eleventh-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twelfth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twelfth-continued-tape live/mock fills.
    /// Same envelope as `--twelfth-continued-depth-json`. Unset keeps the harness ending after the thirteenth wait.
    #[clap(long)]
    thirteenth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after thirteenth-continued-tape placement.
    /// Same envelope as `--twelfth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    thirteenth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after thirteenth-continued-tape live/mock fills.
    /// Same envelope as `--thirteenth-continued-depth-json`. Unset keeps the harness ending after the fourteenth wait.
    #[clap(long)]
    fourteenth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after fourteenth-continued-tape placement.
    /// Same envelope as `--thirteenth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    fourteenth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after fourteenth-continued-tape live/mock fills.
    /// Same envelope as `--fourteenth-continued-depth-json`. Unset keeps the harness ending after the fifteenth wait.
    #[clap(long)]
    fifteenth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after fifteenth-continued-tape placement.
    /// Same envelope as `--fourteenth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    fifteenth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after fifteenth-continued-tape live/mock fills.
    /// Same envelope as `--fifteenth-continued-depth-json`. Unset keeps the harness ending after the sixteenth wait.
    #[clap(long)]
    sixteenth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after sixteenth-continued-tape placement.
    /// Same envelope as `--fifteenth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    sixteenth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after sixteenth-continued-tape live/mock fills.
    /// Same envelope as `--sixteenth-continued-depth-json`. Unset keeps the harness ending after the seventeenth wait.
    #[clap(long)]
    seventeenth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after seventeenth-continued-tape placement.
    /// Same envelope as `--sixteenth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    seventeenth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after seventeenth-continued-tape live/mock fills.
    /// Same envelope as `--seventeenth-continued-depth-json`. Unset keeps the harness ending after the eighteenth wait.
    #[clap(long)]
    eighteenth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after eighteenth-continued-tape placement.
    /// Same envelope as `--seventeenth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    eighteenth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after eighteenth-continued-tape live/mock fills.
    /// Same envelope as `--eighteenth-continued-depth-json`. Unset keeps the harness ending after the nineteenth wait.
    #[clap(long)]
    nineteenth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after nineteenth-continued-tape placement.
    /// Same envelope as `--eighteenth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    nineteenth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after nineteenth-continued-tape live/mock fills.
    /// Same envelope as `--nineteenth-continued-depth-json`. Unset keeps the harness ending after the twentieth wait.
    #[clap(long)]
    twentieth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twentieth-continued-tape placement.
    /// Same envelope as `--nineteenth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twentieth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twentieth-continued-tape live/mock fills.
    /// Same envelope as `--twentieth-continued-depth-json`. Unset keeps the harness ending after the twenty-first wait.
    #[clap(long)]
    twenty_first_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twenty-first-continued-tape placement.
    /// Same envelope as `--twentieth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twenty_first_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twenty-first-continued-tape live/mock fills.
    /// Same envelope as `--twenty-first-continued-depth-json`. Unset keeps the harness ending after the twenty-second wait.
    #[clap(long)]
    twenty_second_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twenty-second-continued-tape placement.
    /// Same envelope as `--twenty-first-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twenty_second_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twenty-second-continued-tape live/mock fills.
    /// Same envelope as `--twenty-second-continued-depth-json`. Unset keeps the harness ending after the twenty-third wait.
    #[clap(long)]
    twenty_third_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twenty-third-continued-tape placement.
    /// Same envelope as `--twenty-second-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twenty_third_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twenty-third-continued-tape live/mock fills.
    /// Same envelope as `--twenty-third-continued-depth-json`. Unset keeps the harness ending after the twenty-fourth wait.
    #[clap(long)]
    twenty_fourth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twenty-fourth-continued-tape placement.
    /// Same envelope as `--twenty-third-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twenty_fourth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twenty-fourth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-fourth-continued-depth-json`. Unset keeps the harness ending after the twenty-fifth wait.
    #[clap(long)]
    twenty_fifth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twenty-fifth-continued-tape placement.
    /// Same envelope as `--twenty-fourth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twenty_fifth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twenty-fifth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-fifth-continued-depth-json`. Unset keeps the harness ending after the twenty-sixth wait.
    #[clap(long)]
    twenty_sixth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twenty-sixth-continued-tape placement.
    /// Same envelope as `--twenty-fifth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twenty_sixth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twenty-sixth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-sixth-continued-depth-json`. Unset keeps the harness ending after the twenty-seventh wait.
    #[clap(long)]
    twenty_seventh_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twenty-seventh-continued-tape placement.
    /// Same envelope as `--twenty-sixth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twenty_seventh_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twenty-seventh-continued-tape live/mock fills.
    /// Same envelope as `--twenty-seventh-continued-depth-json`. Unset keeps the harness ending after the twenty-eighth wait.
    #[clap(long)]
    twenty_eighth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twenty-eighth-continued-tape placement.
    /// Same envelope as `--twenty-seventh-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twenty_eighth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twenty-eighth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-eighth-continued-depth-json`. Unset keeps the harness ending after the twenty-ninth wait.
    #[clap(long)]
    twenty_ninth_continued_depth_json: Option<std::path::PathBuf>,
    /// Captured user-data JSON/NDJSON matched after twenty-ninth-continued-tape placement.
    /// Same envelope as `--twenty-eighth-continued-user-data-json`. Earlier hops stay on the report.
    #[clap(long)]
    twenty_ninth_continued_user_data_json: Option<std::path::PathBuf>,
    /// Injected depth JSON/NDJSON stepped after twenty-ninth-continued-tape live/mock fills.
    /// Same envelope as `--twenty-ninth-continued-depth-json`. Unset keeps the harness ending after the thirtieth wait.
    #[clap(long)]
    thirtieth_continued_depth_json: Option<std::path::PathBuf>,
    /// After guarded demo placement, wait on the Binance demo user-data stream for receipts.
    #[clap(
        long,
        requires = "execute_demo_orders",
        conflicts_with = "reconcile_user_data_json"
    )]
    wait_for_user_data: bool,
    /// Maximum seconds to wait for live demo user-data reconciliation.
    #[clap(long, default_value_t = 45)]
    user_data_timeout_secs: u64,
    /// Subscribe to Binance public depth (demo market stream matching `--venue`).
    /// Feeds frames through the WP-042 hook. `--depth-json` still wins.
    #[clap(long, requires = "public_depth_timeout_secs")]
    subscribe_public_depth: bool,
    /// Maximum seconds to collect public depth frames. Required with `--subscribe-public-depth`.
    #[clap(long)]
    public_depth_timeout_secs: Option<u64>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum PolicyDemoVenue {
    Spot,
    Usdm,
}

impl From<PolicyDemoVenue> for DemoVenue {
    fn from(value: PolicyDemoVenue) -> Self {
        match value {
            PolicyDemoVenue::Spot => DemoVenue::Spot,
            PolicyDemoVenue::Usdm => DemoVenue::Usdm,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum CliOrderSide {
    Buy,
    Sell,
}

impl From<CliOrderSide> for OrderSide {
    fn from(value: CliOrderSide) -> Self {
        match value {
            CliOrderSide::Buy => OrderSide::Buy,
            CliOrderSide::Sell => OrderSide::Sell,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum, Default)]
enum CliTimeInForce {
    #[default]
    Gtc,
    Ioc,
    Fok,
}

impl From<CliTimeInForce> for TimeInForce {
    fn from(value: CliTimeInForce) -> Self {
        match value {
            CliTimeInForce::Gtc => TimeInForce::Gtc,
            CliTimeInForce::Ioc => TimeInForce::Ioc,
            CliTimeInForce::Fok => TimeInForce::Fok,
        }
    }
}

pub trait Run {
    async fn run(&self);
}

impl Run for Commands {
    async fn run(&self) {
        match self {
            Self::Monitor {
                metric: super::monitor::Monitorables::Depth(args),
            } => {
                use super::monitor::Monitor;
                args.monitor().await;
            }
            Self::Execute { command } => command.run().await,
        };
    }
}

impl Run for ExecuteCommands {
    async fn run(&self) {
        match self {
            Self::PlaceOrder(args) => args.run().await,
            Self::PolicyDemo(args) => args.run().await,
        }
    }
}

impl PlaceOrderArgs {
    async fn run(&self) {
        let request = if let Some(price) = &self.price {
            PlaceOrderRequest::limit(
                &self.symbol,
                self.side.into(),
                &self.qty,
                price,
                self.time_in_force.into(),
            )
        } else {
            PlaceOrderRequest::market(&self.symbol, self.side.into(), &self.qty)
        };

        let client = SpotOrderClient::new(
            ApiCredentials {
                api_key: self.api_key.clone(),
                secret_key: self.secret_key.clone(),
            },
            NativeTlsTransport::new(),
        );

        match client.place_order(request).await {
            Ok(ack) => {
                println!(
                    "order placed: id={} symbol={} status={} side={} qty={}",
                    ack.order_id, ack.symbol, ack.status, ack.side, ack.orig_qty
                );
            }
            Err(err) => {
                eprintln!("order placement failed: {err}");
                std::process::exit(1);
            }
        }
    }
}

impl PolicyDemoArgs {
    async fn run(&self) {
        let mut config = PolicyDemoConfig::new(self.venue.into(), self.symbol.clone());
        if let Some(symbol) = &self.dispatch_symbol {
            config.set_dispatch_symbol(symbol);
        }
        config.qty = self.qty.clone();
        config.window_frames = self.window_frames;
        config.max_steps = self.max_steps;
        config.execute_demo_orders = self.execute_demo_orders;
        config.client_order_id_prefix = self.client_order_id_prefix.clone();
        config.wait_for_user_data = self.wait_for_user_data;
        config.user_data_timeout = std::time::Duration::from_secs(self.user_data_timeout_secs);
        config.subscribe_public_depth = self.subscribe_public_depth;
        if let Some(secs) = self.public_depth_timeout_secs {
            config.public_depth_timeout = std::time::Duration::from_secs(secs);
        }
        if let Some(path) = &self.depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.captured_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.reconcile_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.captured_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.second_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.second_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.second_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.second_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.third_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.third_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.third_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.third_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.fourth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.fourth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.fourth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.fourth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.fifth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.fifth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.fifth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.fifth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.sixth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.sixth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.sixth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.sixth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.seventh_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.seventh_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.seventh_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.seventh_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.eighth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.eighth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.eighth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.eighth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.ninth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.ninth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.ninth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.ninth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.tenth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.tenth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.tenth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.tenth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.eleventh_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.eleventh_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.eleventh_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.eleventh_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twelfth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twelfth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twelfth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twelfth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.thirteenth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.thirteenth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.thirteenth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.thirteenth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.fourteenth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.fourteenth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.fourteenth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.fourteenth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.fifteenth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.fifteenth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.fifteenth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.fifteenth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.sixteenth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.sixteenth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.sixteenth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.sixteenth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.seventeenth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.seventeenth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.seventeenth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.seventeenth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.eighteenth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.eighteenth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.eighteenth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.eighteenth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.nineteenth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.nineteenth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.nineteenth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.nineteenth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twentieth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twentieth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twentieth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twentieth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_first_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_first_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_first_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_first_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_second_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_second_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_second_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_second_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_third_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_third_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_third_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_third_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_fourth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_fourth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_fourth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_fourth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_fifth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_fifth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_fifth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_fifth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_sixth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_sixth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_sixth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_sixth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_seventh_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_seventh_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_seventh_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_seventh_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_eighth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_eighth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_eighth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_eighth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_ninth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_ninth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.twenty_ninth_continued_user_data_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.twenty_ninth_continued_user_data_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }
        if let Some(path) = &self.thirtieth_continued_depth_json {
            match std::fs::read_to_string(path) {
                Ok(input) => config.thirtieth_continued_depth_json = Some(input),
                Err(err) => {
                    eprintln!("policy demo failed to read {}: {err}", path.display());
                    std::process::exit(1);
                }
            }
        }

        match run_policy_demo(config).await {
            Ok(report) => print_policy_demo_report(&report),
            Err(err) => {
                eprintln!("policy demo failed: {err}");
                std::process::exit(1);
            }
        }
    }
}

fn print_policy_demo_report(report: &PolicyDemoReport) {
    println!(
        "policy demo: venue={} symbol={} dispatch={} policy={} depth={} steps={} continued_steps={} second_continued_steps={} third_continued_steps={} fourth_continued_steps={} fifth_continued_steps={} sixth_continued_steps={} seventh_continued_steps={} eighth_continued_steps={} ninth_continued_steps={} tenth_continued_steps={} eleventh_continued_steps={} twelfth_continued_steps={} thirteenth_continued_steps={} fourteenth_continued_steps={} fifteenth_continued_steps={} sixteenth_continued_steps={} seventeenth_continued_steps={} eighteenth_continued_steps={} nineteenth_continued_steps={} twentieth_continued_steps={} twenty_first_continued_steps={} twenty_second_continued_steps={} twenty_third_continued_steps={} twenty_fourth_continued_steps={} twenty_fifth_continued_steps={} twenty_sixth_continued_steps={} twenty_seventh_continued_steps={} twenty_eighth_continued_steps={} twenty_ninth_continued_steps={} thirtieth_continued_steps={} order_requests={} placed_orders={} reconciled_orders={} mode={}",
        report.venue,
        report.display_symbols(),
        report.dispatch_symbol,
        report.policy_source,
        report.depth_source,
        report.steps,
        report.continued_steps,
        report.second_continued_steps,
        report.third_continued_steps,
        report.fourth_continued_steps,
        report.fifth_continued_steps,
        report.sixth_continued_steps,
        report.seventh_continued_steps,
        report.eighth_continued_steps,
        report.ninth_continued_steps,
        report.tenth_continued_steps,
        report.eleventh_continued_steps,
        report.twelfth_continued_steps,
        report.thirteenth_continued_steps,
        report.fourteenth_continued_steps,
        report.fifteenth_continued_steps,
        report.sixteenth_continued_steps,
        report.seventeenth_continued_steps,
        report.eighteenth_continued_steps,
        report.nineteenth_continued_steps,
        report.twentieth_continued_steps,
        report.twenty_first_continued_steps,
        report.twenty_second_continued_steps,
        report.twenty_third_continued_steps,
        report.twenty_fourth_continued_steps,
        report.twenty_fifth_continued_steps,
        report.twenty_sixth_continued_steps,
        report.twenty_seventh_continued_steps,
        report.twenty_eighth_continued_steps,
        report.twenty_ninth_continued_steps,
        report.thirtieth_continued_steps,
        report.order_count(),
        report.placed_orders,
        report.reconciliations.len(),
        if report.execute_demo_orders { "demo-orders" } else { "dry-run" },
    );

    match &report.orders {
        PolicyDemoOrders::Spot(orders) => {
            for (idx, order) in orders.iter().enumerate() {
                println!("spot_order[{idx}]: {order:?}");
            }
        }
        PolicyDemoOrders::Usdm(orders) => {
            for (idx, order) in orders.iter().enumerate() {
                println!("usdm_order[{idx}]: {order:?}");
            }
        }
    }

    for (idx, receipt) in report.receipts.iter().enumerate() {
        println!(
            "receipt[{idx}]: venue={} symbol={} side={} order_id={} client_order_id={} status={}",
            receipt.venue,
            receipt.symbol,
            receipt.side,
            receipt.order_id,
            receipt.client_order_id,
            receipt.status,
        );
    }

    for (idx, reconciliation) in report.reconciliations.iter().enumerate() {
        println!(
            "reconciliation[{idx}]: venue={} symbol={} side={} order_id={} client_order_id={} status={} terminal={}",
            reconciliation.venue,
            reconciliation.symbol,
            reconciliation.side,
            reconciliation.order_id,
            reconciliation.client_order_id,
            reconciliation.status,
            reconciliation.terminal,
        );
    }

    for inventory in &report.extra_symbol_inventory {
        println!(
            "extra_inventory: symbol={} position={}",
            inventory.symbol, inventory.position
        );
    }
}
