use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Paragraph, RenderDirection, Row, Sparkline, Table, TableState,
};

use crate::model::{
    CoreUsage, MemDisplayMode, MemorySnapshot, PressureLevel, ProcessInfo, RingHistory, Snapshot,
    SortField, SystemInfo, format_bytes, format_bytes_compact, format_rate, format_uptime,
};

const HISTORY_LEN: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Filter,
    ConfirmKill { pid: i32, name: String },
}

pub struct App {
    pub info: SystemInfo,
    pub snapshot: Snapshot,
    pub interval: Duration,
    pub paused: bool,
    pub sort_field: SortField,
    pub sort_desc: bool,
    pub mem_mode: MemDisplayMode,
    pub filter: String,
    pub input_mode: InputMode,
    pub table_state: TableState,
    pub cpu_history: RingHistory,
    pub disk_history: RingHistory,
    pub net_history: RingHistory,
    pub status: Option<(String, Instant)>,
}

impl App {
    pub fn new(info: SystemInfo, snapshot: Snapshot, interval: Duration) -> Self {
        let mut app = Self {
            info,
            snapshot,
            interval,
            paused: false,
            sort_field: SortField::Mem,
            sort_desc: true,
            mem_mode: MemDisplayMode::Primary,
            filter: String::new(),
            input_mode: InputMode::Normal,
            table_state: TableState::default(),
            cpu_history: RingHistory::new(HISTORY_LEN),
            disk_history: RingHistory::new(HISTORY_LEN),
            net_history: RingHistory::new(HISTORY_LEN),
            status: None,
        };
        app.record_history();
        if !app.snapshot.processes.is_empty() {
            app.table_state.select(Some(0));
        }
        app
    }

    pub fn update_snapshot(&mut self, snapshot: Snapshot) {
        let selected_pid = self.selected_process().map(|p| p.pid);
        self.snapshot = snapshot;
        self.record_history();

        let visible = self.visible_processes();
        if visible.is_empty() {
            self.table_state.select(None);
        } else if let Some(pid) = selected_pid {
            if let Some(pos) = visible.iter().position(|p| p.pid == pid) {
                self.table_state.select(Some(pos));
            } else {
                let idx = self
                    .table_state
                    .selected()
                    .unwrap_or(0)
                    .min(visible.len() - 1);
                self.table_state.select(Some(idx));
            }
        } else {
            self.table_state.select(Some(0));
        }
    }

    fn record_history(&mut self) {
        self.cpu_history
            .push(self.snapshot.cpu.total_pct.round().clamp(0.0, 100.0) as u64);
        let disk_total =
            (self.snapshot.io.disk_read_bps + self.snapshot.io.disk_write_bps).max(0.0) as u64;
        let net_total =
            (self.snapshot.io.net_rx_bps + self.snapshot.io.net_tx_bps).max(0.0) as u64;
        self.disk_history.push(disk_total);
        self.net_history.push(net_total);
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    pub fn active_status(&self) -> Option<&str> {
        self.status.as_ref().and_then(|(msg, at)| {
            if at.elapsed() < Duration::from_secs(4) {
                Some(msg.as_str())
            } else {
                None
            }
        })
    }

    pub fn set_sort(&mut self, field: SortField) {
        if self.sort_field == field {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort_field = field;
            self.sort_desc = field != SortField::Pid;
        }
    }

    pub fn active_mem_label(&self) -> &'static str {
        match self.mem_mode {
            MemDisplayMode::Primary => self.info.primary_mem_label,
            MemDisplayMode::Secondary => self.info.secondary_mem_label,
        }
    }

    pub fn visible_processes(&self) -> Vec<&ProcessInfo> {
        let needle = self.filter.trim().to_ascii_lowercase();
        let mut list: Vec<&ProcessInfo> = self
            .snapshot
            .processes
            .iter()
            .filter(|p| {
                if needle.is_empty() {
                    return true;
                }
                p.name.to_ascii_lowercase().contains(&needle)
                    || p.user.to_ascii_lowercase().contains(&needle)
                    || p.pid.to_string().contains(&needle)
            })
            .collect();

        let mode = self.mem_mode;
        let desc = self.sort_desc;
        list.sort_by(|a, b| {
            let ord = match self.sort_field {
                SortField::Mem => a
                    .display_mem(mode)
                    .cmp(&b.display_mem(mode))
                    .then_with(|| a.cpu_pct.total_cmp(&b.cpu_pct)),
                SortField::Cpu => a
                    .cpu_pct
                    .total_cmp(&b.cpu_pct)
                    .then_with(|| a.display_mem(mode).cmp(&b.display_mem(mode))),
                SortField::Pid => a.pid.cmp(&b.pid),
            };
            let ord = if desc { ord.reverse() } else { ord };
            ord.then_with(|| a.pid.cmp(&b.pid))
        });

        list
    }

    pub fn selected_process(&self) -> Option<&ProcessInfo> {
        let idx = self.table_state.selected()?;
        self.visible_processes().get(idx).copied()
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.visible_processes().len();
        if len == 0 {
            self.table_state.select(None);
            return;
        }
        let cur = self.table_state.selected().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
        self.table_state.select(Some(next));
    }

    pub fn select_first(&mut self) {
        if !self.visible_processes().is_empty() {
            self.table_state.select(Some(0));
        }
    }

    pub fn select_last(&mut self) {
        let len = self.visible_processes().len();
        if len > 0 {
            self.table_state.select(Some(len - 1));
        }
    }

    pub fn adjust_interval(&mut self, delta_ms: i64) {
        let cur = self.interval.as_millis() as i64;
        let next = (cur + delta_ms).clamp(200, 10_000) as u64;
        self.interval = Duration::from_millis(next);
    }
}

pub fn render(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if area.height < 12 || area.width < 40 {
        let msg = Paragraph::new("rawtop: terminal too small (need >= 40x12)")
            .alignment(Alignment::Center);
        frame.render_widget(msg, area);
        return;
    }

    let top_height = compute_top_height(area.height, app.snapshot.cpu.cores.len());
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(top_height),
            Constraint::Min(6),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(frame, rows[0], app);

    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[1]);

    render_cpu(frame, top_cols[0], app);
    render_memory_and_io(frame, top_cols[1], app);
    render_processes(frame, rows[2], app);
    render_footer(frame, rows[3], app);
}

fn compute_top_height(total_h: u16, core_count: usize) -> u16 {
    // Keep memory (7 rows) + I/O (5 rows) = 12 rows minimum when room allows,
    // growing slightly for high core-count systems while leaving process table spacious.
    let core_rows = (core_count.div_ceil(3) as u16).clamp(2, 6);
    let desired = (core_rows + 7).max(12);
    let max_top = total_h.saturating_sub(9).max(10);
    desired.min(max_top)
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let tier = app.info.tier_summary();
    let cpu_desc = if tier.is_empty() {
        format!(
            "{} · {}c",
            app.info.cpu_brand,
            app.snapshot.cpu.cores.len()
        )
    } else {
        format!(
            "{} · {}c {}",
            app.info.cpu_brand,
            app.snapshot.cpu.cores.len(),
            tier
        )
    };

    let left = Line::from(vec![
        Span::styled(
            " rawtop ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {} ", app.info.hostname),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("· {} · {}", app.info.os_label, cpu_desc),
            Style::default().fg(Color::DarkGray),
        ),
    ]);

    let rate_span = if app.paused {
        Span::styled(
            " PAUSED ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            format!("{:.1}s", app.interval.as_secs_f64()),
            Style::default().fg(Color::Cyan),
        )
    };

    let [l1, l5, l15] = app.snapshot.load_avg;
    let right = Line::from(vec![
        Span::styled("  up ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            format_uptime(app.snapshot.uptime_secs),
            Style::default().fg(Color::White),
        ),
        Span::styled("  load ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!("{l1:.2} {l5:.2} {l15:.2}  "),
            Style::default().fg(Color::White),
        ),
        rate_span,
        Span::raw(" "),
    ]);

    let split = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(right.width() as u16)])
        .split(area);

    frame.render_widget(Paragraph::new(left), split[0]);
    frame.render_widget(Paragraph::new(right).alignment(Alignment::Right), split[1]);
}

fn render_cpu(frame: &mut Frame, area: Rect, app: &App) {
    let cpu = &app.snapshot.cpu;
    let detail = if area.width >= 48 {
        format!(
            "usr {:.1}% · sys {:.1}% · idle {:.1}% ",
            cpu.user_pct, cpu.sys_pct, cpu.idle_pct
        )
    } else {
        format!("u{:.0} s{:.0} ", cpu.user_pct, cpu.sys_pct)
    };
    let title = Line::from(vec![
        Span::styled(
            " CPU ",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{:4.1}% ", cpu.total_pct),
            Style::default()
                .fg(usage_color(cpu.total_pct))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(detail, Style::default().fg(Color::DarkGray)),
    ]);

    let block = panel_block(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 2 || inner.width < 10 {
        return;
    }

    let cols = if inner.width >= 54 && cpu.cores.len() > 8 {
        3
    } else if inner.width >= 30 && cpu.cores.len() > 2 {
        2
    } else {
        1
    };
    let core_rows = if cpu.cores.is_empty() {
        0
    } else {
        (cpu.cores.len().div_ceil(cols) as u16).min(inner.height.saturating_sub(2))
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(2), Constraint::Length(core_rows)])
        .split(inner);

    let history = app.cpu_history.as_vec();
    let spark_data = recent_rtl(&history, chunks[0].width as usize);
    let sparkline = Sparkline::default()
        .data(&spark_data)
        .max(100)
        .direction(RenderDirection::RightToLeft)
        .style(Style::default().fg(usage_color(cpu.total_pct)));
    frame.render_widget(sparkline, chunks[0]);

    if core_rows > 0 {
        let lines = build_core_grid(&cpu.cores, cols, chunks[1].width as usize, core_rows as usize);
        frame.render_widget(Paragraph::new(lines), chunks[1]);
    }
}

fn build_core_grid(
    cores: &[CoreUsage],
    cols: usize,
    width: usize,
    max_rows: usize,
) -> Vec<Line<'static>> {
    let rows = cores.len().div_ceil(cols).min(max_rows);
    let col_gap = 2usize;
    let col_w = width.saturating_sub(col_gap * (cols - 1)) / cols;
    let mut lines = Vec::with_capacity(rows);

    for r in 0..rows {
        let mut spans = Vec::new();
        for c in 0..cols {
            let idx = r + c * rows;
            if c > 0 {
                spans.push(Span::raw("  "));
            }
            if let Some(core) = cores.get(idx) {
                let label = format!("{}{:02} ", core.tag, core.id);
                let pct_str = format!(" {:3.0}%", core.pct);
                let bar_w = col_w.saturating_sub(label.len() + pct_str.len());
                let filled = ((core.pct.clamp(0.0, 100.0) / 100.0) * bar_w as f64).round() as usize;
                let filled = filled.min(bar_w);
                let empty = bar_w.saturating_sub(filled);
                let color = usage_color(core.pct);

                spans.push(Span::styled(label, Style::default().fg(Color::DarkGray)));
                if bar_w > 0 {
                    spans.push(Span::styled("█".repeat(filled), Style::default().fg(color)));
                    spans.push(Span::styled(
                        "░".repeat(empty),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                spans.push(Span::styled(pct_str, Style::default().fg(Color::White)));
            } else {
                spans.push(Span::raw(" ".repeat(col_w)));
            }
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn render_memory_and_io(frame: &mut Frame, area: Rect, app: &App) {
    let mem_height = if area.height >= 12 { 7 } else { 6 };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(mem_height), Constraint::Min(4)])
        .split(area);

    render_memory(frame, chunks[0], &app.snapshot.memory);
    render_io(frame, chunks[1], app);
}

fn render_memory(frame: &mut Frame, area: Rect, mem: &MemorySnapshot) {
    let compact = area.width < 56;
    let pressure_color = match mem.pressure.level {
        PressureLevel::Normal => Color::Green,
        PressureLevel::Warn => Color::Yellow,
        PressureLevel::Critical => Color::Red,
    };
    let pressure_badge = if mem.pressure.detail.is_empty() {
        format!(" {} ", mem.pressure.level.label())
    } else if compact {
        let short_detail = mem.pressure.detail.replace(" free", "").replace(" avail", "");
        format!(" {} {short_detail} ", mem.pressure.level.label())
    } else {
        format!(" {} · {} ", mem.pressure.level.label(), mem.pressure.detail)
    };

    let title = if compact {
        Line::from(vec![
            Span::styled(
                " Mem ",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "{}/{} ({:.0}%) ",
                    format_bytes_compact(mem.used),
                    format_bytes_compact(mem.total),
                    mem.used_pct()
                ),
                Style::default()
                    .fg(usage_color(mem.used_pct()))
                    .add_modifier(Modifier::BOLD),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                " Memory ",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "{} / {} ({:.1}%) ",
                    format_bytes(mem.used),
                    format_bytes(mem.total),
                    mem.used_pct()
                ),
                Style::default()
                    .fg(usage_color(mem.used_pct()))
                    .add_modifier(Modifier::BOLD),
            ),
        ])
    };

    let block = panel_block(title).title(
        Line::from(Span::styled(
            pressure_badge,
            Style::default()
                .fg(pressure_color)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Right),
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 4 || inner.width < 20 {
        return;
    }

    let bar_line = build_memory_bar(mem, inner.width as usize);

    let swap_color = if mem.swap_used > 0 {
        Color::Yellow
    } else {
        Color::DarkGray
    };
    let swap_text = if mem.swap_total > 0 {
        if compact {
            format!(
                "{}/{}",
                format_bytes_compact(mem.swap_used),
                format_bytes_compact(mem.swap_total)
            )
        } else {
            format!(
                "{} / {}",
                format_bytes_compact(mem.swap_used),
                format_bytes_compact(mem.swap_total)
            )
        }
    } else {
        "none".into()
    };

    let (row1, row2, row3) = if compact {
        let left_col_w = (inner.width as usize / 2).max(16);
        let r1 = two_col_line(
            vec![
                Span::styled("● ", Style::default().fg(Color::Cyan)),
                Span::styled(
                    format!("{:<6} ", truncate(mem.labels.app, 6)),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.app)),
                    Style::default().fg(Color::White),
                ),
            ],
            vec![
                Span::styled("● ", Style::default().fg(Color::Blue)),
                Span::styled(
                    format!("{:<6} ", truncate(mem.labels.cached, 6)),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.cached)),
                    Style::default().fg(Color::White),
                ),
            ],
            left_col_w,
        );
        let r2 = two_col_line(
            vec![
                Span::styled("● ", Style::default().fg(Color::Magenta)),
                Span::styled(
                    format!("{:<6} ", truncate(mem.labels.wired, 6)),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.wired)),
                    Style::default().fg(Color::White),
                ),
            ],
            vec![
                Span::styled("░ ", Style::default().fg(Color::DarkGray)),
                Span::styled(format!("{:<6} ", "Free"), Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.free)),
                    Style::default().fg(Color::White),
                ),
            ],
            left_col_w,
        );
        let comp_short = if mem.labels.compressed.len() > 6 {
            "Compr"
        } else {
            mem.labels.compressed
        };
        let r3 = two_col_line(
            vec![
                Span::styled("● ", Style::default().fg(Color::Yellow)),
                Span::styled(
                    format!("{comp_short:<6} "),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.compressed)),
                    Style::default().fg(Color::White),
                ),
            ],
            vec![
                Span::styled("  ", Style::default()),
                Span::styled(
                    format!("{:<5} ", "Swap"),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(swap_text, Style::default().fg(swap_color)),
            ],
            left_col_w,
        );
        (r1, r2, r3)
    } else {
        let comp_extra = match mem.compression_ratio() {
            Some(ratio) => format!(" ({ratio:.1}x)"),
            None => String::new(),
        };
        let left_col_w = (inner.width as usize / 2 + 4).min(inner.width as usize - 18).max(24);
        let r1 = two_col_line(
            vec![
                Span::styled("● ", Style::default().fg(Color::Cyan)),
                Span::styled(
                    format!("{:<10} ", mem.labels.app),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:>9}", format_bytes(mem.app)),
                    Style::default().fg(Color::White),
                ),
            ],
            vec![
                Span::styled("● ", Style::default().fg(Color::Blue)),
                Span::styled(
                    format!("{:<7} ", mem.labels.cached),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:>9}", format_bytes(mem.cached)),
                    Style::default().fg(Color::White),
                ),
            ],
            left_col_w,
        );
        let r2 = two_col_line(
            vec![
                Span::styled("● ", Style::default().fg(Color::Magenta)),
                Span::styled(
                    format!("{:<10} ", mem.labels.wired),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:>9}", format_bytes(mem.wired)),
                    Style::default().fg(Color::White),
                ),
            ],
            vec![
                Span::styled("░ ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format!("{:<7} ", "Free"),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:>9}", format_bytes(mem.free)),
                    Style::default().fg(Color::White),
                ),
            ],
            left_col_w,
        );
        let r3 = two_col_line(
            vec![
                Span::styled("● ", Style::default().fg(Color::Yellow)),
                Span::styled(
                    format!("{:<10} ", mem.labels.compressed),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:>9}", format_bytes(mem.compressed)),
                    Style::default().fg(Color::White),
                ),
                Span::styled(comp_extra, Style::default().fg(Color::DarkGray)),
            ],
            vec![
                Span::styled("  ", Style::default()),
                Span::styled(
                    format!("{:<7} ", "Swap"),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(swap_text, Style::default().fg(swap_color)),
            ],
            left_col_w,
        );
        (r1, r2, r3)
    };

    let mut lines = vec![bar_line];
    if inner.height >= 5 {
        lines.push(Line::raw(""));
    }
    lines.push(row1);
    lines.push(row2);
    lines.push(row3);

    frame.render_widget(Paragraph::new(lines), inner);
}

fn build_memory_bar(mem: &MemorySnapshot, width: usize) -> Line<'static> {
    if width == 0 || mem.total == 0 {
        return Line::raw("");
    }
    let total = mem.total as f64;
    let segments = [
        (mem.app, Color::Cyan),
        (mem.wired, Color::Magenta),
        (mem.compressed, Color::Yellow),
        (mem.cached, Color::Blue),
    ];

    let mut remaining = width;
    let mut spans = Vec::with_capacity(5);
    for (bytes, color) in segments {
        if remaining == 0 || bytes == 0 {
            continue;
        }
        let raw = ((bytes as f64 / total) * width as f64).round() as usize;
        // Show at least 1 cell for any segment >= 0.5% of total RAM.
        let cells = if raw == 0 && (bytes as f64 / total) >= 0.005 {
            1
        } else {
            raw
        }
        .min(remaining);
        if cells > 0 {
            spans.push(Span::styled("█".repeat(cells), Style::default().fg(color)));
            remaining -= cells;
        }
    }
    if remaining > 0 {
        spans.push(Span::styled(
            "░".repeat(remaining),
            Style::default().fg(Color::DarkGray),
        ));
    }
    Line::from(spans)
}

fn two_col_line<'a>(mut left: Vec<Span<'a>>, right: Vec<Span<'a>>, left_w: usize) -> Line<'a> {
    let used: usize = left.iter().map(|s| s.width()).sum();
    let pad = left_w.saturating_sub(used).max(2);
    left.push(Span::raw(" ".repeat(pad)));
    left.extend(right);
    Line::from(left)
}

fn render_io(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    let io = &app.snapshot.io;

    // Disk panel
    let disk_block = panel_block(Line::from(Span::styled(
        " Disk I/O ",
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )));
    let disk_inner = disk_block.inner(cols[0]);
    frame.render_widget(disk_block, cols[0]);
    if disk_inner.height >= 1 {
        let two_lines = disk_inner.width < 24 && disk_inner.height >= 2;
        let header_h = if two_lines { 2 } else { 1 };
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(header_h), Constraint::Min(0)])
            .split(disk_inner);
        let stats = if two_lines {
            vec![
                Line::from(vec![
                    Span::styled("R ", Style::default().fg(Color::Cyan)),
                    Span::styled(
                        format_rate(io.disk_read_bps),
                        Style::default().fg(Color::White),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("W ", Style::default().fg(Color::Magenta)),
                    Span::styled(
                        format_rate(io.disk_write_bps),
                        Style::default().fg(Color::White),
                    ),
                ]),
            ]
        } else {
            vec![Line::from(vec![
                Span::styled("R ", Style::default().fg(Color::Cyan)),
                Span::styled(
                    format_rate(io.disk_read_bps),
                    Style::default().fg(Color::White),
                ),
                Span::styled("  W ", Style::default().fg(Color::Magenta)),
                Span::styled(
                    format_rate(io.disk_write_bps),
                    Style::default().fg(Color::White),
                ),
            ])]
        };
        frame.render_widget(Paragraph::new(stats), rows[0]);
        if rows[1].height > 0 {
            let history = app.disk_history.as_vec();
            let data = recent_rtl(&history, rows[1].width as usize);
            let max = data.iter().copied().max().unwrap_or(1).max(1024);
            let spark = Sparkline::default()
                .data(&data)
                .max(max)
                .direction(RenderDirection::RightToLeft)
                .style(Style::default().fg(Color::Cyan));
            frame.render_widget(spark, rows[1]);
        }
    }

    // Network panel
    let net_block = panel_block(Line::from(Span::styled(
        " Network ",
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )));
    let net_inner = net_block.inner(cols[1]);
    frame.render_widget(net_block, cols[1]);
    if net_inner.height >= 1 {
        let two_lines = net_inner.width < 24 && net_inner.height >= 2;
        let header_h = if two_lines { 2 } else { 1 };
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(header_h), Constraint::Min(0)])
            .split(net_inner);
        let stats = if two_lines {
            vec![
                Line::from(vec![
                    Span::styled("↓ ", Style::default().fg(Color::Green)),
                    Span::styled(
                        format_rate(io.net_rx_bps),
                        Style::default().fg(Color::White),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("↑ ", Style::default().fg(Color::Yellow)),
                    Span::styled(
                        format_rate(io.net_tx_bps),
                        Style::default().fg(Color::White),
                    ),
                ]),
            ]
        } else {
            vec![Line::from(vec![
                Span::styled("↓ ", Style::default().fg(Color::Green)),
                Span::styled(
                    format_rate(io.net_rx_bps),
                    Style::default().fg(Color::White),
                ),
                Span::styled("  ↑ ", Style::default().fg(Color::Yellow)),
                Span::styled(
                    format_rate(io.net_tx_bps),
                    Style::default().fg(Color::White),
                ),
            ])]
        };
        frame.render_widget(Paragraph::new(stats), rows[0]);
        if rows[1].height > 0 {
            let history = app.net_history.as_vec();
            let data = recent_rtl(&history, rows[1].width as usize);
            let max = data.iter().copied().max().unwrap_or(1).max(1024);
            let spark = Sparkline::default()
                .data(&data)
                .max(max)
                .direction(RenderDirection::RightToLeft)
                .style(Style::default().fg(Color::Green));
            frame.render_widget(spark, rows[1]);
        }
    }
}

fn render_processes(frame: &mut Frame, area: Rect, app: &mut App) {
    let visible = app.visible_processes();
    let arrow = if app.sort_desc { "▼" } else { "▲" };
    let mem_label = app.active_mem_label();

    let mut title_spans = vec![
        Span::styled(
            format!(
                " Processes ({} · {} run) ",
                app.snapshot.total_procs, app.snapshot.running_procs
            ),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("sort:{}{} ", app.sort_field.label(), arrow),
            Style::default().fg(Color::Cyan),
        ),
        Span::styled(
            format!("mem:{mem_label} "),
            Style::default().fg(Color::DarkGray),
        ),
    ];

    if !app.filter.is_empty() {
        title_spans.push(Span::styled(
            format!("filter:\"/{}\" ({}) ", app.filter, visible.len()),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let mut block = panel_block(Line::from(title_spans));
    if !app.info.is_root && app.snapshot.restricted_procs > 0 {
        let note = if area.width >= 115 {
            Some(format!(
                " {} root procs restricted (sudo for footprint) ",
                app.snapshot.restricted_procs
            ))
        } else if area.width >= 82 {
            Some(format!(" {} sudo ", app.snapshot.restricted_procs))
        } else {
            None
        };
        if let Some(note) = note {
            block = block.title(
                Line::from(Span::styled(note, Style::default().fg(Color::DarkGray)))
                    .alignment(Alignment::Right),
            );
        }
    }

    let narrow = area.width < 88;
    let user_col_w = if narrow { 10 } else { 14 };
    let mem_col_w = if narrow { 11 } else { 15 };

    let header_style = |field: Option<SortField>| -> Style {
        if field == Some(app.sort_field) {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::BOLD)
        }
    };

    let pid_hdr = if app.sort_field == SortField::Pid {
        format!("PID{arrow}")
    } else {
        "PID".into()
    };
    let cpu_hdr = if app.sort_field == SortField::Cpu {
        format!("CPU%{arrow}")
    } else {
        "CPU%".into()
    };
    let mem_base = if narrow {
        mem_label.to_ascii_uppercase()
    } else {
        format!("MEM({mem_label})")
    };
    let mem_hdr = if app.sort_field == SortField::Mem {
        format!("{mem_base}{arrow}")
    } else {
        mem_base
    };

    let header = Row::new(vec![
        Cell::from(Line::from(pid_hdr).alignment(Alignment::Right))
            .style(header_style(Some(SortField::Pid))),
        Cell::from("USER").style(header_style(None)),
        Cell::from(Line::from(cpu_hdr).alignment(Alignment::Right))
            .style(header_style(Some(SortField::Cpu))),
        Cell::from(Line::from(mem_hdr).alignment(Alignment::Right))
            .style(header_style(Some(SortField::Mem))),
        Cell::from(Line::from("THR").alignment(Alignment::Right)).style(header_style(None)),
        Cell::from("ST").style(header_style(None)),
        Cell::from("COMMAND").style(header_style(None)),
    ])
    .height(1);

    let mode = app.mem_mode;
    let rows: Vec<Row> = visible
        .iter()
        .map(|p| {
            let cpu_style = if p.cpu_pct >= 80.0 {
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
            } else if p.cpu_pct >= 25.0 {
                Style::default().fg(Color::Yellow)
            } else if p.cpu_pct >= 1.0 {
                Style::default().fg(Color::White)
            } else {
                Style::default().fg(Color::DarkGray)
            };

            let (mem_text, mem_style) = match p.display_mem(mode) {
                Some(bytes) => {
                    let style = if bytes >= 1024 * 1024 * 1024 {
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else if bytes >= 256 * 1024 * 1024 {
                        Style::default().fg(Color::White)
                    } else {
                        Style::default().fg(Color::Gray)
                    };
                    (format_bytes_compact(bytes), style)
                }
                None => ("-".into(), Style::default().fg(Color::DarkGray)),
            };

            let thr_text = p
                .threads
                .map(|t| t.to_string())
                .unwrap_or_else(|| "-".into());
            let state_style = match p.state {
                "RUN" => Style::default().fg(Color::Green),
                "ZMB" | "STP" => Style::default().fg(Color::Red),
                _ => Style::default().fg(Color::DarkGray),
            };

            Row::new(vec![
                Cell::from(Line::from(p.pid.to_string()).alignment(Alignment::Right))
                    .style(Style::default().fg(Color::DarkGray)),
                Cell::from(truncate(&p.user, user_col_w as usize))
                    .style(Style::default().fg(Color::Gray)),
                Cell::from(Line::from(format!("{:.1}%", p.cpu_pct)).alignment(Alignment::Right))
                    .style(cpu_style),
                Cell::from(Line::from(mem_text).alignment(Alignment::Right)).style(mem_style),
                Cell::from(Line::from(thr_text).alignment(Alignment::Right))
                    .style(Style::default().fg(Color::DarkGray)),
                Cell::from(p.state).style(state_style),
                Cell::from(p.name.clone()).style(Style::default().fg(Color::White)),
            ])
        })
        .collect();
    drop(visible);

    let table = Table::new(
        rows,
        [
            Constraint::Length(7),
            Constraint::Length(user_col_w),
            Constraint::Length(8),
            Constraint::Length(mem_col_w),
            Constraint::Length(5),
            Constraint::Length(4),
            Constraint::Min(12),
        ],
    )
    .header(header)
    .block(block)
    .column_spacing(1)
    .row_highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );

    frame.render_stateful_widget(table, area, &mut app.table_state);
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    let line = match &app.input_mode {
        InputMode::Filter => Line::from(vec![
            Span::styled(
                " FILTER ",
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(" /{}", app.filter)),
            Span::styled("_", Style::default().fg(Color::Yellow)),
            Span::styled(
                "   [Enter] apply  [Esc] clear",
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        InputMode::ConfirmKill { pid, name } => Line::from(vec![
            Span::styled(
                " KILL ",
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" PID {pid} ({name})?  "),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("[y] ", Style::default().fg(Color::Yellow)),
            Span::raw("SIGTERM  "),
            Span::styled("[9] ", Style::default().fg(Color::Red)),
            Span::raw("SIGKILL  "),
            Span::styled("[Esc] ", Style::default().fg(Color::Cyan)),
            Span::raw("cancel"),
        ]),
        InputMode::Normal => {
            if let Some(status) = app.active_status() {
                Line::from(vec![
                    Span::styled(
                        " INFO ",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!(" {status}")),
                ])
            } else {
                let mut spans = Vec::new();
                for (key, desc) in [
                    ("q", "quit"),
                    ("/", "filter"),
                    ("m/c/p", "sort"),
                    ("r", "mem"),
                    ("space", "pause"),
                    ("+/-", "rate"),
                    ("K", "kill"),
                    ("j/k", "move"),
                ] {
                    spans.push(Span::styled(
                        format!(" {key}"),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ));
                    spans.push(Span::styled(
                        format!(" {desc}"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                Line::from(spans)
            }
        }
    };

    frame.render_widget(Paragraph::new(line), area);
}

fn panel_block(title: Line<'static>) -> Block<'static> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray))
}

fn usage_color(pct: f64) -> Color {
    if pct >= 85.0 {
        Color::Red
    } else if pct >= 60.0 {
        Color::Yellow
    } else {
        Color::Green
    }
}

/// Returns the most recent `max_len` samples ordered newest-first for RightToLeft sparklines.
fn recent_rtl(data: &[u64], max_len: usize) -> Vec<u64> {
    data.iter().rev().take(max_len).copied().collect()
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 1 {
        let mut short: String = taken.chars().take(max_chars - 1).collect();
        short.push('…');
        short
    } else {
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CoreTier, CpuSnapshot, IoSnapshot, MemoryLabels, MemoryPressure};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample_app() -> App {
        let info = SystemInfo {
            hostname: "devbox".into(),
            os_label: "macOS 27.2 (arm64)".into(),
            cpu_brand: "Apple M6".into(),
            core_tiers: vec![
                CoreTier { tag: 'S', count: 2 },
                CoreTier { tag: 'P', count: 4 },
            ],
            total_mem_bytes: 24 * 1024 * 1024 * 1024,
            page_size: 16384,
            is_root: false,
            primary_mem_label: "footprint",
            secondary_mem_label: "rss",
        };
        let snapshot = Snapshot {
            uptime_secs: 3600 * 5 + 120,
            load_avg: [2.1, 1.8, 1.5],
            cpu: CpuSnapshot {
                total_pct: 22.5,
                user_pct: 12.0,
                sys_pct: 10.5,
                idle_pct: 77.5,
                cores: (0..6)
                    .map(|id| CoreUsage {
                        id,
                        tag: 'C',
                        pct: (id as f64 + 1.0) * 10.0,
                    })
                    .collect(),
            },
            memory: MemorySnapshot {
                total: 24 * 1024 * 1024 * 1024,
                used: 16 * 1024 * 1024 * 1024,
                app: 9 * 1024 * 1024 * 1024,
                wired: 3 * 1024 * 1024 * 1024,
                compressed: 4 * 1024 * 1024 * 1024,
                compressed_raw: 8 * 1024 * 1024 * 1024,
                cached: 5 * 1024 * 1024 * 1024,
                free: 2 * 1024 * 1024 * 1024,
                swap_total: 4 * 1024 * 1024 * 1024,
                swap_used: 1024 * 1024 * 1024,
                pressure: MemoryPressure {
                    level: PressureLevel::Normal,
                    detail: "65% free".into(),
                },
                labels: MemoryLabels::default(),
            },
            io: IoSnapshot {
                disk_read_bps: 12_500_000.0,
                disk_write_bps: 4_200_000.0,
                net_rx_bps: 1_500_000.0,
                net_tx_bps: 250_000.0,
            },
            processes: vec![
                ProcessInfo {
                    pid: 101,
                    user: "alice".into(),
                    name: "rust-analyzer".into(),
                    cpu_pct: 18.4,
                    mem_primary: Some(900 * 1024 * 1024),
                    mem_secondary: Some(1100 * 1024 * 1024),
                    threads: Some(12),
                    state: "RUN",
                },
                ProcessInfo {
                    pid: 202,
                    user: "root".into(),
                    name: "WindowServer".into(),
                    cpu_pct: 0.0,
                    mem_primary: None,
                    mem_secondary: None,
                    threads: None,
                    state: "SLP",
                },
            ],
            total_procs: 2,
            running_procs: 1,
            restricted_procs: 1,
        };
        App::new(info, snapshot, Duration::from_secs(1))
    }

    fn render_to_string(app: &mut App, w: u16, h: u16) -> String {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_full_dashboard_without_panicking() {
        let mut app = sample_app();
        let wide = render_to_string(&mut app, 120, 34);
        assert!(wide.contains("rawtop"));
        assert!(wide.contains("16.00 GiB / 24.00 GiB"));
        assert!(wide.contains("NORMAL · 65% free"));
        assert!(wide.contains("rust-analyzer"));
        assert!(wide.contains("WindowServer"));

        let compact = render_to_string(&mut app, 80, 24);
        assert!(compact.contains("Mem 16.00G/24.00G"));
        assert!(compact.contains("NORMAL 65%"));
        assert!(compact.contains("Swap"));
        assert!(compact.contains("rust-analyzer"));

        let tiny = render_to_string(&mut app, 35, 10);
        assert!(tiny.contains("terminal too small"));
    }

    #[test]
    fn filters_and_sorts_processes() {
        let mut app = sample_app();
        assert_eq!(app.visible_processes()[0].pid, 101);
        app.set_sort(SortField::Pid);
        assert_eq!(app.visible_processes()[0].pid, 101);
        app.set_sort(SortField::Pid);
        assert_eq!(app.visible_processes()[0].pid, 202);

        app.filter = "window".into();
        let filtered = app.visible_processes();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "WindowServer");
    }
}
