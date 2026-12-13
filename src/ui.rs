use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Paragraph, Row, Table, TableState,
};

use crate::braille::{BrailleGraph, Y_AXIS_GUTTER, YAxisLabels, fractional_bar_spans};
use crate::config::{Config, LayoutPreset, Rgb, ThemePalette, ThemePreset};
use crate::model::{
    CoreUsage, MemDisplayMode, MemorySnapshot, PressureLevel, ProcessInfo, RingHistory, Snapshot,
    SortField, StorageMount, SystemInfo, format_bytes, format_bytes_compact, format_rate,
    format_uptime,
};

const HISTORY_LEN: usize = 240;
const PROC_HISTORY_LEN: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Filter,
    ConfirmKill { pid: i32, name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewPreset {
    #[default]
    All,
    Cpu,
    Memory,
    IoNet,
    Processes,
}

impl ViewPreset {
    pub fn from_digit(d: char) -> Option<Self> {
        match d {
            '1' => Some(Self::All),
            '2' => Some(Self::Cpu),
            '3' => Some(Self::Memory),
            '4' => Some(Self::IoNet),
            '5' => Some(Self::Processes),
            _ => None,
        }
    }
}

pub struct App {
    pub info: SystemInfo,
    pub snapshot: Snapshot,
    pub config: Config,
    pub interval: Duration,
    pub paused: bool,
    pub sort_field: SortField,
    pub sort_desc: bool,
    pub mem_mode: MemDisplayMode,
    pub view: ViewPreset,
    pub last_zoom: ViewPreset,
    pub filter: String,
    pub input_mode: InputMode,
    pub table_state: TableState,
    pub cpu_total_history: RingHistory,
    pub cpu_sys_history: RingHistory,
    pub mem_used_history: RingHistory,
    pub mem_pressure_history: RingHistory,
    pub disk_read_history: RingHistory,
    pub disk_write_history: RingHistory,
    pub net_rx_history: RingHistory,
    pub net_tx_history: RingHistory,
    pub net_rx_peak: f64,
    pub net_tx_peak: f64,
    pub net_rx_session: u64,
    pub net_tx_session: u64,
    pub proc_cpu_history: HashMap<(i32, u64), RingHistory>,
    pub status: Option<(String, Instant)>,
}

impl App {
    pub fn new(info: SystemInfo, snapshot: Snapshot, config: Config) -> Self {
        let interval = Duration::from_millis(config.interval_ms.clamp(200, 10_000));
        let sort_field = config.sort;
        let sort_desc = sort_field != SortField::Pid;
        let mem_mode = config.mem_mode;
        let mut app = Self {
            info,
            snapshot,
            config,
            interval,
            paused: false,
            sort_field,
            sort_desc,
            mem_mode,
            view: ViewPreset::All,
            last_zoom: ViewPreset::Cpu,
            filter: String::new(),
            input_mode: InputMode::Normal,
            table_state: TableState::default(),
            cpu_total_history: RingHistory::new(HISTORY_LEN),
            cpu_sys_history: RingHistory::new(HISTORY_LEN),
            mem_used_history: RingHistory::new(HISTORY_LEN),
            mem_pressure_history: RingHistory::new(HISTORY_LEN),
            disk_read_history: RingHistory::new(HISTORY_LEN),
            disk_write_history: RingHistory::new(HISTORY_LEN),
            net_rx_history: RingHistory::new(HISTORY_LEN),
            net_tx_history: RingHistory::new(HISTORY_LEN),
            net_rx_peak: 0.0,
            net_tx_peak: 0.0,
            net_rx_session: 0,
            net_tx_session: 0,
            proc_cpu_history: HashMap::new(),
            status: None,
        };
        app.record_history();
        if !app.snapshot.processes.is_empty() {
            app.table_state.select(Some(0));
        }
        app
    }

    pub fn palette(&self) -> ThemePalette {
        self.config.palette()
    }

    pub fn layout(&self) -> LayoutPreset {
        self.config.layout
    }

    pub fn cycle_layout(&mut self) -> LayoutPreset {
        self.config.layout = self.config.layout.next();
        self.config.layout
    }

    pub fn cycle_theme(&mut self) -> ThemePreset {
        self.config.theme = self.config.theme.next();
        self.config.theme
    }

    pub fn set_view(&mut self, view: ViewPreset) {
        self.view = view;
        if view != ViewPreset::All {
            self.last_zoom = view;
        }
    }

    pub fn toggle_zoom(&mut self) {
        if self.view == ViewPreset::All {
            self.view = self.last_zoom;
        } else {
            self.view = ViewPreset::All;
        }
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
        let snap = &self.snapshot;
        self.cpu_total_history
            .push(snap.cpu.total_pct.clamp(0.0, 100.0));
        self.cpu_sys_history
            .push(snap.cpu.sys_pct.clamp(0.0, 100.0));
        self.mem_used_history
            .push(snap.memory.used_pct().clamp(0.0, 100.0));
        self.mem_pressure_history
            .push(snap.memory.pressure.headroom_pct.clamp(0.0, 100.0));
        self.disk_read_history.push(snap.io.disk_read_bps.max(0.0));
        self.disk_write_history
            .push(snap.io.disk_write_bps.max(0.0));
        self.net_rx_history.push(snap.io.net_rx_bps.max(0.0));
        self.net_tx_history.push(snap.io.net_tx_bps.max(0.0));

        self.net_rx_peak = self.net_rx_peak.max(snap.io.net_rx_bps);
        self.net_tx_peak = self.net_tx_peak.max(snap.io.net_tx_bps);
        self.net_rx_session = self
            .net_rx_session
            .saturating_add(snap.io.net_rx_delta_bytes);
        self.net_tx_session = self
            .net_tx_session
            .saturating_add(snap.io.net_tx_delta_bytes);

        let mut live = HashSet::with_capacity(snap.processes.len());
        for p in &snap.processes {
            let key = (p.pid, p.start_key);
            live.insert(key);
            if p.mem_primary.is_some() || p.cpu_pct > 0.0 {
                self.proc_cpu_history
                    .entry(key)
                    .or_insert_with(|| RingHistory::new(PROC_HISTORY_LEN))
                    .push(p.cpu_pct.max(0.0));
            }
        }
        self.proc_cpu_history.retain(|k, _| live.contains(k));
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
        self.config.sort = self.sort_field;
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
        self.config.interval_ms = next;
    }
}

pub fn render(frame: &mut Frame, app: &mut App) {
    let pal = app.palette();
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(pal.bg()).fg(pal.text.to_color())),
        area,
    );

    if area.height < 12 || area.width < 44 {
        let msg = Paragraph::new("rawtop: terminal too small (need >= 44x12)")
            .alignment(Alignment::Center)
            .style(Style::default().fg(pal.dim.to_color()));
        frame.render_widget(msg, area);
        return;
    }

    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(10),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(frame, outer[0], app, &pal);

    let body = outer[1];
    match app.view {
        ViewPreset::Cpu => render_cpu(frame, body, app, &pal),
        ViewPreset::Memory => render_memory(frame, body, app, &pal),
        ViewPreset::IoNet => {
            let split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
                .split(body);
            render_storage(frame, split[0], app, &pal, true);
            render_network(frame, split[1], app, &pal);
        }
        ViewPreset::Processes => {
            if body.height >= 24 {
                let split = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
                    .split(body);
                render_processes(frame, split[0], app, &pal, false);
                render_inspector(frame, split[1], app, &pal);
            } else {
                render_processes(frame, body, app, &pal, false);
            }
        }
        ViewPreset::All => render_all_layout(frame, body, app, &pal),
    }

    render_footer(frame, outer[2], app, &pal);
}

fn render_all_layout(frame: &mut Frame, body: Rect, app: &mut App, pal: &ThemePalette) {
    // On compact 80x24 terminals, use a clean 2-row responsive split regardless of layout preset
    // so every chart and process row remains legible with zero overlapping borders.
    if body.width < 92 || body.height < 23 {
        render_compact_all(frame, body, app, pal);
        return;
    }

    match app.layout() {
        LayoutPreset::Classic => {
            // Variation 01: Full-width tall CPU hero on top; below, Memory + Storage + Network
            // on the left (56%) beside a tall two-line Process Explorer on the right (44%).
            let ideal_cpu = (app.snapshot.cpu.cores.len() as u16 + 2).clamp(11, 15);
            let cpu_h = ideal_cpu.min(((body.height as u32 * 42) / 100) as u16).max(11);
            let vsplit = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(cpu_h), Constraint::Min(12)])
                .split(body);
            render_cpu(frame, vsplit[0], app, pal);

            let lower = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(56), Constraint::Percentage(44)])
                .split(vsplit[1]);

            let left = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Percentage(42),
                    Constraint::Percentage(24),
                    Constraint::Percentage(34),
                ])
                .split(lower[0]);
            render_memory(frame, left[0], app, pal);
            render_storage(frame, left[1], app, pal, false);
            render_network(frame, left[2], app, pal);

            render_processes(frame, lower[1], app, pal, true);
        }
        LayoutPreset::Deck => {
            // Variation 02: Four equally sized high-res Braille dashboards taking ~66% of height
            // above a wide single-row Process strip with RSS, RAM share bar, CPU%, and Footprint.
            let vsplit = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Percentage(33),
                    Constraint::Percentage(33),
                    Constraint::Percentage(34),
                ])
                .split(body);
            let row1 = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(vsplit[0]);
            let row2 = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(vsplit[1]);

            render_cpu(frame, row1[0], app, pal);
            render_memory(frame, row1[1], app, pal);
            render_storage(frame, row2[0], app, pal, false);
            render_network(frame, row2[1], app, pal);
            render_processes(frame, vsplit[2], app, pal, false);
        }
        LayoutPreset::Cockpit => {
            // Variation 03: Asymmetric 58/42 cockpit. Left stack = large live telemetry graphs;
            // Right = Process Explorer above a live Selected Process Deep-Dive Inspector.
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
                .split(body);

            let left = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Percentage(34),
                    Constraint::Percentage(27),
                    Constraint::Percentage(16),
                    Constraint::Percentage(23),
                ])
                .split(cols[0]);
            render_cpu(frame, left[0], app, pal);
            render_memory(frame, left[1], app, pal);
            render_storage(frame, left[2], app, pal, false);
            render_network(frame, left[3], app, pal);

            let right = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
                .split(cols[1]);
            render_processes(frame, right[0], app, pal, false);
            render_inspector(frame, right[1], app, pal);
        }
    }
}

fn render_compact_all(frame: &mut Frame, body: Rect, app: &mut App, pal: &ThemePalette) {
    let top_h = (body.height / 2).clamp(10, 14);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(top_h), Constraint::Min(6)])
        .split(body);

    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[0]);
    render_cpu(frame, top_cols[0], app, pal);

    let right_stack = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(6), Constraint::Min(4)])
        .split(top_cols[1]);
    render_memory(frame, right_stack[0], app, pal);

    let io_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(right_stack[1]);
    render_storage(frame, io_cols[0], app, pal, false);
    render_network(frame, io_cols[1], app, pal);

    render_processes(frame, rows[1], app, pal, false);
}

fn render_header(frame: &mut Frame, area: Rect, app: &App, pal: &ThemePalette) {
    let tier = app.info.tier_summary();
    let cpu_desc = if tier.is_empty() {
        format!("{} · {}c", app.info.cpu_brand, app.snapshot.cpu.cores.len())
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
                .fg(pal.bg_rgb.to_color())
                .bg(pal.accent.to_color())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {} ", app.info.hostname),
            Style::default()
                .fg(pal.text.to_color())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("· {} · {}", app.info.os_label, cpu_desc),
            Style::default().fg(pal.dim.to_color()),
        ),
    ]);

    let status_badge = if app.paused {
        Span::styled(
            " PAUSED ",
            Style::default()
                .fg(pal.bg_rgb.to_color())
                .bg(pal.warn.to_color())
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            format!(" ● {:.1}s ", app.interval.as_secs_f64()),
            Style::default()
                .fg(pal.accent.to_color())
                .add_modifier(Modifier::BOLD),
        )
    };

    let [l1, l5, l15] = app.snapshot.load_avg;
    let mut right_spans = vec![Span::styled("  ", Style::default())];
    if area.width >= 112 {
        right_spans.push(Span::styled(
            format!(
                "[{} · {}]  ",
                app.layout().as_str(),
                app.config.theme.as_str()
            ),
            Style::default().fg(pal.dim.to_color()),
        ));
    }
    right_spans.extend([
        Span::styled("up ", Style::default().fg(pal.dim.to_color())),
        Span::styled(
            format_uptime(app.snapshot.uptime_secs),
            Style::default().fg(pal.text.to_color()),
        ),
        Span::styled("  load ", Style::default().fg(pal.dim.to_color())),
        Span::styled(
            format!("{l1:.2} {l5:.2} {l15:.2} "),
            Style::default().fg(pal.text.to_color()),
        ),
        status_badge,
    ]);
    let right = Line::from(right_spans);

    let split = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(right.width() as u16)])
        .split(area);

    frame.render_widget(Paragraph::new(left), split[0]);
    frame.render_widget(Paragraph::new(right).alignment(Alignment::Right), split[1]);
}

fn render_cpu(frame: &mut Frame, area: Rect, app: &App, pal: &ThemePalette) {
    let cpu = &app.snapshot.cpu;
    let deck = app.layout() == LayoutPreset::Deck;
    let title = Line::from(vec![
        Span::styled(
            " CPU  ",
            Style::default()
                .fg(pal.accent.to_color())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{:4.1}% ", cpu.total_pct),
            Style::default()
                .fg(pal.usage_rgb(cpu.total_pct).to_color())
                .add_modifier(Modifier::BOLD),
        ),
    ]);

    let tier = app.info.tier_summary();
    let right_title = if area.width >= 48 {
        if tier.is_empty() {
            format!(" {} · {}c ", app.info.cpu_brand, cpu.cores.len())
        } else {
            format!(" {} · {}c {} ", app.info.cpu_brand, cpu.cores.len(), tier)
        }
    } else {
        format!(" {}c ", cpu.cores.len())
    };

    let block = panel_block(title, right_title, pal.accent, app.layout(), pal);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 3 || inner.width < 14 {
        return;
    }

    // Place per-core meters in a sleek right-side rail when all cores fit cleanly without clipping.
    let side_cores = inner.width >= 96
        && inner.height >= cpu.cores.len() as u16
        && inner.height <= 18
        && !cpu.cores.is_empty();

    let (graph_region, core_region) = if side_cores {
        let rail_w = 34u16.min(inner.width / 3);
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(20), Constraint::Length(1), Constraint::Length(rail_w)])
            .split(inner);
        (cols[0], Some((cols[2], 1usize)))
    } else {
        let cols = if inner.width >= 76 && cpu.cores.len() >= 8 {
            4
        } else if inner.width >= 54 && cpu.cores.len() > 6 {
            3
        } else if inner.width >= 30 && cpu.cores.len() > 2 {
            2
        } else {
            1
        };
        let core_rows = if cpu.cores.is_empty() {
            0
        } else {
            (cpu.cores.len().div_ceil(cols) as u16).min(inner.height.saturating_sub(3))
        };
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(3), Constraint::Length(core_rows)])
            .split(inner);
        let core_opt = if core_rows > 0 {
            Some((rows[1], cols))
        } else {
            None
        };
        (rows[0], core_opt)
    };

    // Sub-header line + Braille wave inside graph_region
    let g_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(graph_region);

    let sub_left = if g_rows[0].width >= 42 {
        Line::from(vec![
            Span::styled(
                format!("usr {:4.1}%", cpu.user_pct),
                Style::default().fg(pal.accent.to_color()),
            ),
            Span::raw("   "),
            Span::styled(
                format!("sys {:4.1}%", cpu.sys_pct),
                Style::default().fg(pal.warn.to_color()),
            ),
            Span::raw("   "),
            Span::styled(
                format!("idle {:4.1}%", cpu.idle_pct),
                Style::default().fg(pal.dim.to_color()),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                format!("u{:.0}% ", cpu.user_pct),
                Style::default().fg(pal.accent.to_color()),
            ),
            Span::styled(
                format!("s{:.0}%", cpu.sys_pct),
                Style::default().fg(pal.warn.to_color()),
            ),
        ])
    };
    let sub_split = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(8), Constraint::Length(6)])
        .split(g_rows[0]);
    frame.render_widget(Paragraph::new(sub_left), sub_split[0]);
    if g_rows[0].width >= 30 {
        let plot_cols = if g_rows[1].width >= 20 {
            g_rows[1].width - Y_AXIS_GUTTER
        } else {
            g_rows[1].width
        };
        let win_secs = ((app.interval.as_millis() as usize * (plot_cols as usize * 2)) / 1000).max(1);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("{win_secs}s"),
                Style::default().fg(pal.dim.to_color()),
            )))
            .alignment(Alignment::Right),
            sub_split[1],
        );
    }

    if g_rows[1].height > 0 {
        let total_data = app.cpu_total_history.as_vec();
        let sys_data = app.cpu_sys_history.as_vec();
        let fill = !deck;
        let graph = BrailleGraph::new(*pal)
            .bounds(0.0, 100.0)
            .cross_grid(deck)
            .y_labels(YAxisLabels::percent(100.0))
            .add_series(&total_data, pal.accent, fill, pal.gradient_cpu && fill)
            .add_series(&sys_data, pal.warn, fill, false);
        frame.render_widget(graph, g_rows[1]);
    }

    if let Some((c_area, cols)) = core_region {
        let lines = build_core_grid(&cpu.cores, cols, c_area.width as usize, c_area.height as usize, pal);
        frame.render_widget(Paragraph::new(lines), c_area);
    }
}

fn build_core_grid(
    cores: &[CoreUsage],
    cols: usize,
    width: usize,
    max_rows: usize,
    pal: &ThemePalette,
) -> Vec<Line<'static>> {
    let rows = cores.len().div_ceil(cols).min(max_rows);
    if rows == 0 {
        return Vec::new();
    }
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
                let color = pal.usage_rgb(core.pct);

                spans.push(Span::styled(label, Style::default().fg(pal.dim.to_color())));
                spans.extend(fractional_bar_spans(core.pct / 100.0, bar_w, color, pal));
                spans.push(Span::styled(
                    pct_str,
                    Style::default().fg(pal.text.to_color()),
                ));
            } else {
                spans.push(Span::raw(" ".repeat(col_w)));
            }
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn render_memory(frame: &mut Frame, area: Rect, app: &App, pal: &ThemePalette) {
    let mem = &app.snapshot.memory;
    let deck = app.layout() == LayoutPreset::Deck;
    let compact = area.width < 54;

    let pressure_rgb = match mem.pressure.level {
        PressureLevel::Normal => pal.accent,
        PressureLevel::Warn => pal.warn,
        PressureLevel::Critical => pal.danger,
    };
    let pressure_badge = if mem.pressure.detail.is_empty() {
        format!(" {} ", mem.pressure.level.label())
    } else if compact {
        let short = mem
            .pressure
            .detail
            .replace(" free", "")
            .replace(" avail", "");
        format!(" {} {short} ", mem.pressure.level.label())
    } else {
        format!(" {} · {} ", mem.pressure.level.label(), mem.pressure.detail)
    };

    let title_word = if compact {
        "Mem"
    } else if deck {
        "MEMORY"
    } else {
        "Memory"
    };
    let title = if compact {
        Line::from(vec![
            Span::styled(
                format!(" {title_word} "),
                Style::default()
                    .fg(pal.mem_app.to_color())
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
                    .fg(pal.text.to_color())
                    .add_modifier(Modifier::BOLD),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                format!(" {title_word}  "),
                Style::default()
                    .fg(pal.mem_app.to_color())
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
                    .fg(pal.text.to_color())
                    .add_modifier(Modifier::BOLD),
            ),
        ])
    };

    let border_type = if deck {
        BorderType::Plain
    } else {
        BorderType::Rounded
    };
    let block = Block::default()
        .title(title)
        .title(
            Line::from(Span::styled(
                pressure_badge,
                Style::default()
                    .fg(pal.bg_rgb.to_color())
                    .bg(pressure_rgb.to_color())
                    .add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Right),
        )
        .borders(Borders::ALL)
        .border_type(border_type)
        .border_style(Style::default().fg(pal.border_for(pal.mem_app)));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 4 || inner.width < 20 {
        return;
    }

    let show_graph = inner.height >= 6;
    let legend_rows = if compact { 3u16 } else { 2u16 };
    let bar_and_legend_h = 1 + legend_rows;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(if show_graph {
            vec![
                Constraint::Length(bar_and_legend_h),
                Constraint::Length(1),
                Constraint::Min(1),
            ]
        } else {
            vec![Constraint::Min(4)]
        })
        .split(inner);

    let bar_line = build_memory_bar(mem, inner.width as usize, pal);
    let mut header_lines = vec![bar_line];

    let swap_text = if mem.swap_total > 0 {
        format!(
            "{} / {}",
            format_bytes_compact(mem.swap_used),
            format_bytes_compact(mem.swap_total)
        )
    } else {
        "none".into()
    };
    let swap_rgb = if mem.swap_used > 0 { pal.warn } else { pal.dim };

    if compact {
        let left_w = (inner.width as usize / 2).max(16);
        let comp_short = if mem.labels.compressed.len() > 6 {
            "Compr"
        } else {
            mem.labels.compressed
        };
        header_lines.push(two_col_line(
            vec![
                Span::styled("● ", Style::default().fg(pal.mem_app.to_color())),
                Span::styled(
                    format!("{:<6} ", truncate(mem.labels.app, 6)),
                    Style::default().fg(pal.dim.to_color()),
                ),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.app)),
                    Style::default().fg(pal.text.to_color()),
                ),
            ],
            vec![
                Span::styled("● ", Style::default().fg(pal.mem_cached.to_color())),
                Span::styled(
                    format!("{:<6} ", truncate(mem.labels.cached, 6)),
                    Style::default().fg(pal.dim.to_color()),
                ),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.cached)),
                    Style::default().fg(pal.text.to_color()),
                ),
            ],
            left_w,
        ));
        header_lines.push(two_col_line(
            vec![
                Span::styled("● ", Style::default().fg(pal.mem_wired.to_color())),
                Span::styled(
                    format!("{:<6} ", truncate(mem.labels.wired, 6)),
                    Style::default().fg(pal.dim.to_color()),
                ),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.wired)),
                    Style::default().fg(pal.text.to_color()),
                ),
            ],
            vec![
                Span::styled("░ ", Style::default().fg(pal.text.to_color())),
                Span::styled(format!("{:<6} ", "Free"), Style::default().fg(pal.dim.to_color())),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.free)),
                    Style::default().fg(pal.text.to_color()),
                ),
            ],
            left_w,
        ));
        header_lines.push(two_col_line(
            vec![
                Span::styled("● ", Style::default().fg(pal.mem_compressed.to_color())),
                Span::styled(
                    format!("{comp_short:<6} "),
                    Style::default().fg(pal.dim.to_color()),
                ),
                Span::styled(
                    format!("{:>6}", format_bytes_compact(mem.compressed)),
                    Style::default().fg(pal.text.to_color()),
                ),
            ],
            vec![
                Span::styled("  Swap ", Style::default().fg(pal.dim.to_color())),
                Span::styled(swap_text.replace(" / ", "/"), Style::default().fg(swap_rgb.to_color())),
            ],
            left_w,
        ));
    } else {
        // Wide 3-column breakdown matching the preview, plus inline fractional swap bar.
        let comp_ratio = mem
            .compression_ratio()
            .map(|r| format!(" ({r:.1}x)"))
            .unwrap_or_default();
        let w = inner.width as usize;
        // Reserve 30 chars for the third column ("● Compressed 12.34 GiB (1.9x)") so ratio never clips.
        let col1 = (w.saturating_sub(30) / 2).clamp(17, 22);
        let col2 = (w.saturating_sub(30) / 2).clamp(17, 22);

        let mut row1 = Vec::new();
        push_padded(
            &mut row1,
            vec![
                Span::styled("● ", Style::default().fg(pal.mem_app.to_color())),
                Span::styled(
                    format!("{} ", mem.labels.app),
                    Style::default().fg(pal.mem_app.to_color()),
                ),
                Span::styled(
                    format_bytes(mem.app),
                    Style::default().fg(pal.text.to_color()),
                ),
            ],
            col1,
        );
        push_padded(
            &mut row1,
            vec![
                Span::styled("● ", Style::default().fg(pal.mem_wired.to_color())),
                Span::styled(
                    format!("{} ", mem.labels.wired),
                    Style::default().fg(pal.mem_wired.to_color()),
                ),
                Span::styled(
                    format_bytes(mem.wired),
                    Style::default().fg(pal.text.to_color()),
                ),
            ],
            col2,
        );
        row1.extend([
            Span::styled("● ", Style::default().fg(pal.mem_compressed.to_color())),
            Span::styled(
                format!("{} ", mem.labels.compressed),
                Style::default().fg(pal.mem_compressed.to_color()),
            ),
            Span::styled(
                format!("{}{comp_ratio}", format_bytes(mem.compressed)),
                Style::default().fg(pal.text.to_color()),
            ),
        ]);

        let mut row2 = Vec::new();
        push_padded(
            &mut row2,
            vec![
                Span::styled("● ", Style::default().fg(pal.mem_cached.to_color())),
                Span::styled(
                    format!("{} ", mem.labels.cached),
                    Style::default().fg(pal.mem_cached.to_color()),
                ),
                Span::styled(
                    format_bytes(mem.cached),
                    Style::default().fg(pal.text.to_color()),
                ),
            ],
            col1,
        );
        push_padded(
            &mut row2,
            vec![
                Span::styled("░ ", Style::default().fg(pal.text.to_color())),
                Span::styled("Free ", Style::default().fg(pal.dim.to_color())),
                Span::styled(
                    format_bytes(mem.free),
                    Style::default().fg(pal.text.to_color()),
                ),
            ],
            col2,
        );
        let swap_label = format!("Swap {swap_text}");
        let used_so_far: usize = row2.iter().map(|s| s.width()).sum();
        let swap_bar_w = w.saturating_sub(used_so_far + swap_label.len() + 2).min(14);
        row2.push(Span::styled(
            swap_label,
            Style::default().fg(swap_rgb.to_color()),
        ));
        if swap_bar_w >= 4 && mem.swap_total > 0 {
            row2.push(Span::raw(" "));
            let ratio = mem.swap_used as f64 / mem.swap_total as f64;
            row2.extend(fractional_bar_spans(ratio, swap_bar_w, pal.warn, pal));
        }

        header_lines.push(Line::from(row1));
        header_lines.push(Line::from(row2));
    }

    frame.render_widget(Paragraph::new(header_lines), chunks[0]);

    if show_graph && chunks.len() >= 3 {
        let sub_left = Line::from(vec![
            Span::styled("Used %", Style::default().fg(pal.mem_app.to_color())),
            Span::raw("   "),
            Span::styled(
                "Pressure · headroom %",
                Style::default().fg(pal.accent.to_color()),
            ),
        ]);
        let sub_split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(10), Constraint::Length(14)])
            .split(chunks[1]);
        frame.render_widget(Paragraph::new(sub_left), sub_split[0]);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "0-100%",
                Style::default().fg(pal.dim.to_color()),
            )))
            .alignment(Alignment::Right),
            sub_split[1],
        );

        let used_hist = app.mem_used_history.as_vec();
        let press_hist = app.mem_pressure_history.as_vec();
        let graph = BrailleGraph::new(*pal)
            .bounds(0.0, 100.0)
            .cross_grid(deck)
            .y_labels(YAxisLabels::percent(100.0))
            .add_series(&used_hist, pal.mem_app, false, false)
            .add_series(&press_hist, pal.accent, false, false);
        frame.render_widget(graph, chunks[2]);
    }
}

fn build_memory_bar(mem: &MemorySnapshot, width: usize, pal: &ThemePalette) -> Line<'static> {
    if width == 0 || mem.total == 0 {
        return Line::raw("");
    }
    let total = mem.total as f64;
    let segments = [
        (mem.app, pal.mem_app, "█"),
        (mem.wired, pal.mem_wired, "█"),
        (mem.compressed, pal.mem_compressed, "█"),
        (mem.cached, pal.mem_cached, "█"),
        (mem.free, pal.text, "░"),
    ];

    let mut remaining = width;
    let mut spans = Vec::with_capacity(6);
    for (bytes, color, glyph) in segments {
        if remaining == 0 || bytes == 0 {
            continue;
        }
        let raw = ((bytes as f64 / total) * width as f64).round() as usize;
        let cells = if raw == 0 && (bytes as f64 / total) >= 0.005 {
            1
        } else {
            raw
        }
        .min(remaining);
        if cells > 0 {
            spans.push(Span::styled(
                glyph.repeat(cells),
                Style::default().fg(color.to_color()),
            ));
            remaining -= cells;
        }
    }
    if remaining > 0 {
        spans.push(Span::styled(
            "·".repeat(remaining),
            Style::default().fg(pal.dim.to_color()),
        ));
    }
    Line::from(spans)
}

fn render_storage(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    pal: &ThemePalette,
    show_all_mounts: bool,
) {
    let io = &app.snapshot.io;
    let deck = app.layout() == LayoutPreset::Deck;
    let primary = io.mounts.first();

    let (title_text, right_text) = match primary {
        Some(m) if area.width >= 34 => (
            format!(
                " {}  {}  {} ",
                if deck { "STORAGE" } else { "Storage" },
                m.mount_point,
                m.fs_type
            ),
            format!(
                " {} / {} ({:.0}%) ",
                format_bytes_compact(m.used_bytes),
                format_bytes_compact(m.total_bytes),
                m.used_pct()
            ),
        ),
        Some(m) => (
            format!(" Disk {} ", m.mount_point),
            format!(" {:.0}% ", m.used_pct()),
        ),
        None => (
            if deck {
                " STORAGE ".into()
            } else {
                " Storage ".into()
            },
            String::new(),
        ),
    };

    let title = Line::from(Span::styled(
        title_text,
        Style::default()
            .fg(pal.warn.to_color())
            .add_modifier(Modifier::BOLD),
    ));
    let block = panel_block(title, right_text, pal.warn, app.layout(), pal);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width < 12 {
        return;
    }

    let mount_rows: Vec<&StorageMount> = if show_all_mounts {
        io.mounts.iter().take(4).collect()
    } else {
        primary.into_iter().collect()
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    let bar_w = inner.width as usize;

    if show_all_mounts {
        for m in &mount_rows {
            let label = format!("{:<14} ", truncate(&m.mount_point, 14));
            let stat = format!(
                " {:>6}/{:<6} {:>3.0}%",
                format_bytes_compact(m.used_bytes),
                format_bytes_compact(m.total_bytes),
                m.used_pct()
            );
            let gw = bar_w.saturating_sub(label.len() + stat.len());
            let mut spans = vec![Span::styled(label, Style::default().fg(pal.text.to_color()))];
            spans.extend(fractional_bar_spans(m.used_pct() / 100.0, gw, pal.warn, pal));
            spans.push(Span::styled(stat, Style::default().fg(pal.dim.to_color())));
            lines.push(Line::from(spans));
        }
    } else if let Some(m) = primary {
        lines.push(Line::from(fractional_bar_spans(
            m.used_pct() / 100.0,
            bar_w,
            pal.warn,
            pal,
        )));
    }

    let top_h = (lines.len() as u16).min(inner.height);
    let has_io_row = inner.height > top_h;
    let has_graph = inner.height > top_h + 1;

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(if has_graph {
            vec![
                Constraint::Length(top_h),
                Constraint::Length(1),
                Constraint::Min(1),
            ]
        } else if has_io_row {
            vec![Constraint::Length(top_h), Constraint::Min(1)]
        } else {
            vec![Constraint::Min(1)]
        })
        .split(inner);

    if top_h > 0 {
        frame.render_widget(Paragraph::new(lines), rows[0]);
    }

    let disk_scale = app
        .disk_read_history
        .max_value()
        .max(app.disk_write_history.max_value())
        .max(1024.0 * 1024.0);

    if has_io_row {
        let rate_line = if inner.width >= 30 {
            Line::from(vec![
                Span::styled(
                    format!("Read {}", format_rate(io.disk_read_bps)),
                    Style::default().fg(pal.mem_app.to_color()),
                ),
                Span::raw("   "),
                Span::styled(
                    format!("Write {}", format_rate(io.disk_write_bps)),
                    Style::default().fg(pal.danger.to_color()),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled(
                    format!("R {} ", format_rate(io.disk_read_bps)),
                    Style::default().fg(pal.mem_app.to_color()),
                ),
                Span::styled(
                    format!("W {}", format_rate(io.disk_write_bps)),
                    Style::default().fg(pal.danger.to_color()),
                ),
            ])
        };

        if inner.width >= 48 {
            let split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Min(20), Constraint::Length(22)])
                .split(rows[1]);
            frame.render_widget(Paragraph::new(rate_line), split[0]);
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!("scale {}", format_rate(disk_scale)),
                    Style::default().fg(pal.dim.to_color()),
                )))
                .alignment(Alignment::Right),
                split[1],
            );
        } else {
            frame.render_widget(Paragraph::new(rate_line), rows[1]);
        }
    }

    if has_graph {
        let r_hist = app.disk_read_history.as_vec();
        let w_hist = app.disk_write_history.as_vec();
        let graph = BrailleGraph::new(*pal)
            .bounds(0.0, disk_scale)
            .cross_grid(deck)
            .y_labels(YAxisLabels::rate(disk_scale))
            .add_series(&r_hist, pal.mem_app, false, false)
            .add_series(&w_hist, pal.danger, false, false);
        frame.render_widget(graph, rows[2]);
    }
}

fn render_network(frame: &mut Frame, area: Rect, app: &App, pal: &ThemePalette) {
    let io = &app.snapshot.io;
    let deck = app.layout() == LayoutPreset::Deck;
    let iface = if io.net_iface.is_empty() {
        "net"
    } else {
        io.net_iface.as_str()
    };
    let title = Line::from(Span::styled(
        if area.width >= 30 {
            format!(" {}  {iface} ", if deck { "NETWORK" } else { "Network" })
        } else {
            format!(" Net {iface} ")
        },
        Style::default()
            .fg(pal.accent.to_color())
            .add_modifier(Modifier::BOLD),
    ));
    let right_title = if area.width >= 30 && !io.net_ip.is_empty() {
        format!(" {} ", io.net_ip)
    } else {
        String::new()
    };
    let block = panel_block(title, right_title, pal.accent, app.layout(), pal);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 2 || inner.width < 12 {
        return;
    }

    let rx_meta = if inner.width >= 48 {
        format!(
            "peak {}   session {}",
            format_rate(app.net_rx_peak),
            format_bytes_compact(app.net_rx_session)
        )
    } else if inner.width >= 30 {
        format!("pk {}", format_rate(app.net_rx_peak))
    } else {
        String::new()
    };
    let tx_meta = if inner.width >= 48 {
        format!(
            "peak {}   session {}",
            format_rate(app.net_tx_peak),
            format_bytes_compact(app.net_tx_session)
        )
    } else if inner.width >= 30 {
        format!("pk {}", format_rate(app.net_tx_peak))
    } else {
        String::new()
    };

    if inner.height < 4 {
        let lines = vec![
            Line::from(vec![
                Span::styled("↓ ", Style::default().fg(pal.accent.to_color())),
                Span::styled(
                    format_rate(io.net_rx_bps),
                    Style::default().fg(pal.text.to_color()),
                ),
            ]),
            Line::from(vec![
                Span::styled("↑ ", Style::default().fg(pal.warn.to_color())),
                Span::styled(
                    format_rate(io.net_tx_bps),
                    Style::default().fg(pal.text.to_color()),
                ),
            ]),
        ];
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .split(inner);

    // Download header
    let rx_split = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(12), Constraint::Length(rx_meta.len() as u16)])
        .split(rows[0]);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                format!("↓ {}", format_rate(io.net_rx_bps)),
                Style::default()
                    .fg(pal.accent.to_color())
                    .add_modifier(Modifier::BOLD),
            ),
        ])),
        rx_split[0],
    );
    if !rx_meta.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                rx_meta,
                Style::default().fg(pal.dim.to_color()),
            )))
            .alignment(Alignment::Right),
            rx_split[1],
        );
    }

    // Mirrored Braille wave: top half RX rising upward, bottom half TX hanging downward.
    let wave_h = rows[1].height;
    let up_h = wave_h.div_ceil(2);
    let down_h = wave_h.saturating_sub(up_h);
    let wave_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(up_h), Constraint::Length(down_h)])
        .split(rows[1]);

    let rx_hist = app.net_rx_history.as_vec();
    let tx_hist = app.net_tx_history.as_vec();
    let rx_max = app.net_rx_peak.max(16.0 * 1024.0);
    let tx_max = app.net_tx_peak.max(16.0 * 1024.0);

    frame.render_widget(
        BrailleGraph::new(*pal)
            .bounds(0.0, rx_max)
            .cross_grid(deck)
            .y_labels(YAxisLabels::rate(rx_max))
            .add_series(&rx_hist, pal.accent, true, false),
        wave_rows[0],
    );
    if down_h > 0 {
        frame.render_widget(
            BrailleGraph::new(*pal)
                .bounds(0.0, tx_max)
                .flip(true)
                .cross_grid(deck)
                .y_labels(YAxisLabels::rate_mirrored_bottom(tx_max))
                .add_series(&tx_hist, pal.warn, true, false),
            wave_rows[1],
        );
    }

    // Upload footer
    let tx_split = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(12), Constraint::Length(tx_meta.len() as u16)])
        .split(rows[2]);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("↑ {}", format_rate(io.net_tx_bps)),
            Style::default()
                .fg(pal.warn.to_color())
                .add_modifier(Modifier::BOLD),
        ))),
        tx_split[0],
    );
    if !tx_meta.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                tx_meta,
                Style::default().fg(pal.dim.to_color()),
            )))
            .alignment(Alignment::Right),
            tx_split[1],
        );
    }
}

fn render_processes(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    pal: &ThemePalette,
    prefer_two_line: bool,
) {
    let visible = app.visible_processes();
    let arrow = if app.sort_desc { "▼" } else { "▲" };
    let mem_label = app.active_mem_label();
    let deck = app.layout() == LayoutPreset::Deck;
    let wide = area.width >= 104;
    let two_line = !wide && prefer_two_line && area.height >= 16;

    let label_str = if deck {
        "TOP PROCESSES"
    } else {
        "Process explorer"
    };
    let mut title_spans = vec![
        Span::styled(
            format!(" {label_str} "),
            Style::default()
                .fg(pal.mem_app.to_color())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "({} · {} run) ",
                app.snapshot.total_procs, app.snapshot.running_procs
            ),
            Style::default().fg(pal.dim.to_color()),
        ),
    ];
    if !app.filter.is_empty() {
        title_spans.push(Span::styled(
            format!("\"/{}\" ({}) ", app.filter, visible.len()),
            Style::default()
                .fg(pal.warn.to_color())
                .add_modifier(Modifier::BOLD),
        ));
    }

    let right_title = if !app.info.is_root && app.snapshot.restricted_procs > 0 && area.width >= 72
    {
        format!(
            " {}:{} {arrow} · {} sudo ",
            app.sort_field.label().to_ascii_lowercase(),
            mem_label,
            app.snapshot.restricted_procs
        )
    } else {
        format!(" {mem_label} {arrow} ")
    };

    let block = panel_block(Line::from(title_spans), right_title, pal.mem_app, app.layout(), pal);

    let hdr_style = |field: Option<SortField>| -> Style {
        if field == Some(app.sort_field) {
            Style::default()
                .fg(pal.mem_app.to_color())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(pal.dim.to_color())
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
    let mem_hdr = if app.sort_field == SortField::Mem {
        format!("{}{arrow}", mem_label.to_ascii_uppercase())
    } else {
        mem_label.to_ascii_uppercase()
    };

    let mode = app.mem_mode;
    let total_ram = app.snapshot.memory.total.max(1) as f64;
    let selected_idx = app.table_state.selected();

    let (header, rows, widths): (Row<'static>, Vec<Row<'static>>, Vec<Constraint>) = if wide {
        let h = Row::new(vec![
            Cell::from(Line::from(pid_hdr).alignment(Alignment::Right))
                .style(hdr_style(Some(SortField::Pid))),
            Cell::from("COMMAND").style(hdr_style(None)),
            Cell::from("USER").style(hdr_style(None)),
            Cell::from(Line::from("THR").alignment(Alignment::Right)).style(hdr_style(None)),
            Cell::from("ST").style(hdr_style(None)),
            Cell::from(Line::from(app.info.secondary_mem_label.to_ascii_uppercase()).alignment(Alignment::Right))
                .style(hdr_style(None)),
            Cell::from("SHARE OF RAM").style(hdr_style(None)),
            Cell::from(Line::from(cpu_hdr).alignment(Alignment::Right))
                .style(hdr_style(Some(SortField::Cpu))),
            Cell::from(Line::from(mem_hdr).alignment(Alignment::Right))
                .style(hdr_style(Some(SortField::Mem))),
        ]);

        let rs = visible
            .iter()
            .enumerate()
            .map(|(idx, p)| {
                let is_sel = selected_idx == Some(idx);
                let mem_val = p.display_mem(mode);
                let sec_text = p
                    .mem_secondary
                    .map(format_bytes_compact)
                    .unwrap_or_else(|| "-".into());
                let share_line = match mem_val {
                    Some(b) => {
                        let frac = b as f64 / total_ram;
                        let mut spans = fractional_bar_spans(frac, 8, pal.mem_app, pal);
                        spans.push(Span::styled(
                            format!(" {:4.1}%", frac * 100.0),
                            Style::default().fg(pal.dim.to_color()),
                        ));
                        Line::from(spans)
                    }
                    None => Line::from(Span::styled("-", Style::default().fg(pal.dim.to_color()))),
                };

                Row::new(vec![
                    Cell::from(Line::from(p.pid.to_string()).alignment(Alignment::Right)).style(
                        Style::default().fg(if is_sel {
                            pal.mem_app.to_color()
                        } else {
                            pal.dim.to_color()
                        }),
                    ),
                    Cell::from(p.name.clone()).style(Style::default().fg(pal.text.to_color())),
                    Cell::from(truncate(&p.user, 13)).style(Style::default().fg(pal.dim.to_color())),
                    Cell::from(
                        Line::from(
                            p.threads
                                .map(|t| t.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                        .alignment(Alignment::Right),
                    )
                    .style(Style::default().fg(pal.dim.to_color())),
                    Cell::from(p.state).style(state_style(p.state, pal)),
                    Cell::from(Line::from(sec_text).alignment(Alignment::Right))
                        .style(Style::default().fg(pal.dim.to_color())),
                    Cell::from(share_line),
                    Cell::from(Line::from(format!("{:.1}%", p.cpu_pct)).alignment(Alignment::Right))
                        .style(proc_cpu_style(p.cpu_pct, pal)),
                    Cell::from(
                        Line::from(
                            mem_val
                                .map(format_bytes_compact)
                                .unwrap_or_else(|| "-".into()),
                        )
                        .alignment(Alignment::Right),
                    )
                    .style(proc_mem_style(mem_val, pal)),
                ])
            })
            .collect();

        let ws = vec![
            Constraint::Length(7),
            Constraint::Min(18),
            Constraint::Length(14),
            Constraint::Length(4),
            Constraint::Length(4),
            Constraint::Length(8),
            Constraint::Length(15),
            Constraint::Length(7),
            Constraint::Length(11),
        ];
        (h, rs, ws)
    } else if two_line {
        let h = Row::new(vec![
            Cell::from(Line::from(pid_hdr).alignment(Alignment::Right))
                .style(hdr_style(Some(SortField::Pid))),
            Cell::from("COMMAND").style(hdr_style(None)),
            Cell::from(Line::from(cpu_hdr).alignment(Alignment::Right))
                .style(hdr_style(Some(SortField::Cpu))),
            Cell::from(Line::from(mem_hdr).alignment(Alignment::Right))
                .style(hdr_style(Some(SortField::Mem))),
        ]);

        let rs = visible
            .iter()
            .enumerate()
            .map(|(idx, p)| {
                let is_sel = selected_idx == Some(idx);
                let mem_val = p.display_mem(mode);
                let meta = match p.threads {
                    Some(thr) => format!("{} · {thr} thr · {}", p.user, p.state),
                    None => format!("{} · restricted", p.user),
                };
                let bar_line = match mem_val {
                    Some(b) => {
                        let ratio = b as f64 / (1024.0 * 1024.0 * 1024.0);
                        Line::from(fractional_bar_spans(
                            ratio,
                            10,
                            pal.bg_rgb.mix(pal.mem_app, 0.72),
                            pal,
                        ))
                        .alignment(Alignment::Right)
                    }
                    None => Line::raw(""),
                };

                Row::new(vec![
                    Cell::from(vec![
                        Line::from(p.pid.to_string()).alignment(Alignment::Right),
                        Line::raw(""),
                    ])
                    .style(Style::default().fg(if is_sel {
                        pal.mem_app.to_color()
                    } else {
                        pal.dim.to_color()
                    })),
                    Cell::from(vec![
                        Line::from(Span::styled(
                            p.name.clone(),
                            Style::default().fg(pal.text.to_color()),
                        )),
                        Line::from(Span::styled(meta, Style::default().fg(pal.dim.to_color()))),
                    ]),
                    Cell::from(vec![
                        Line::from(format!("{:.1}%", p.cpu_pct)).alignment(Alignment::Right),
                        Line::raw(""),
                    ])
                    .style(proc_cpu_style(p.cpu_pct, pal)),
                    Cell::from(vec![
                        Line::from(
                            mem_val
                                .map(format_bytes_compact)
                                .unwrap_or_else(|| "-".into()),
                        )
                        .alignment(Alignment::Right),
                        bar_line,
                    ])
                    .style(proc_mem_style(mem_val, pal)),
                ])
                .height(2)
            })
            .collect();

        let ws = vec![
            Constraint::Length(6),
            Constraint::Min(14),
            Constraint::Length(7),
            Constraint::Length(11),
        ];
        (h, rs, ws)
    } else {
        let h = Row::new(vec![
            Cell::from(Line::from(pid_hdr).alignment(Alignment::Right))
                .style(hdr_style(Some(SortField::Pid))),
            Cell::from("COMMAND").style(hdr_style(None)),
            Cell::from(Line::from(cpu_hdr).alignment(Alignment::Right))
                .style(hdr_style(Some(SortField::Cpu))),
            Cell::from(Line::from(mem_hdr).alignment(Alignment::Right))
                .style(hdr_style(Some(SortField::Mem))),
        ]);

        let rs = visible
            .iter()
            .enumerate()
            .map(|(idx, p)| {
                let is_sel = selected_idx == Some(idx);
                let mem_val = p.display_mem(mode);
                Row::new(vec![
                    Cell::from(Line::from(p.pid.to_string()).alignment(Alignment::Right)).style(
                        Style::default().fg(if is_sel {
                            pal.mem_app.to_color()
                        } else {
                            pal.dim.to_color()
                        }),
                    ),
                    Cell::from(p.name.clone()).style(Style::default().fg(pal.text.to_color())),
                    Cell::from(Line::from(format!("{:.1}%", p.cpu_pct)).alignment(Alignment::Right))
                        .style(proc_cpu_style(p.cpu_pct, pal)),
                    Cell::from(
                        Line::from(
                            mem_val
                                .map(format_bytes_compact)
                                .unwrap_or_else(|| "-".into()),
                        )
                        .alignment(Alignment::Right),
                    )
                    .style(proc_mem_style(mem_val, pal)),
                ])
            })
            .collect();

        let ws = vec![
            Constraint::Length(6),
            Constraint::Min(12),
            Constraint::Length(7),
            Constraint::Length(11),
        ];
        (h, rs, ws)
    };
    drop(visible);

    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .column_spacing(1)
        .highlight_symbol("▌")
        .row_highlight_style(
            Style::default()
                .bg(pal.select_bg())
                .fg(pal.text.to_color())
                .add_modifier(Modifier::BOLD),
        );

    frame.render_stateful_widget(table, area, &mut app.table_state);
}

fn render_inspector(frame: &mut Frame, area: Rect, app: &App, pal: &ThemePalette) {
    let selected = app.selected_process();
    let deck = app.layout() == LayoutPreset::Deck;
    let right_title = match selected {
        Some(p) => format!(" PID {} ", p.pid),
        None => " none ".into(),
    };
    let title = Line::from(Span::styled(
        if deck {
            " SELECTED PROCESS "
        } else {
            " Selected process "
        },
        Style::default()
            .fg(pal.warn.to_color())
            .add_modifier(Modifier::BOLD),
    ));
    let block = panel_block(title, right_title, pal.warn, app.layout(), pal);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 4 || inner.width < 20 {
        return;
    }

    let Some(proc) = selected else {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No process selected",
                Style::default().fg(pal.dim.to_color()),
            )),
            inner,
        );
        return;
    };

    let meta = match proc.threads {
        Some(t) => format!("{}   {t} threads   {}", proc.user, proc.state),
        None => format!("{} · restricted (run with sudo)", proc.user),
    };

    let mem1 = proc.mem_primary;
    let mem2 = proc.mem_secondary;
    let scale_bytes = mem1
        .unwrap_or(0)
        .max(mem2.unwrap_or(0))
        .max(1024 * 1024 * 1024);
    let bar_w = (inner.width as usize).saturating_sub(21);

    let make_mem_row = |label: &str, val: Option<u64>, color: Rgb| -> Line<'static> {
        let mut spans = vec![Span::styled(
            format!("{label:<10} "),
            Style::default().fg(color.to_color()),
        )];
        match val {
            Some(b) => {
                spans.extend(fractional_bar_spans(
                    b as f64 / scale_bytes as f64,
                    bar_w,
                    color,
                    pal,
                ));
                spans.push(Span::styled(
                    format!(" {:>8}", format_bytes_compact(b)),
                    Style::default().fg(pal.text.to_color()),
                ));
            }
            None => {
                spans.push(Span::styled(
                    format!("{:>w$}", "-", w = bar_w + 9),
                    Style::default().fg(pal.dim.to_color()),
                ));
            }
        }
        Line::from(spans)
    };

    let top_lines = vec![
        Line::from(Span::styled(
            truncate(&proc.name, inner.width as usize),
            Style::default()
                .fg(pal.warn.to_color())
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(meta, Style::default().fg(pal.dim.to_color()))),
        Line::from(Span::styled(
            format!("Scale: {}", format_bytes_compact(scale_bytes)),
            Style::default().fg(pal.dim.to_color()),
        ))
        .alignment(Alignment::Right),
        make_mem_row(app.info.primary_mem_label, mem1, pal.accent),
        make_mem_row(app.info.secondary_mem_label, mem2, pal.warn),
    ];

    let show_graph = inner.height >= 10;
    let show_exe = inner.height >= 8;

    let mut constraints = vec![Constraint::Length(5.min(inner.height))];
    if show_graph {
        constraints.push(Constraint::Length(1));
        constraints.push(Constraint::Min(2));
    }
    if show_exe {
        constraints.push(Constraint::Length(2));
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    frame.render_widget(Paragraph::new(top_lines), chunks[0]);

    let mut next_chunk = 1;
    if show_graph {
        let cpu_hdr = Line::from(vec![
            Span::styled(
                format!("CPU  {:.1}%", proc.cpu_pct),
                Style::default()
                    .fg(pal.accent.to_color())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("   history", Style::default().fg(pal.dim.to_color())),
        ]);
        frame.render_widget(Paragraph::new(cpu_hdr), chunks[next_chunk]);
        next_chunk += 1;

        let hist = app
            .proc_cpu_history
            .get(&(proc.pid, proc.start_key))
            .map(RingHistory::as_vec)
            .unwrap_or_default();
        if hist.is_empty() {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "Collecting samples…",
                    Style::default().fg(pal.dim.to_color()),
                )),
                chunks[next_chunk],
            );
        } else {
            let max = hist.iter().copied().fold(25.0_f64, f64::max);
            frame.render_widget(
                BrailleGraph::new(*pal)
                    .bounds(0.0, max)
                    .cross_grid(deck)
                    .y_labels(YAxisLabels::percent(max))
                    .add_series(&hist, pal.accent, !deck, false),
                chunks[next_chunk],
            );
        }
        next_chunk += 1;
    }

    if show_exe && next_chunk < chunks.len() {
        let path_str = proc
            .exe_path
            .as_deref()
            .map(|p| middle_truncate(p, inner.width as usize))
            .unwrap_or_else(|| "-".into());
        let footer = vec![
            Line::from(Span::styled(path_str, Style::default().fg(pal.dim.to_color()))),
            Line::from(Span::styled(
                if proc.mem_primary.is_some() {
                    "[K] Kill   [r] mem col   [z] zoom"
                } else {
                    "Restricted process (sudo for footprint)"
                },
                Style::default().fg(pal.danger.to_color()),
            )),
        ];
        frame.render_widget(Paragraph::new(footer), chunks[next_chunk]);
    }
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App, pal: &ThemePalette) {
    let line = match &app.input_mode {
        InputMode::Filter => Line::from(vec![
            Span::styled(
                " FILTER ",
                Style::default()
                    .fg(pal.bg_rgb.to_color())
                    .bg(pal.warn.to_color())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(" /{}", app.filter)),
            Span::styled("_", Style::default().fg(pal.warn.to_color())),
            Span::styled(
                "   [Enter] apply  [Esc] clear",
                Style::default().fg(pal.dim.to_color()),
            ),
        ]),
        InputMode::ConfirmKill { pid, name } => Line::from(vec![
            Span::styled(
                " KILL ",
                Style::default()
                    .fg(pal.bg_rgb.to_color())
                    .bg(pal.danger.to_color())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" PID {pid} ({name})?  "),
                Style::default()
                    .fg(pal.text.to_color())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("[y] ", Style::default().fg(pal.warn.to_color())),
            Span::raw("SIGTERM  "),
            Span::styled("[9] ", Style::default().fg(pal.danger.to_color())),
            Span::raw("SIGKILL  "),
            Span::styled("[Esc] ", Style::default().fg(pal.accent.to_color())),
            Span::raw("cancel"),
        ]),
        InputMode::Normal => {
            if let Some(status) = app.active_status() {
                Line::from(vec![
                    Span::styled(
                        " INFO ",
                        Style::default()
                            .fg(pal.bg_rgb.to_color())
                            .bg(pal.accent.to_color())
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" {status}"), Style::default().fg(pal.text.to_color())),
                ])
            } else {
                let mut left_spans = Vec::new();
                let presets = [
                    (ViewPreset::All, "1 All"),
                    (ViewPreset::Cpu, "2 CPU"),
                    (ViewPreset::Memory, "3 Mem"),
                    (ViewPreset::IoNet, "4 I/O"),
                    (ViewPreset::Processes, "5 Proc"),
                ];
                for (vp, lbl) in presets {
                    let active = app.view == vp;
                    let style = if active {
                        Style::default()
                            .fg(pal.bg_rgb.to_color())
                            .bg(pal.accent.to_color())
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(pal.accent.to_color())
                    };
                    left_spans.push(Span::styled(format!(" {lbl} "), style));
                }
                if area.width >= 96 {
                    let zoom_lbl = if app.view == ViewPreset::All {
                        " z Zoom "
                    } else {
                        " z Back "
                    };
                    left_spans.push(Span::styled(
                        zoom_lbl,
                        Style::default().fg(pal.mem_app.to_color()),
                    ));
                }

                let keys = if area.width >= 118 {
                    "l layout  t theme  / filter  m/c/p sort  r mem  space pause  K kill  q quit"
                } else {
                    "l lay t thm / flt m/c/p r mem q quit"
                };
                let right = Line::from(Span::styled(keys, Style::default().fg(pal.dim.to_color())));
                let split = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Min(20), Constraint::Length(right.width() as u16 + 1)])
                    .split(area);
                frame.render_widget(Paragraph::new(Line::from(left_spans)), split[0]);
                frame.render_widget(Paragraph::new(right).alignment(Alignment::Right), split[1]);
                return;
            }
        }
    };

    frame.render_widget(Paragraph::new(line), area);
}

fn panel_block(
    title: Line<'static>,
    right_title: String,
    accent: Rgb,
    layout: LayoutPreset,
    pal: &ThemePalette,
) -> Block<'static> {
    let border_type = if layout == LayoutPreset::Deck {
        BorderType::Plain
    } else {
        BorderType::Rounded
    };
    let mut b = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(border_type)
        .border_style(Style::default().fg(pal.border_for(accent)));
    if !right_title.is_empty() {
        b = b.title(
            Line::from(Span::styled(
                right_title,
                Style::default().fg(pal.text.to_color()),
            ))
            .alignment(Alignment::Right),
        );
    }
    b
}

fn proc_cpu_style(pct: f64, pal: &ThemePalette) -> Style {
    if pct >= 80.0 {
        Style::default()
            .fg(pal.danger.to_color())
            .add_modifier(Modifier::BOLD)
    } else if pct >= 25.0 {
        Style::default().fg(pal.warn.to_color())
    } else if pct >= 1.0 {
        Style::default().fg(pal.accent.to_color())
    } else {
        Style::default().fg(pal.dim.to_color())
    }
}

fn proc_mem_style(bytes: Option<u64>, pal: &ThemePalette) -> Style {
    match bytes {
        Some(b) if b >= 1024 * 1024 * 1024 => Style::default()
            .fg(pal.mem_app.to_color())
            .add_modifier(Modifier::BOLD),
        Some(b) if b >= 256 * 1024 * 1024 => Style::default().fg(pal.mem_app.to_color()),
        Some(_) => Style::default().fg(pal.text.to_color()),
        None => Style::default().fg(pal.dim.to_color()),
    }
}

fn state_style(state: &str, pal: &ThemePalette) -> Style {
    match state {
        "RUN" => Style::default().fg(pal.accent.to_color()),
        "ZMB" | "STP" => Style::default().fg(pal.danger.to_color()),
        _ => Style::default().fg(pal.dim.to_color()),
    }
}

fn push_padded<'a>(dst: &mut Vec<Span<'a>>, seg: Vec<Span<'a>>, width: usize) {
    let used: usize = seg.iter().map(|s| s.width()).sum();
    dst.extend(seg);
    let pad = width.saturating_sub(used).max(2);
    dst.push(Span::raw(" ".repeat(pad)));
}

fn two_col_line<'a>(mut left: Vec<Span<'a>>, right: Vec<Span<'a>>, left_w: usize) -> Line<'a> {
    let used: usize = left.iter().map(|s| s.width()).sum();
    let pad = left_w.saturating_sub(used).max(2);
    left.push(Span::raw(" ".repeat(pad)));
    left.extend(right);
    Line::from(left)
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

fn middle_truncate(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars || max_chars < 5 {
        return truncate(s, max_chars);
    }
    let head = (max_chars - 1) / 3;
    let tail = max_chars - 1 - head;
    let prefix: String = s.chars().take(head).collect();
    let suffix: String = s.chars().skip(count - tail).collect();
    format!("{prefix}…{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CoreTier, CpuSnapshot, IoSnapshot, MemoryLabels, MemoryPressure};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample_app(layout: LayoutPreset, theme: ThemePreset) -> App {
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
                cores: (0..12)
                    .map(|id| CoreUsage {
                        id,
                        tag: 'C',
                        pct: ((id as f64 + 1.0) * 7.0).min(95.0),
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
                    headroom_pct: 65.0,
                    detail: "65% free".into(),
                },
                labels: MemoryLabels::default(),
            },
            io: IoSnapshot {
                disk_read_bps: 12_500_000.0,
                disk_write_bps: 4_200_000.0,
                net_rx_bps: 1_500_000.0,
                net_tx_bps: 250_000.0,
                net_rx_delta_bytes: 1_500_000,
                net_tx_delta_bytes: 250_000,
                net_iface: "en0".into(),
                net_ip: "192.168.1.42".into(),
                mounts: vec![StorageMount {
                    mount_point: "/".into(),
                    fs_type: "APFS".into(),
                    total_bytes: 926 * 1024 * 1024 * 1024,
                    used_bytes: 412 * 1024 * 1024 * 1024,
                }],
            },
            processes: vec![
                ProcessInfo {
                    pid: 101,
                    start_key: 1,
                    user: "alice".into(),
                    name: "rust-analyzer".into(),
                    exe_path: Some("/usr/local/bin/rust-analyzer".into()),
                    cpu_pct: 18.4,
                    mem_primary: Some(900 * 1024 * 1024),
                    mem_secondary: Some(1100 * 1024 * 1024),
                    threads: Some(12),
                    state: "RUN",
                },
                ProcessInfo {
                    pid: 202,
                    start_key: 2,
                    user: "root".into(),
                    name: "WindowServer".into(),
                    exe_path: None,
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
        let cfg = Config {
            layout,
            theme,
            ..Config::default()
        };
        App::new(info, snapshot, cfg)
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
    fn renders_all_layouts_themes_presets_and_sizes() {
        for (layout, theme) in [
            (LayoutPreset::Classic, ThemePreset::Obsidian),
            (LayoutPreset::Deck, ThemePreset::Slate),
            (LayoutPreset::Cockpit, ThemePreset::Phosphor),
            (LayoutPreset::Classic, ThemePreset::Terminal),
        ] {
            let mut app = sample_app(layout, theme);
            let wide = render_to_string(&mut app, 140, 40);
            assert!(wide.contains("rawtop"));
            assert!(wide.contains("16.00 GiB / 24.00 GiB"));
            assert!(wide.contains("NORMAL · 65% free"));
            assert!(wide.contains("en0"));
            assert!(wide.contains("rust-analyzer"));
            if layout == LayoutPreset::Cockpit {
                assert!(wide.contains("Selected process"));
                assert!(wide.contains("rust-analyzer"));
            }

            let compact = render_to_string(&mut app, 80, 24);
            assert!(compact.contains("16.00G/24.00G"));
            assert!(compact.contains("rust-analyzer"));
        }

        // Verify all 5 presets and 1-5 digit mapping render cleanly.
        assert_eq!(ViewPreset::from_digit('1'), Some(ViewPreset::All));
        assert_eq!(ViewPreset::from_digit('2'), Some(ViewPreset::Cpu));
        assert_eq!(ViewPreset::from_digit('5'), Some(ViewPreset::Processes));
        assert_eq!(ViewPreset::from_digit('0'), None);
        let mut app = sample_app(LayoutPreset::Deck, ThemePreset::Slate);
        for preset in [
            ViewPreset::Cpu,
            ViewPreset::Memory,
            ViewPreset::IoNet,
            ViewPreset::Processes,
        ] {
            app.set_view(preset);
            let out = render_to_string(&mut app, 120, 32);
            assert!(out.contains("rawtop"));
            assert!(out.contains("1 All"));
            assert!(out.contains("5 Proc"));
        }

        let tiny = render_to_string(&mut app, 35, 10);
        assert!(tiny.contains("terminal too small"));
    }

    #[test]
    fn filters_sorts_and_cycles_layouts_and_themes() {
        let mut app = sample_app(LayoutPreset::Classic, ThemePreset::Obsidian);
        assert_eq!(app.cycle_layout(), LayoutPreset::Deck);
        assert_eq!(app.cycle_layout(), LayoutPreset::Cockpit);
        assert_eq!(app.cycle_theme(), ThemePreset::Slate);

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
