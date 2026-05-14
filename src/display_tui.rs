use crate::types::{DexDestination, TokenMigration, TradeStatus};
use crate::config::MAX_DISPLAY_TOKENS;
use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Row, Table, TableState, Paragraph},
    Frame,
};
use std::collections::VecDeque;

fn gap_style(gap: f64) -> Style {
    if gap >= 20.0 { Style::default().fg(Color::Green).add_modifier(Modifier::BOLD) }
    else if gap >= 5.0 { Style::default().fg(Color::Green) }
    else if gap >= 0.5 { Style::default().fg(Color::Yellow) }
    else if gap > 0.0 { Style::default().fg(Color::LightYellow) }
    else if gap > -0.5 { Style::default().fg(Color::LightRed) }
    else if gap > -20.0 { Style::default().fg(Color::Red) }
    else { Style::default().fg(Color::Red).add_modifier(Modifier::BOLD) }
}

fn profit_style(profit: f64) -> Style {
    if profit > 0.0 { Style::default().fg(Color::Green) }
    else if profit < 0.0 { Style::default().fg(Color::Red) }
    else { Style::default().fg(Color::Gray) }
}

fn dex_style(dex: &DexDestination) -> Style {
    match dex {
        DexDestination::PumpSwap => Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD),
        DexDestination::RaydiumAmmV4 => Style::default().fg(Color::Blue).add_modifier(Modifier::BOLD),
        DexDestination::RaydiumClmm => Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        DexDestination::MeteoraDlmm => Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        DexDestination::MeteoraDbc => Style::default().fg(Color::LightYellow).add_modifier(Modifier::BOLD),
        DexDestination::Unknown => Style::default().fg(Color::Gray),
    }
}

fn liq_style(liq: f64) -> Style {
    if liq >= 500.0 { Style::default().fg(Color::Green).add_modifier(Modifier::BOLD) }
    else if liq >= 100.0 { Style::default().fg(Color::Green) }
    else if liq >= 10.0 { Style::default().fg(Color::Yellow) }
    else { Style::default().fg(Color::Red) }
}

pub struct App {
    pub migrations: VecDeque<TokenMigration>,
    pub state: TableState,
    pub total_count: u64,
    pub events_count: u64,
    pub filtered_count: u64,
    pub connected: bool,
    pub startup_time: std::time::Instant,
    pub log_lines: VecDeque<String>,
    pub wallet_short: String,
    pub is_paper: bool,
    pub trade_amount: f64,
    pub total_profit_est: f64,
}

impl App {
    pub fn new() -> Self {
        let mut logs = VecDeque::with_capacity(6);
        logs.push_back("Initializing...".into());
        Self {
            migrations: VecDeque::with_capacity(MAX_DISPLAY_TOKENS),
            state: TableState::default(),
            total_count: 0,
            events_count: 0,
            filtered_count: 0,
            connected: false,
            startup_time: std::time::Instant::now(),
            log_lines: logs,
            wallet_short: "No Wallet".into(),
            is_paper: true,
            trade_amount: 0.03,
            total_profit_est: 0.0,
        }
    }

    pub fn add_migration(&mut self, m: TokenMigration) {
        if let Some(pos) = self.migrations.iter().position(|e| e.mint == m.mint) {
            self.migrations[pos] = m;
            return;
        }
        if self.migrations.len() >= MAX_DISPLAY_TOKENS {
            self.migrations.pop_back();
        }
        self.migrations.push_front(m);
        self.total_count += 1;
    }

    pub fn add_log(&mut self, msg: String) {
        if self.log_lines.len() >= 6 { self.log_lines.pop_back(); }
        self.log_lines.push_front(msg);
    }

    pub fn render(&mut self, frame: &mut Frame) {
        let size = frame.size();
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(4),
                Constraint::Min(1),
                Constraint::Length(4),
            ].as_ref())
            .split(size);

        let elapsed = self.startup_time.elapsed();
        let h = elapsed.as_secs() / 3600;
        let m = (elapsed.as_secs() % 3600) / 60;
        let s = elapsed.as_secs() % 60;

        // ── HEADER ──────────────────────────────────────────────
        let dot = if self.connected {
            Span::styled(" \u{25cf} ", Style::default().fg(Color::Green))
        } else {
            Span::styled(" \u{25cf} ", Style::default().fg(Color::Red))
        };
        let mode_span = if self.is_paper {
            Span::styled("PAPER", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))
        } else {
            Span::styled("LIVE", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD))
        };

        let profit_color = if self.total_profit_est >= 0.0 { Color::Green } else { Color::Red };
        let profit_sign = if self.total_profit_est >= 0.0 { "+" } else { "" };

        let header = Paragraph::new(vec![
            Line::from(vec![
                Span::styled(" PUMP SCANNER ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                dot,
                mode_span,
                Span::raw("  \u{2502}  "),
                Span::styled(format!("{:02}:{:02}:{:02}", h, m, s), Style::default().fg(Color::Gray)),
                Span::raw("  \u{2502}  "),
                Span::styled("Wallet:", Style::default().fg(Color::DarkGray)),
                Span::raw(" "),
                Span::styled(&self.wallet_short, Style::default().fg(Color::White)),
                Span::raw("  \u{2502}  "),
                Span::styled(format!("{:.2} SOL/trade", self.trade_amount), Style::default().fg(Color::Cyan)),
            ]),
            Line::from(vec![
                Span::raw("  "),
                Span::styled("Raw Events:", Style::default().fg(Color::DarkGray)),
                Span::raw(" "),
                Span::styled(format!("{}", self.events_count), Style::default().fg(Color::Yellow)),
                Span::raw("  \u{2502}  "),
                Span::styled("Filtered:", Style::default().fg(Color::DarkGray)),
                Span::raw(" "),
                Span::styled(format!("{}", self.filtered_count), Style::default().fg(Color::DarkGray)),
                Span::raw("  \u{2502}  "),
                Span::styled("Migrations:", Style::default().fg(Color::DarkGray)),
                Span::raw(" "),
                Span::styled(format!("{}", self.migrations.len()), Style::default().fg(Color::Green)),
                Span::raw("  \u{2502}  "),
                Span::styled("Est. P&L:", Style::default().fg(Color::DarkGray)),
                Span::raw(" "),
                Span::styled(format!("{}{:.4} SOL", profit_sign, self.total_profit_est), Style::default().fg(profit_color)),
            ]),
        ])
        .block(Block::default().borders(Borders::ALL).border_style(Style::default()));

        frame.render_widget(header, chunks[0]);

        // ── TABLE ───────────────────────────────────────────────
        let no_data = Paragraph::new(vec![
            Line::from(Span::raw("")),
            Line::from(Span::styled("  Waiting for migrations...", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))),
            Line::from(Span::raw("")),
            Line::from(Span::styled("  Monitoring: pump.fun \u{2192} PumpSwap / Raydium AMM V4 / Meteora", Style::default().fg(Color::DarkGray))),
            Line::from(Span::styled("  q=quit  |  \u{2191}/\u{2193}=navigate", Style::default().fg(Color::DarkGray))),
        ])
        .block(Block::default().borders(Borders::ALL).border_style(Style::default()));

        if self.migrations.is_empty() {
            frame.render_widget(no_data, chunks[1]);
        } else {
            let widths = [
                Constraint::Length(3),
                Constraint::Length(9),
                Constraint::Length(14),
                Constraint::Length(8),
                Constraint::Length(7),
                Constraint::Length(7),
                Constraint::Length(5),
                Constraint::Length(9),
                Constraint::Length(6),
            ];
            let hc = [" #", "Time", "Mint/SOL", "DEX", "Liq", "Gap%", "Amt", "Profit", "Status"]
                .iter().map(|h| Cell::from(*h).style(Style::default().add_modifier(Modifier::BOLD)));
            let hr = Row::new(hc).style(Style::default().bg(Color::DarkGray)).height(1);

            let rows: Vec<Row> = self.migrations.iter().map(|m| {
                let gs = gap_style(m.gap_pct);
                let profit = m.gap_pct / 100.0 * self.trade_amount;
                let ps = profit_style(profit);
                let p_sign = if profit >= 0.0 { "+" } else { "" };

                let (status_text, status_st) = match m.trade_status {
                    TradeStatus::Success => ("EXEC", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
                    TradeStatus::Rejected => ("REJ", Style::default().fg(Color::Red)),
                    TradeStatus::Rug => ("RUG", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
                    TradeStatus::Error => ("ERR", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
                    TradeStatus::Pending => ("PEND", Style::default().fg(Color::Blue)),
                };

                let cells = vec![
                    Cell::from(Span::styled(format!("{}", m.idx), Style::default().fg(Color::Gray))),
                    Cell::from(Span::raw(&m.timestamp)),
                    Cell::from(Span::raw(format!("{}/SOL", m.mint_short))),
                    Cell::from(Span::styled(m.dex.to_string(), dex_style(&m.dex))),
                    Cell::from(Span::styled(format!("{:.0}", m.liq_sol), liq_style(m.liq_sol))),
                    Cell::from(Span::styled(format!("{:+.2}%", m.gap_pct), gs)),
                    Cell::from(Span::styled(format!("{:.2}", self.trade_amount), Style::default().fg(Color::Cyan))),
                    Cell::from(Span::styled(format!("{}{:.4}", p_sign, profit), ps)),
                    Cell::from(Span::styled(status_text, status_st)),
                ];
                Row::new(cells).height(1)
            }).collect();

            let table = Table::new(rows, widths)
                .header(hr)
                .block(Block::default().borders(Borders::ALL).border_style(Style::default()))
                .highlight_style(Style::default().add_modifier(Modifier::REVERSED));

            frame.render_stateful_widget(table, chunks[1], &mut self.state);
        }

        // ── FOOTER ──────────────────────────────────────────────
        let mode_warning = if self.is_paper {
            Line::from(Span::styled(
                "  \u{26a0} PAPER MODE \u{2014} Add PRIVATE_KEY to .env and set PAPER_TRADE=false to go live",
                Style::default().fg(Color::Yellow),
            ))
        } else {
            Line::from(Span::styled(
                "  \u{25cf} LIVE MODE \u{2014} Real atomic trades active",
                Style::default().fg(Color::Green),
            ))
        };

        let mut footer_lines = vec![mode_warning];
        footer_lines.push(Line::from(Span::styled(
            "  q=quit  |  \u{2191}/\u{2193}=navigate  |  DEX colors: PumpSwap=Magenta  Raydium=Blue  Meteora=Yellow",
            Style::default().fg(Color::DarkGray),
        )));

        for l in self.log_lines.iter().take(2) {
            let s = if l.contains("GAP") || l.contains("MIGRATION") { Style::default().fg(Color::Green) }
                else if l.contains("ERROR") || l.contains("REJECTED") { Style::default().fg(Color::Red) }
                else if l.contains("TRADE") || l.contains("EXEC") || l.contains("SKIP") { Style::default().fg(Color::Cyan) }
                else { Style::default().fg(Color::DarkGray) };
            footer_lines.push(Line::from(Span::styled(format!("  {}", l), s)));
        }

        frame.render_widget(
            Paragraph::new(footer_lines)
                .block(Block::default().borders(Borders::ALL).border_style(Style::default())),
            chunks[2],
        );
    }
}
