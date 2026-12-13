use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use crate::config::{Rgb, ThemePalette};

// Unicode Braille dot bits: col 0 rows 0..3 = [0x01, 0x02, 0x04, 0x40], col 1 rows 0..3 = [0x08, 0x10, 0x20, 0x80].
const BRAILLE_DOTS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
const FRAC_BLOCKS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];

#[derive(Clone, Copy)]
pub struct BrailleSeries<'a> {
    pub data: &'a [f64],
    pub color: Rgb,
    pub fill: bool,
    pub cpu_gradient: bool,
}

#[derive(Clone, Default)]
pub struct YAxisLabels {
    pub top: Option<String>,
    pub mid: Option<String>,
    pub bottom: Option<String>,
}

pub const Y_AXIS_GUTTER: u16 = 6; // 5-char label + left gap or right tick

impl YAxisLabels {
    fn at_row(&self, row: usize, height: usize) -> Option<&str> {
        if height == 1 {
            self.top.as_deref().or(self.bottom.as_deref())
        } else if row == 0 {
            self.top.as_deref()
        } else if height >= 5 && row == height / 2 {
            self.mid.as_deref()
        } else if row == height - 1 {
            self.bottom.as_deref()
        } else {
            None
        }
    }

    pub fn bytes(total_bytes: u64) -> Self {
        Self {
            top: Some(format_axis_bytes(total_bytes)),
            mid: Some(format_axis_bytes(total_bytes / 2)),
            bottom: Some("0".into()),
        }
    }

    pub fn percent(max_pct: f64) -> Self {
        let max_pct = max_pct.max(1.0);
        Self {
            top: Some(format!("{max_pct:.0}%")),
            mid: Some(format!("{:.0}%", max_pct * 0.5)),
            bottom: Some("0%".into()),
        }
    }

    pub fn rate(max_bps: f64) -> Self {
        Self {
            top: Some(format_axis_rate(max_bps)),
            mid: Some(format_axis_rate(max_bps * 0.5)),
            bottom: Some("0".into()),
        }
    }

    pub fn rate_mirrored_bottom(max_bps: f64) -> Self {
        Self {
            top: None,
            mid: Some(format_axis_rate(max_bps * 0.5)),
            bottom: Some(format_axis_rate(max_bps)),
        }
    }
}

fn format_axis_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0".into();
    }
    let unit = (bytes.ilog2() / 10) as usize;
    let suffix = ['B', 'K', 'M', 'G', 'T', 'P', 'E'][unit];
    let value = bytes as f64 / (1u64 << (unit * 10)) as f64;
    if value >= 100.0 || (value - value.round()).abs() < 0.05 {
        format!("{value:.0}{suffix}")
    } else {
        format!("{value:.1}{suffix}")
    }
}

pub fn format_axis_rate(bps: f64) -> String {
    let b = bps.max(0.0);
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    if b >= GIB {
        let v = b / GIB;
        if v >= 10.0 {
            format!("{v:.0}G")
        } else {
            format!("{v:.1}G")
        }
    } else if b >= MIB {
        let v = b / MIB;
        if v >= 10.0 {
            format!("{v:.0}M")
        } else {
            format!("{v:.1}M")
        }
    } else if b >= KIB {
        format!("{:.0}K", b / KIB)
    } else if b >= 1.0 {
        format!("{b:.0}B")
    } else {
        "0".into()
    }
}

/// High-resolution 2x4 sub-pixel Unicode Braille chart widget.
/// Renders right-aligned samples (newest sample flush against the right edge),
/// optional Y-axis reference labels, filled area or crisp line traces, vertical
/// RGB gradients, mirrored top-down orientation (for upload waves), and subtle
/// vertical/dotted grid guides.
pub struct BrailleGraph<'a> {
    pub series: Vec<BrailleSeries<'a>>,
    pub min: f64,
    pub max: f64,
    pub flip: bool,
    pub grid: bool,
    pub cross_grid: bool,
    pub y_labels: Option<YAxisLabels>,
    pub y_right_labels: Option<YAxisLabels>,
    pub palette: ThemePalette,
}

impl<'a> BrailleGraph<'a> {
    pub fn new(palette: ThemePalette) -> Self {
        Self {
            series: Vec::new(),
            min: 0.0,
            max: 100.0,
            flip: false,
            grid: true,
            cross_grid: false,
            y_labels: None,
            y_right_labels: None,
            palette,
        }
    }

    pub fn bounds(mut self, min: f64, max: f64) -> Self {
        self.min = min;
        self.max = if max > min { max } else { min + 1.0 };
        self
    }

    pub fn flip(mut self, flip: bool) -> Self {
        self.flip = flip;
        self
    }

    pub fn cross_grid(mut self, cross: bool) -> Self {
        self.cross_grid = cross;
        self
    }

    pub fn y_labels(mut self, labels: YAxisLabels) -> Self {
        self.y_labels = Some(labels);
        self
    }

    pub fn y_right_labels(mut self, labels: YAxisLabels) -> Self {
        self.y_right_labels = Some(labels);
        self
    }

    pub fn add_series(
        mut self,
        data: &'a [f64],
        color: Rgb,
        fill: bool,
        cpu_gradient: bool,
    ) -> Self {
        self.series.push(BrailleSeries {
            data,
            color,
            fill,
            cpu_gradient,
        });
        self
    }
}

impl Widget for BrailleGraph<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }

        let left = self.y_labels.as_ref().filter(|_| area.width >= 20);
        let min_width = if left.is_some() { 28 } else { 20 };
        let right = self
            .y_right_labels
            .as_ref()
            .filter(|_| area.width >= min_width);
        let mut plot_area = area;
        if left.is_some() {
            plot_area.x += Y_AXIS_GUTTER;
            plot_area.width -= Y_AXIS_GUTTER;
        }
        if right.is_some() {
            plot_area.width -= Y_AXIS_GUTTER;
        }

        let w = plot_area.width as usize;
        let h = plot_area.height as usize;
        let step = (w / 8).max(4);
        let grid_style = Style::default().fg(self.palette.grid());
        let label_style = Style::default().fg(self.palette.dim.to_color());
        for r in 0..h {
            let y = area.y + r as u16;
            let left_label = left.and_then(|labels| labels.at_row(r, h));
            if let Some(text) = left_label {
                buf.set_stringn(area.x, y, format!("{text:>5}"), 5, label_style);
            }
            if let Some(text) = right.and_then(|labels| labels.at_row(r, h)) {
                // Keep the newest sample visible by placing the tick outside the plot.
                let x = plot_area.right();
                buf[(x, y)].set_symbol("├").set_style(grid_style);
                buf.set_stringn(x + 1, y, text, 5, label_style);
            }
            if self.grid {
                for q in (0..w).step_by(step) {
                    let sym = if q == 0 && left_label.is_some() {
                        "┤"
                    } else if self.cross_grid && r % 3 == 0 {
                        "┼"
                    } else {
                        "┊"
                    };
                    buf[(plot_area.x + q as u16, y)]
                        .set_symbol(sym)
                        .set_style(grid_style);
                }
            }
        }

        let sub_w = w * 2;
        let sub_h = h * 4;
        let range = (self.max - self.min).max(1e-6);

        for series in &self.series {
            if series.data.is_empty() {
                continue;
            }
            let mut bits = vec![0u8; w * h];
            let count = series.data.len().min(sub_w);
            let start_u = sub_w - count;
            let data_slice = &series.data[series.data.len() - count..];

            let mut prev_z: Option<usize> = None;
            for (idx, &val) in data_slice.iter().enumerate() {
                let u = start_u + idx;
                let norm = ((val - self.min) / range).clamp(0.0, 1.0);
                let z = (norm * (sub_h - 1) as f64).round() as usize;
                let lo = if series.fill {
                    0
                } else {
                    prev_z.map_or(z, |p| p.min(z))
                };
                let hi = prev_z.map_or(z, |p| p.max(z));
                for j in lo..=hi {
                    let row_px = if self.flip { j } else { sub_h - 1 - j };
                    let cell_r = row_px / 4;
                    let cell_q = u / 2;
                    bits[cell_r * w + cell_q] |= BRAILLE_DOTS[u % 2][row_px % 4];
                }
                prev_z = Some(z);
            }

            for r in 0..h {
                let power = if self.flip {
                    (r as f32 + 0.5) / h as f32
                } else {
                    (h as f32 - r as f32 - 0.5) / h as f32
                };
                let tone = if series.cpu_gradient && power > 0.55 {
                    if power > 0.82 {
                        self.palette.danger
                    } else {
                        self.palette.warn
                    }
                } else if series.fill {
                    self.palette.bg_rgb.mix(series.color, 0.38 + power * 0.62)
                } else {
                    self.palette.bg_rgb.mix(series.color, 0.72 + power * 0.28)
                };
                let style = Style::default().fg(tone.to_color());
                for q in 0..w {
                    let mask = bits[r * w + q];
                    if mask != 0 {
                        let ch = char::from_u32(0x2800 + mask as u32).unwrap_or('⣿');
                        let mut tmp = [0u8; 4];
                        let s = ch.encode_utf8(&mut tmp);
                        buf[(plot_area.x + q as u16, plot_area.y + r as u16)]
                            .set_symbol(s)
                            .set_style(style);
                    }
                }
            }
        }
    }
}

/// Builds a smooth 1/8-cell fractional horizontal bar of exact character width `width`.
pub fn fractional_bar_spans(
    ratio: f64,
    width: usize,
    fill_color: Rgb,
    palette: &ThemePalette,
) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let clamped = ratio.clamp(0.0, 1.0);
    let exact = clamped * width as f64;
    let full = (exact.floor() as usize).min(width);
    let frac_idx = (((exact - full as f64) * 8.0).floor() as usize).min(7);
    let has_partial = full < width && frac_idx > 0;
    let empty = width.saturating_sub(full + usize::from(has_partial));

    let mut spans = Vec::with_capacity(3);
    if full > 0 {
        spans.push(Span::styled(
            "█".repeat(full),
            Style::default().fg(fill_color.to_color()),
        ));
    }
    if has_partial {
        spans.push(Span::styled(
            FRAC_BLOCKS[frac_idx].to_string(),
            Style::default().fg(fill_color.to_color()),
        ));
    }
    if empty > 0 {
        spans.push(Span::styled(
            "░".repeat(empty),
            Style::default().fg(palette.track()),
        ));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ColorOverrides, ThemePreset};

    #[test]
    fn renders_braille_dots_right_aligned_and_mirrored() {
        let pal =
            ThemePalette::for_preset(ThemePreset::Obsidian, false, &ColorOverrides::default());
        let area = Rect::new(0, 0, 10, 4);
        let mut buf = Buffer::empty(area);

        BrailleGraph::new(pal)
            .bounds(0.0, 100.0)
            .add_series(&[25.0, 50.0, 75.0, 100.0], pal.accent, true, true)
            .render(area, &mut buf);

        // Rightmost column must contain Braille glyphs (U+2800..=U+28FF).
        let bottom_right = buf[(9, 3)].symbol().chars().next().unwrap();
        assert!(('\u{2800}'..='\u{28FF}').contains(&bottom_right));

        // Mirrored (upload) wave populates top-right cell.
        let mut flipped = Buffer::empty(area);
        BrailleGraph::new(pal)
            .bounds(0.0, 100.0)
            .flip(true)
            .add_series(&[80.0, 90.0], pal.warn, true, false)
            .render(area, &mut flipped);
        let top_right = flipped[(9, 0)].symbol().chars().next().unwrap();
        assert!(('\u{2800}'..='\u{28FF}').contains(&top_right));
    }

    #[test]
    fn renders_y_axis_labels_when_wide_enough() {
        let pal =
            ThemePalette::for_preset(ThemePreset::Obsidian, false, &ColorOverrides::default());
        let area = Rect::new(0, 0, 26, 5);
        let mut buf = Buffer::empty(area);

        BrailleGraph::new(pal)
            .bounds(0.0, 100.0)
            .y_labels(YAxisLabels::percent(100.0))
            .add_series(&[10.0, 50.0, 90.0], pal.accent, true, false)
            .render(area, &mut buf);

        let row_str = |y: u16| -> String { (0..6).map(|x| buf[(x, y)].symbol()).collect() };
        assert!(row_str(0).contains("100%"));
        assert!(row_str(2).contains("50%"));
        assert!(row_str(4).contains("0%"));

        assert_eq!(format_axis_rate(0.0), "0");
        assert_eq!(format_axis_rate(16.0 * 1024.0), "16K");
        assert_eq!(format_axis_rate(2.5 * 1024.0 * 1024.0), "2.5M");
        assert_eq!(format_axis_rate(25.0 * 1024.0 * 1024.0), "25M");
    }

    #[test]
    fn byte_labels_fit_five_cells() {
        let labels = YAxisLabels::bytes(1536 << 30);
        assert_eq!(labels.top.as_deref(), Some("1.5T"));
        assert_eq!(labels.mid.as_deref(), Some("768G"));
        assert_eq!(format_axis_bytes(512 << 20), "512M");
        assert_eq!(format_axis_bytes((24 << 30) - 1), "24G");
        assert_eq!(format_axis_bytes(0), "0");
        for bit in 1..=64 {
            assert!(format_axis_bytes(u64::MAX >> (64 - bit)).len() <= 5);
        }
    }

    #[test]
    fn right_ticks_follow_labels_and_leave_newest_sample_visible() {
        let pal =
            ThemePalette::for_preset(ThemePreset::Obsidian, false, &ColorOverrides::default());
        let area = Rect::new(0, 0, 28, 5);
        let mut buf = Buffer::empty(area);
        BrailleGraph::new(pal)
            .y_labels(YAxisLabels::percent(100.0))
            .y_right_labels(YAxisLabels::bytes(24 << 30))
            .add_series(&[100.0], pal.accent, true, false)
            .render(area, &mut buf);

        let edge = |y| -> String { (21..28).map(|x| buf[(x, y)].symbol()).collect() };
        assert_eq!(edge(0), "⢸├24G  ");
        assert_eq!(edge(1), "⢸      ");
        assert_eq!(edge(2), "⢸├12G  ");
        assert_eq!(edge(3), "⢸      ");
        assert_eq!(edge(4), "⢸├0    ");
    }

    #[test]
    fn narrow_chart_keeps_only_left_axis() {
        let pal =
            ThemePalette::for_preset(ThemePreset::Obsidian, false, &ColorOverrides::default());
        let area = Rect::new(0, 0, 27, 2);
        let mut buf = Buffer::empty(area);
        BrailleGraph::new(pal)
            .y_labels(YAxisLabels::percent(100.0))
            .y_right_labels(YAxisLabels::bytes(24 << 30))
            .add_series(&[100.0], pal.accent, true, false)
            .render(area, &mut buf);

        assert_eq!(buf[(6, 0)].symbol(), "┤");
        assert_eq!(buf[(26, 0)].symbol(), "⢸");
        assert!(!buf.content().iter().any(|cell| cell.symbol() == "├"));
    }

    #[test]
    fn fractional_bar_always_matches_exact_width() {
        let pal = ThemePalette::for_preset(ThemePreset::Slate, false, &ColorOverrides::default());
        for ratio in [0.0, 0.05, 0.37, 0.5, 0.99, 1.0, 1.5] {
            let spans = fractional_bar_spans(ratio, 12, pal.accent, &pal);
            let total_chars: usize = spans.iter().map(|s| s.content.chars().count()).sum();
            assert_eq!(
                total_chars, 12,
                "ratio {ratio} produced width {total_chars}"
            );
        }
    }
}
