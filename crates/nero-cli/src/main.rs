mod bench;
mod server;

use clap::{Parser, Subcommand};
use nero_ax::SnapshotMode;
use nero_core::{BrowserProfile, DevicePreset, MemoryBudget};
use nero_fleet::{BrowserFleet, FleetConfig};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "nero-browser",
    version,
    about = "Ultra-lightweight Rust browser engine for AI agents & bots — adaptive low-RAM multi-thousand-tab scaling with Chromium fidelity."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the Nero Browser server (CDP v1.3 + REST API + HTTP MCP + Live Dashboard)
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 9222)]
        port: u16,
        /// Soft RAM budget ceiling in MB (0 = auto: 25% of host RAM, clamped 1024–4096 MB)
        #[arg(long, default_value_t = 0)]
        max_memory_mb: usize,
        #[arg(long, default_value_t = 96)]
        max_hot_tabs: usize,
        #[arg(long, default_value_t = 512)]
        max_warm_tabs: usize,
        #[arg(long)]
        chromium_bridge: Option<String>,
        #[arg(long, default_value = "linux")]
        device: String,
        #[arg(long, default_value_t = false)]
        block_private_ips: bool,
        #[arg(long)]
        proxy: Option<String>,
        #[arg(long, default_value_t = false)]
        no_external_resources: bool,
        #[arg(long, default_value_t = 128)]
        js_memory_mb: usize,
        #[arg(long, default_value_t = 10000)]
        js_timeout_ms: u64,
        #[arg(long, default_value_t = 48)]
        max_live_js: usize,
        #[arg(long)]
        profile_dir: Option<std::path::PathBuf>,
        #[arg(long)]
        auth_token: Option<String>,
        #[arg(long, default_value_t = false)]
        cors_allow_all: bool,
    },
    /// Run native Model Context Protocol (MCP) server over stdio for AI coding agents
    Mcp {
        /// Soft RAM budget ceiling in MB (0 = auto: 25% of host RAM, clamped 1024–4096 MB)
        #[arg(long, default_value_t = 0)]
        max_memory_mb: usize,
        #[arg(long)]
        chromium_bridge: Option<String>,
    },
    /// Run multi-thousand-tab RAM, throughput, and LZ4 thaw latency benchmark
    Bench {
        #[arg(long, default_value_t = 5000)]
        tabs: usize,
        /// Soft RAM budget ceiling in MB (0 = auto-adaptive)
        #[arg(long, default_value_t = 0)]
        budget_mb: usize,
        #[arg(long, default_value_t = 12)]
        cards_per_page: usize,
        #[arg(long, default_value_t = 50)]
        hot_sample: usize,
    },
    /// One-shot agent fetch: load a URL and output compact AX snapshot, Markdown, or JSON extract
    Fetch {
        url: String,
        #[arg(long, default_value = "compact")]
        format: String,
    },
    /// Fetch a URL, execute JavaScript with Chromium DOM/BOM APIs, and print the JSON result
    Eval {
        url: String,
        expression: String,
    },
    /// Ultra-fast Readability article reader (strips ads/nav/chrome and prints clean Markdown or JSON)
    Read {
        url: String,
        #[arg(long)]
        json: bool,
    },
    /// Discover and optionally filter all images on a page without decoding pixel buffers
    Images {
        url: String,
        #[arg(long)]
        query: Option<String>,
    },
    /// Fast public image search (Wikimedia Commons, NASA, or Openverse)
    ImgSearch {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long, default_value = "wikimedia")]
        provider: String,
    },
    /// Fast open web search (Wikipedia, Hacker News, or arXiv)
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long, default_value = "wikipedia")]
        provider: String,
        #[arg(long)]
        lang: Option<String>,
    },
}

fn parse_device(d: &str) -> BrowserProfile {
    match d.to_ascii_lowercase().as_str() {
        "mac" | "macos" => BrowserProfile::from_preset(DevicePreset::ChromeDesktopMac),
        "win" | "windows" => BrowserProfile::from_preset(DevicePreset::ChromeDesktopWindows),
        "mobile" | "android" => BrowserProfile::from_preset(DevicePreset::ChromeMobileAndroid),
        _ => BrowserProfile::from_preset(DevicePreset::ChromeDesktopLinux),
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Serve {
            host,
            port,
            max_memory_mb,
            max_hot_tabs,
            max_warm_tabs,
            chromium_bridge,
            device,
            block_private_ips,
            proxy,
            no_external_resources,
            js_memory_mb,
            js_timeout_ms,
            max_live_js,
            profile_dir,
            auth_token,
            cors_allow_all,
        } => {
            tracing_subscriber::fmt()
                .with_env_filter(
                    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
                )
                .init();

            let mut budget = MemoryBudget::with_max_mb(max_memory_mb);
            budget.max_hot_tabs = max_hot_tabs;
            budget.max_warm_tabs = max_warm_tabs;

            let mut cfg = FleetConfig {
                budget,
                default_profile: parse_device(&device),
                run_inline_scripts: true,
                load_external_resources: !no_external_resources,
                max_live_js_sessions: max_live_js,
                profile_dir: profile_dir.clone(),
                proxy_url: proxy.clone(),
                chromium_bridge_ws: chromium_bridge.clone(),
                ..FleetConfig::default()
            };
            cfg.security_policy.block_private_ips = block_private_ips;
            cfg.js_options.memory_limit_bytes = js_memory_mb.max(4) * 1024 * 1024;
            cfg.js_options.timeout_ms = js_timeout_ms.max(100);
            let fleet = BrowserFleet::new(cfg);

            let addr = format!("{host}:{port}");
            let app = server::build_app_with_options(
                std::sync::Arc::clone(&fleet),
                addr.clone(),
                auth_token.clone(),
                cors_allow_all,
            );
            let listener = TcpListener::bind(&addr).await?;

            tracing::info!("Nero Browser v1.0.0 listening on http://{addr}");
            tracing::info!("  Dashboard : http://{addr}/");
            tracing::info!("  CDP v1.3  : ws://{addr}/devtools/browser  (HTTP: http://{addr}/json/version)");
            tracing::info!("  REST API  : http://{addr}/v1/tabs");
            tracing::info!("  HTTP MCP  : http://{addr}/mcp");
            tracing::info!("  Engine    : Live QuickJS-NG & ESM | ServiceWorker | Iframes | IndexedDB/Cache/WS | Ring WebCrypto | RTL/Clip/Pseudo");
            tracing::info!("  Security  : block_private_ips={block_private_ips} | auth={}", auth_token.is_some());
            let effective_budget_mb = budget.max_bytes / (1024 * 1024);
            tracing::info!("  RAM Limit : {effective_budget_mb} MB{} (Hot<={max_hot_tabs}, Warm<={max_warm_tabs}, LiveJS<={max_live_js})", if max_memory_mb == 0 { " (auto-adaptive)" } else { "" });
            if let Some(ref pd) = profile_dir {
                tracing::info!("  Profile   : {}", pd.display());
            }
            if let Some(ws) = chromium_bridge {
                tracing::info!("  Blink Escalation Bridge: {ws}");
            }

            let save_on_exit = std::sync::Arc::clone(&fleet);
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
            if profile_dir.is_some() {
                let _ = save_on_exit.save_profile();
            }
        }
        Commands::Mcp {
            max_memory_mb,
            chromium_bridge,
        } => {
            let fleet = BrowserFleet::new(FleetConfig {
                budget: MemoryBudget::with_max_mb(max_memory_mb),
                chromium_bridge_ws: chromium_bridge,
                ..FleetConfig::default()
            });
            nero_mcp::run_stdio_mcp(fleet).await?;
        }
        Commands::Bench {
            tabs,
            budget_mb,
            cards_per_page,
            hot_sample,
        } => {
            bench::run_benchmark(tabs, budget_mb, cards_per_page, hot_sample);
        }
        Commands::Fetch { url, format } => {
            let fleet = BrowserFleet::new(FleetConfig::default());
            let tab = fleet.create_tab(Some(&url), None).await?;
            match format.as_str() {
                "extract" | "json" => {
                    let ext = fleet.extract(&tab.id)?;
                    println!("{}", serde_json::to_string_pretty(&ext)?);
                }
                "html" => {
                    println!("{}", fleet.outer_html(&tab.id, nero_dom::NodeId::DOCUMENT)?);
                }
                other => {
                    let mode = match other {
                        "interactive" => SnapshotMode::Interactive,
                        "full" => SnapshotMode::Full,
                        "markdown" => SnapshotMode::Markdown,
                        "axtree" => SnapshotMode::AxTree,
                        _ => SnapshotMode::Compact,
                    };
                    let snap = fleet.snapshot(&tab.id, mode, 64_000)?;
                    println!("{}", snap.text);
                }
            }
        }
        Commands::Eval { url, expression } => {
            let fleet = BrowserFleet::new(FleetConfig::default());
            let tab = fleet.create_tab(Some(&url), None).await?;
            let res = fleet.eval_js(&tab.id, &expression)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Read { url, json } => {
            let fleet = BrowserFleet::new(FleetConfig::default());
            let tab = fleet.create_tab(Some(&url), None).await?;
            let gate = fleet.check_gate(&tab.id)?;
            if gate.gated {
                eprintln!(
                    "Access gate detected ({:?}): {} — human verification required.",
                    gate.provider,
                    gate.reason.unwrap_or_default()
                );
                return Ok(());
            }
            let art = fleet.read_article(&tab.id)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&art)?);
            } else {
                if !art.markdown.starts_with(&format!("# {}", art.title)) {
                    println!("# {}\n", art.title);
                }
                if let Some(by) = &art.byline {
                    println!("By: {by}");
                }
                println!(
                    "Words: {} | Reading time: ~{}s | Est. LLM tokens: {}\n",
                    art.word_count, art.reading_time_sec, art.estimated_tokens
                );
                println!("{}", art.markdown);
            }
        }
        Commands::Images { url, query } => {
            let fleet = BrowserFleet::new(FleetConfig::default());
            let tab = fleet.create_tab(Some(&url), None).await?;
            let imgs = fleet.list_images(&tab.id, query.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&imgs)?);
        }
        Commands::ImgSearch {
            query,
            limit,
            provider,
        } => {
            let fleet = BrowserFleet::new(FleetConfig::default());
            let res = fleet.search_images(&query, limit, &provider).await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Search {
            query,
            limit,
            provider,
            lang,
        } => {
            let fleet = BrowserFleet::new(FleetConfig::default());
            let res = fleet
                .search_web(&query, limit, &provider, lang.as_deref())
                .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
    }

    Ok(())
}
