mod collect;
mod model;
mod ui;

use std::io;
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::collect::{Collector, PlatformCollector};
use crate::model::{
    SortField, format_bytes, format_bytes_compact, format_rate, format_uptime,
};
use crate::ui::{App, InputMode};

struct CliArgs {
    once: bool,
    interval: Duration,
}

fn parse_args() -> Result<Option<CliArgs>, String> {
    let mut once = false;
    let mut interval_ms: u64 = 1000;
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-1" | "--once" => once = true,
            "-i" | "--interval" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "missing value for --interval (milliseconds)".to_owned())?;
                interval_ms = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid interval '{raw}': expected milliseconds"))?;
                if !(200..=10_000).contains(&interval_ms) {
                    return Err("interval must be between 200 and 10000 ms".to_owned());
                }
            }
            "-h" | "--help" => {
                print_help();
                return Ok(None);
            }
            other => return Err(format!("unknown argument '{other}' (try --help)")),
        }
    }

    Ok(Some(CliArgs {
        once,
        interval: Duration::from_millis(interval_ms),
    }))
}

fn print_help() {
    println!(
        "rawtop - precision system resource monitor for macOS and Linux\n\
         \n\
         USAGE:\n\
         \x20   rawtop [OPTIONS]\n\
         \n\
         OPTIONS:\n\
         \x20   -1, --once             Print one precision snapshot and exit\n\
         \x20   -i, --interval <MS>    Refresh interval in ms (200..10000, default 1000)\n\
         \x20   -h, --help             Show this help"
    );
}

fn main() {
    let cli = match parse_args() {
        Ok(Some(c)) => c,
        Ok(None) => return,
        Err(err) => {
            eprintln!("rawtop: {err}");
            std::process::exit(2);
        }
    };

    let mut collector = PlatformCollector::new();

    if cli.once {
        // Short baseline window so CPU%, per-process CPU%, and I/O rates are real deltas.
        thread::sleep(Duration::from_millis(250));
        let snap = collector.collect();
        print_once(collector.system_info(), &snap);
        return;
    }

    if let Err(err) = run_tui(collector, cli.interval) {
        eprintln!("rawtop: {err}");
        std::process::exit(1);
    }
}

fn print_once(info: &model::SystemInfo, snap: &model::Snapshot) {
    let tier = info.tier_summary();
    println!(
        "rawtop | {} | {} | {} ({}c {}) | up {} | load {:.2} {:.2} {:.2}",
        info.hostname,
        info.os_label,
        info.cpu_brand,
        snap.cpu.cores.len(),
        tier,
        format_uptime(snap.uptime_secs),
        snap.load_avg[0],
        snap.load_avg[1],
        snap.load_avg[2],
    );
    println!(
        "CPU:    {:5.1}%  (usr {:.1}% · sys {:.1}% · idle {:.1}%)",
        snap.cpu.total_pct, snap.cpu.user_pct, snap.cpu.sys_pct, snap.cpu.idle_pct
    );

    let m = &snap.memory;
    let ratio = m
        .compression_ratio()
        .map(|r| format!(" ({r:.1}x)"))
        .unwrap_or_default();
    println!(
        "Memory: {} / {} ({:.1}%)  [{} · {}]",
        format_bytes(m.used),
        format_bytes(m.total),
        m.used_pct(),
        m.pressure.level.label(),
        m.pressure.detail,
    );
    println!(
        "        {} {} · {} {} · {} {}{} · {} {} · Free {} · Swap {}/{}",
        m.labels.app,
        format_bytes(m.app),
        m.labels.wired,
        format_bytes(m.wired),
        m.labels.compressed,
        format_bytes(m.compressed),
        ratio,
        m.labels.cached,
        format_bytes(m.cached),
        format_bytes(m.free),
        format_bytes_compact(m.swap_used),
        format_bytes_compact(m.swap_total),
    );
    println!(
        "I/O:    Disk R {} / W {}   Net ↓ {} / ↑ {}",
        format_rate(snap.io.disk_read_bps),
        format_rate(snap.io.disk_write_bps),
        format_rate(snap.io.net_rx_bps),
        format_rate(snap.io.net_tx_bps),
    );

    let mut procs = snap.processes.clone();
    procs.sort_by_key(|a| std::cmp::Reverse(a.mem_primary));
    println!(
        "\nTop 10 processes by {} (total {}, running {}, restricted {}):",
        info.primary_mem_label, snap.total_procs, snap.running_procs, snap.restricted_procs
    );
    println!(
        "{:>7} {:<14} {:>6} {:>10} {:>10} {:>4} {:<3} COMMAND",
        "PID",
        "USER",
        "CPU%",
        info.primary_mem_label.to_uppercase(),
        info.secondary_mem_label.to_uppercase(),
        "THR",
        "ST"
    );
    for p in procs.iter().take(10) {
        let m1 = p
            .mem_primary
            .map(format_bytes_compact)
            .unwrap_or_else(|| "-".into());
        let m2 = p
            .mem_secondary
            .map(format_bytes_compact)
            .unwrap_or_else(|| "-".into());
        let thr = p
            .threads
            .map(|t| t.to_string())
            .unwrap_or_else(|| "-".into());
        println!(
            "{:>7} {:<14} {:>5.1}% {:>10} {:>10} {:>4} {:<3} {}",
            p.pid,
            p.user.chars().take(14).collect::<String>(),
            p.cpu_pct,
            m1,
            m2,
            thr,
            p.state,
            p.name
        );
    }
}

fn run_tui(mut collector: PlatformCollector, interval: Duration) -> io::Result<()> {
    let mut terminal = ratatui::init();
    let res = tui_loop(&mut terminal, &mut collector, interval);
    ratatui::restore();
    res
}

fn tui_loop(
    terminal: &mut ratatui::DefaultTerminal,
    collector: &mut PlatformCollector,
    interval: Duration,
) -> io::Result<()> {
    // Brief warmup so the very first rendered frame has non-zero CPU/IO readings.
    thread::sleep(Duration::from_millis(120));
    let initial = collector.collect();
    let mut app = App::new(collector.system_info().clone(), initial, interval);
    let mut last_tick = Instant::now();

    loop {
        terminal.draw(|frame| ui::render(frame, &mut app))?;

        let timeout = if app.paused {
            Duration::from_millis(100)
        } else {
            app.interval
                .saturating_sub(last_tick.elapsed())
                .min(Duration::from_millis(100))
        };

        if event::poll(timeout)?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
            && handle_key(&mut app, key)
        {
            return Ok(());
        }

        if !app.paused && last_tick.elapsed() >= app.interval {
            let snap = collector.collect();
            app.update_snapshot(snap);
            last_tick = Instant::now();
        }
    }
}

/// Returns true when the app should exit.
fn handle_key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return true;
    }

    match app.input_mode.clone() {
        InputMode::Filter => {
            match key.code {
                KeyCode::Enter => {
                    app.input_mode = InputMode::Normal;
                    app.select_first();
                }
                KeyCode::Esc => {
                    app.filter.clear();
                    app.input_mode = InputMode::Normal;
                    app.select_first();
                }
                KeyCode::Backspace => {
                    app.filter.pop();
                    app.select_first();
                }
                KeyCode::Char(c) => {
                    app.filter.push(c);
                    app.select_first();
                }
                _ => {}
            }
            false
        }
        InputMode::ConfirmKill { pid, name } => {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    send_signal(app, pid, &name, libc::SIGTERM, "SIGTERM");
                    app.input_mode = InputMode::Normal;
                }
                KeyCode::Char('9') => {
                    send_signal(app, pid, &name, libc::SIGKILL, "SIGKILL");
                    app.input_mode = InputMode::Normal;
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    app.input_mode = InputMode::Normal;
                }
                _ => {}
            }
            false
        }
        InputMode::Normal => match key.code {
            KeyCode::Char('q') => true,
            KeyCode::Esc => {
                if !app.filter.is_empty() {
                    app.filter.clear();
                    app.select_first();
                }
                false
            }
            KeyCode::Char('/') => {
                app.input_mode = InputMode::Filter;
                false
            }
            KeyCode::Char('m') => {
                app.set_sort(SortField::Mem);
                false
            }
            KeyCode::Char('c') => {
                app.set_sort(SortField::Cpu);
                false
            }
            KeyCode::Char('p') => {
                app.set_sort(SortField::Pid);
                false
            }
            KeyCode::Char('r') => {
                app.mem_mode = app.mem_mode.toggle();
                app.set_status(format!("Memory column: {}", app.active_mem_label()));
                false
            }
            KeyCode::Char(' ') => {
                app.paused = !app.paused;
                false
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                app.adjust_interval(-200);
                false
            }
            KeyCode::Char('-') => {
                app.adjust_interval(200);
                false
            }
            KeyCode::Char('K') => {
                if let Some(p) = app.selected_process() {
                    app.input_mode = InputMode::ConfirmKill {
                        pid: p.pid,
                        name: p.name.clone(),
                    };
                }
                false
            }
            KeyCode::Down | KeyCode::Char('j') => {
                app.move_selection(1);
                false
            }
            KeyCode::Up | KeyCode::Char('k') => {
                app.move_selection(-1);
                false
            }
            KeyCode::PageDown => {
                app.move_selection(15);
                false
            }
            KeyCode::PageUp => {
                app.move_selection(-15);
                false
            }
            KeyCode::Home | KeyCode::Char('g') => {
                app.select_first();
                false
            }
            KeyCode::End | KeyCode::Char('G') => {
                app.select_last();
                false
            }
            _ => false,
        },
    }
}

fn send_signal(app: &mut App, pid: i32, name: &str, sig: libc::c_int, sig_name: &str) {
    if pid <= 1 {
        app.set_status(format!("Refused to signal system PID {pid}"));
        return;
    }
    // SAFETY: Standard POSIX kill with validated PID > 1.
    let rc = unsafe { libc::kill(pid, sig) };
    if rc == 0 {
        app.set_status(format!("Sent {sig_name} to PID {pid} ({name})"));
    } else {
        let err = io::Error::last_os_error();
        app.set_status(format!("Failed to signal PID {pid}: {err}"));
    }
}
