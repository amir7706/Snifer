mod config;
mod types;
mod ws_client;
mod rpc_client;
mod dex;
mod migration;
mod display_tui;
mod executor;
mod jito;
mod swap;
use crate::config::{Config, PAPER_TRADE, TRADE_AMOUNT_SOL, TRADE_HISTORY_FILE};
use crate::ws_client::{LogSource, WssLog};
use crate::migration::MigrationProcessor;
use crate::display_tui::App;
use crate::executor::{Executor, TradeLogger};
use crate::types::TradeStatus;
use solana_sdk::signature::Signer;
use std::collections::HashSet;

use anyhow::Result;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use ratatui::{
    backend::CrosstermBackend, Terminal,
};
use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};

fn log_msg(msg: &str) {
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open("pump_scanner.log") {
        let _ = writeln!(f, "[{}] {}", chrono_now(), msg);
    }
}

fn chrono_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs();
    format!("{:02}:{:02}:{:02}", (secs % 86400) / 3600, (secs % 3600) / 60, secs % 60)
}

#[tokio::main]
async fn main() -> Result<()> {
    println!("Pump Scanner starting... check pump_scanner.log for status. Press Ctrl+C to stop.");

    // Restore terminal on panic
    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen, crossterm::event::DisableMouseCapture);
        orig_hook(panic_info);
    }));

    log_msg("=== DIAGNOSTIC MODE (separate subscriptions) ===");

    let (log_tx, mut log_rx) = mpsc::channel::<WssLog>(4096);
    let wss_cfg = Config::from_env()?;

    tokio::spawn(async move {
        log_msg("WSS connecting (pump.fun + Meteora DBC + Meteora DLMM)...");
        if let Err(e) = ws_client::connect_and_subscribe(&wss_cfg, log_tx).await {
            log_msg(&format!("WSS ERROR: {}", e));
        }
    });

    let processor_cfg = Config::from_env()?;
    let processor = MigrationProcessor::new(processor_cfg);

    let executor_cfg = Config::from_env()?;
    let executor = Executor::new(
        executor_cfg.private_key.as_deref(),
        &executor_cfg.jito_url,
        &executor_cfg.http_url,
    );
    if executor.wallet.is_some() {
        log_msg("Executor ready: wallet loaded, Jito configured");
    } else {
        log_msg("Executor: no wallet (set PRIVATE_KEY in .env for live trading). Paper trade only.");
    }

    let mut trade_logger = TradeLogger::new(TRADE_HISTORY_FILE).await?;
    log_msg(&format!("Trade history: {}", TRADE_HISTORY_FILE));

    tokio::time::sleep(Duration::from_secs(5)).await;
    println!("Initializing TUI dashboard...");

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut app = App::new();
    let mut tracked_mints: HashSet<String> = HashSet::new();
    app.connected = true;
    app.is_paper = PAPER_TRADE;
    app.trade_amount = TRADE_AMOUNT_SOL;
    app.wallet_short = match &executor.wallet {
        Some(kp) => {
            let pk = kp.pubkey().to_string();
            if pk.len() > 11 { format!("{}..{}", &pk[..4], &pk[pk.len()-3..]) }
            else { pk }
        }
        None => "No Wallet".into(),
    };
    app.add_log("Subscribed: pump.fun + Meteora DBC + Meteora DLMM".into());

    let tick_rate = Duration::from_millis(200);
    let mut last_tick = Instant::now();
    let mut last_status = Instant::now();

    log_msg("TUI active");

    loop {
        let timeout = tick_rate.checked_sub(last_tick.elapsed()).unwrap_or(Duration::ZERO);

        if crossterm::event::poll(timeout)? {
            if let Event::Key(key) = event::read()? {
                if key.code == KeyCode::Char('q') || key.code == KeyCode::Esc { break; }
                if key.code == KeyCode::Down {
                    let i = app.state.selected().unwrap_or(0);
                    if app.migrations.len() > 0 { app.state.select(Some((i + 1).min(app.migrations.len() - 1))); }
                }
                if key.code == KeyCode::Up {
                    let i = app.state.selected().unwrap_or(0);
                    if i > 0 { app.state.select(Some(i - 1)); }
                }
            }
        }

        while let Ok(wss_log) = log_rx.try_recv() {
            app.events_count += 1;

            let joined = wss_log.logs.join(" ");
            let dex_match = dex::describe_match(&joined);

            // Log every 50th event for diagnostic sampling
            if app.events_count % 50 == 0 {
                let src = match wss_log.source {
                    LogSource::PumpFun => "pump",
                    LogSource::MeteoraDbc => "dbc",
                    LogSource::MeteoraDlmm => "dlmm",
                };
                log_msg(&format!("[{}] sig={} dex={}", src, &wss_log.signature[..12], dex_match));
                for l in wss_log.logs.iter().take(3) {
                    if l.contains("invoke") || l.contains("log:") {
                        log_msg(&format!("  [LOG] {}", l));
                    }
                }
            }

            let is_migration = dex::detect_dex(&joined).is_some();
            if !is_migration {
                app.filtered_count += 1;
                continue;
            }

            app.add_log(format!("MIGRATION: {} {}", &wss_log.signature[..12], dex_match));

            match processor.process_log(&wss_log.logs, &wss_log.signature).await {
                Ok(Some(m)) => {
                    log_msg(&format!("GAP: {} {} pump={:.8} dex={:.8} gap={:+.2}%",
                        m.mint_short, m.dex, m.pump_price, m.dex_price, m.gap_pct));
                    app.add_log(format!("GAP: {} {} {:.2}%", m.mint_short, m.dex, m.gap_pct));
                    app.total_count += 1;
                    let mut m_clone = m.clone();
                    m_clone.idx = app.total_count;
                    app.add_migration(m_clone.clone());

                    let trade_result = executor.execute_atomic_arb(&m, &mut trade_logger).await;
                    match trade_result {
                        Ok(record) => {
                            let profit = record.gap_pct / 100.0 * app.trade_amount;
                            // Only count P&L for successful trades, once per unique mint
                            if record.status == TradeStatus::Success && tracked_mints.insert(m.mint.clone()) {
                                app.total_profit_est += profit;
                            }
                            let p_sign = if profit >= 0.0 { "+" } else { "" };
                            log_msg(&format!("#{} {} {} | gap={:+.2}% | profit={}{:.4} SOL",
                                record.id, if PAPER_TRADE { "PAPER" } else { "TRADE" },
                                m.mint_short, record.gap_pct, p_sign, profit));
                            // Update the migration row with trade status
                            if let Some(existing) = app.migrations.iter_mut().find(|e| e.mint == m.mint) {
                                existing.trade_id = record.id;
                                existing.trade_status = record.status.clone();
                            }
                            app.add_log(format!("#{} {} {} | {}{:.4} SOL", record.id, record.status, m.mint_short, p_sign, profit));
                        }
                        Err(e) => {
                            log_msg(&format!("TRADE ERROR: {}", e));
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    log_msg(&format!("ERROR: {}", e));
                    app.add_log(format!("ERROR: {}", e));
                }
            }
        }

        if last_status.elapsed() >= Duration::from_secs(15) {
            log_msg(&format!("STATUS: events={} filtered={} migrations={}",
                app.events_count, app.filtered_count, app.migrations.len()));
            app.add_log(format!("Status: {} events, {} migrations", app.events_count, app.migrations.len()));
            last_status = Instant::now();
        }

        if last_tick.elapsed() >= tick_rate {
            app.connected = true;
            let _ = terminal.draw(|f| app.render(f));
            last_tick = Instant::now();
        }
    }

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen, DisableMouseCapture)?;
    terminal.show_cursor()?;
    log_msg("=== SHUTDOWN ===");
    Ok(())
}
