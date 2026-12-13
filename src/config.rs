use std::fs;
use std::path::{Path, PathBuf};

use ratatui::style::Color;

use crate::model::{MemDisplayMode, SortField};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayoutPreset {
    #[default]
    Classic,
    Deck,
    Cockpit,
}

impl LayoutPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Deck => "deck",
            Self::Cockpit => "cockpit",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Classic => "btop Classic",
            Self::Deck => "Oscilloscope Deck",
            Self::Cockpit => "Pro Split-Cockpit",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "classic" | "btop" | "1" => Some(Self::Classic),
            "deck" | "oscilloscope" | "2" => Some(Self::Deck),
            "cockpit" | "split" | "3" => Some(Self::Cockpit),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Classic => Self::Deck,
            Self::Deck => Self::Cockpit,
            Self::Cockpit => Self::Classic,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreset {
    #[default]
    Obsidian,
    Slate,
    Phosphor,
    Terminal,
}

impl ThemePreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Obsidian => "obsidian",
            Self::Slate => "slate",
            Self::Phosphor => "phosphor",
            Self::Terminal => "terminal",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "obsidian" | "classic" | "1" => Some(Self::Obsidian),
            "slate" | "deck" | "2" => Some(Self::Slate),
            "phosphor" | "cockpit" | "3" => Some(Self::Phosphor),
            "terminal" | "transparent" | "4" => Some(Self::Terminal),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Obsidian => Self::Slate,
            Self::Slate => Self::Phosphor,
            Self::Phosphor => Self::Terminal,
            Self::Terminal => Self::Obsidian,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn to_color(self) -> Color {
        Color::Rgb(self.0, self.1, self.2)
    }

    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        let lerp = |a: u8, b: u8| -> u8 { ((a as f32) * (1.0 - t) + (b as f32) * t).round() as u8 };
        Rgb(lerp(self.0, other.0), lerp(self.1, other.1), lerp(self.2, other.2))
    }

    pub fn parse_hex(s: &str) -> Option<Self> {
        let hex = s.trim().strip_prefix('#')?;
        if hex.len() != 6 {
            return None;
        }
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Self(r, g, b))
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub bg_rgb: Rgb,
    pub transparent: bool,
    pub text: Rgb,
    pub dim: Rgb,
    pub accent: Rgb,
    pub warn: Rgb,
    pub danger: Rgb,
    pub mem_app: Rgb,
    pub mem_wired: Rgb,
    pub mem_compressed: Rgb,
    pub mem_cached: Rgb,
    pub gradient_cpu: bool,
}

impl ThemePalette {
    pub fn for_preset(preset: ThemePreset, transparent_override: bool, overrides: &ColorOverrides) -> Self {
        let mut p = match preset {
            ThemePreset::Obsidian => Self {
                bg_rgb: Rgb(9, 14, 16),
                transparent: false,
                text: Rgb(237, 246, 250),
                dim: Rgb(152, 173, 184),
                accent: Rgb(72, 237, 160),
                warn: Rgb(255, 189, 89),
                danger: Rgb(255, 88, 115),
                mem_app: Rgb(92, 224, 255),
                mem_wired: Rgb(241, 138, 221),
                mem_compressed: Rgb(250, 225, 106),
                mem_cached: Rgb(96, 141, 221),
                gradient_cpu: true,
            },
            ThemePreset::Slate => Self {
                bg_rgb: Rgb(16, 26, 41),
                transparent: false,
                text: Rgb(237, 246, 250),
                dim: Rgb(154, 175, 194),
                accent: Rgb(72, 222, 255),
                warn: Rgb(172, 151, 255),
                danger: Rgb(255, 132, 121),
                mem_app: Rgb(117, 242, 199),
                mem_wired: Rgb(178, 152, 255),
                mem_compressed: Rgb(255, 147, 129),
                mem_cached: Rgb(80, 126, 218),
                gradient_cpu: false,
            },
            ThemePreset::Phosphor => Self {
                bg_rgb: Rgb(17, 21, 22),
                transparent: false,
                text: Rgb(237, 246, 250),
                dim: Rgb(152, 172, 176),
                accent: Rgb(90, 224, 203),
                warn: Rgb(255, 195, 124),
                danger: Rgb(255, 131, 157),
                mem_app: Rgb(134, 218, 205),
                mem_wired: Rgb(246, 140, 159),
                mem_compressed: Rgb(255, 195, 124),
                mem_cached: Rgb(104, 143, 154),
                gradient_cpu: false,
            },
            ThemePreset::Terminal => Self {
                bg_rgb: Rgb(18, 20, 22),
                transparent: true,
                text: Rgb(237, 246, 250),
                dim: Rgb(148, 163, 172),
                accent: Rgb(72, 237, 160),
                warn: Rgb(255, 189, 89),
                danger: Rgb(255, 88, 115),
                mem_app: Rgb(92, 224, 255),
                mem_wired: Rgb(241, 138, 221),
                mem_compressed: Rgb(250, 225, 106),
                mem_cached: Rgb(96, 141, 221),
                gradient_cpu: true,
            },
        };
        if transparent_override {
            p.transparent = true;
        }
        if let Some(c) = overrides.bg {
            p.bg_rgb = c;
        }
        if let Some(c) = overrides.accent {
            p.accent = c;
        }
        if let Some(c) = overrides.warn {
            p.warn = c;
        }
        if let Some(c) = overrides.danger {
            p.danger = c;
        }
        if let Some(c) = overrides.mem_app {
            p.mem_app = c;
        }
        if let Some(c) = overrides.mem_wired {
            p.mem_wired = c;
        }
        if let Some(c) = overrides.mem_compressed {
            p.mem_compressed = c;
        }
        if let Some(c) = overrides.mem_cached {
            p.mem_cached = c;
        }
        p
    }

    pub fn bg(&self) -> Color {
        if self.transparent {
            Color::Reset
        } else {
            self.bg_rgb.to_color()
        }
    }

    pub fn border_for(&self, accent: Rgb) -> Color {
        self.bg_rgb.mix(accent, 0.48).to_color()
    }

    pub fn track(&self) -> Color {
        self.bg_rgb.mix(self.dim, 0.35).to_color()
    }

    pub fn grid(&self) -> Color {
        self.bg_rgb.mix(self.dim, 0.22).to_color()
    }

    pub fn select_bg(&self) -> Color {
        self.bg_rgb.mix(self.mem_app, 0.22).to_color()
    }

    pub fn usage_rgb(&self, pct: f64) -> Rgb {
        if pct >= 82.0 {
            self.danger
        } else if pct >= 55.0 {
            self.warn
        } else {
            self.accent
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColorOverrides {
    pub bg: Option<Rgb>,
    pub accent: Option<Rgb>,
    pub warn: Option<Rgb>,
    pub danger: Option<Rgb>,
    pub mem_app: Option<Rgb>,
    pub mem_wired: Option<Rgb>,
    pub mem_compressed: Option<Rgb>,
    pub mem_cached: Option<Rgb>,
}

impl ColorOverrides {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub layout: LayoutPreset,
    pub theme: ThemePreset,
    pub transparent: bool,
    pub interval_ms: u64,
    pub sort: SortField,
    pub mem_mode: MemDisplayMode,
    pub colors: ColorOverrides,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            layout: LayoutPreset::Classic,
            theme: ThemePreset::Obsidian,
            transparent: false,
            interval_ms: 1000,
            sort: SortField::Mem,
            mem_mode: MemDisplayMode::Primary,
            colors: ColorOverrides::default(),
        }
    }
}

impl Config {
    pub fn palette(&self) -> ThemePalette {
        ThemePalette::for_preset(self.theme, self.transparent, &self.colors)
    }

    pub fn default_path() -> Option<PathBuf> {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            return Some(PathBuf::from(xdg).join("rawtop").join("config.toml"));
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/rawtop/config.toml"))
    }

    pub fn load_default() -> (Self, Option<String>) {
        let Some(path) = Self::default_path() else {
            return (Self::default(), None);
        };
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> (Self, Option<String>) {
        let content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return (Self::default(), None);
            }
            Err(err) => {
                return (
                    Self::default(),
                    Some(format!("Config read error: {err}")),
                );
            }
        };
        Self::parse_toml(&content)
    }

    pub fn parse_toml(content: &str) -> (Self, Option<String>) {
        let mut cfg = Self::default();
        let mut section = String::new();
        let mut warning: Option<String> = None;

        for (line_idx, raw_line) in content.lines().enumerate() {
            let line = strip_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_ascii_lowercase();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                warning.get_or_insert_with(|| format!("Ignored config line {}", line_idx + 1));
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = unquote(v.trim());

            match section.as_str() {
                "" => match key.as_str() {
                    "layout" => {
                        if let Some(l) = LayoutPreset::parse(&val) {
                            cfg.layout = l;
                        } else {
                            warning.get_or_insert_with(|| format!("Unknown layout '{val}'"));
                        }
                    }
                    "theme" => {
                        if let Some(t) = ThemePreset::parse(&val) {
                            cfg.theme = t;
                        } else {
                            warning.get_or_insert_with(|| format!("Unknown theme '{val}'"));
                        }
                    }
                    "transparent" => match val.to_ascii_lowercase().as_str() {
                        "true" => cfg.transparent = true,
                        "false" => cfg.transparent = false,
                        _ => {
                            warning
                                .get_or_insert_with(|| format!("Invalid transparent '{val}'"));
                        }
                    },
                    "interval_ms" | "interval" => {
                        if let Ok(ms) = val.parse::<u64>() {
                            cfg.interval_ms = ms.clamp(200, 10_000);
                        } else {
                            warning.get_or_insert_with(|| format!("Invalid interval_ms '{val}'"));
                        }
                    }
                    "sort" => match val.to_ascii_lowercase().as_str() {
                        "mem" => cfg.sort = SortField::Mem,
                        "cpu" => cfg.sort = SortField::Cpu,
                        "pid" => cfg.sort = SortField::Pid,
                        _ => {
                            warning.get_or_insert_with(|| format!("Unknown sort '{val}'"));
                        }
                    },
                    "mem_mode" => match val.to_ascii_lowercase().as_str() {
                        "primary" | "footprint" => cfg.mem_mode = MemDisplayMode::Primary,
                        "secondary" | "rss" | "anon" => cfg.mem_mode = MemDisplayMode::Secondary,
                        _ => {
                            warning.get_or_insert_with(|| format!("Unknown mem_mode '{val}'"));
                        }
                    },
                    _ => {}
                },
                "colors" | "theme.colors" => {
                    let parsed = Rgb::parse_hex(&val);
                    if parsed.is_none() {
                        warning.get_or_insert_with(|| format!("Invalid hex color '{val}' for {key}"));
                        continue;
                    }
                    match key.as_str() {
                        "bg" => cfg.colors.bg = parsed,
                        "accent" => cfg.colors.accent = parsed,
                        "warn" => cfg.colors.warn = parsed,
                        "danger" => cfg.colors.danger = parsed,
                        "mem_app" => cfg.colors.mem_app = parsed,
                        "mem_wired" => cfg.colors.mem_wired = parsed,
                        "mem_compressed" => cfg.colors.mem_compressed = parsed,
                        "mem_cached" => cfg.colors.mem_cached = parsed,
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        (cfg, warning)
    }

    pub fn to_toml(&self) -> String {
        let sort = match self.sort {
            SortField::Mem => "mem",
            SortField::Cpu => "cpu",
            SortField::Pid => "pid",
        };
        let mem_mode = match self.mem_mode {
            MemDisplayMode::Primary => "primary",
            MemDisplayMode::Secondary => "secondary",
        };
        let mut out = format!(
            "# rawtop configuration\n\
             # Layout presets: classic | deck | cockpit\n\
             layout = \"{}\"\n\
             \n\
             # Built-in themes: obsidian | slate | phosphor | terminal\n\
             theme = \"{}\"\n\
             \n\
             # Inherit your terminal background instead of filling theme bg\n\
             transparent = {}\n\
             \n\
             # Refresh rate in milliseconds (200..10000)\n\
             interval_ms = {}\n\
             \n\
             # Default process table sort (mem | cpu | pid) and memory column (primary | secondary)\n\
             sort = \"{sort}\"\n\
             mem_mode = \"{mem_mode}\"\n",
            self.layout.as_str(),
            self.theme.as_str(),
            self.transparent,
            self.interval_ms,
        );

        if !self.colors.is_empty() {
            out.push_str("\n[colors]\n");
            for (k, v) in [
                ("bg", self.colors.bg),
                ("accent", self.colors.accent),
                ("warn", self.colors.warn),
                ("danger", self.colors.danger),
                ("mem_app", self.colors.mem_app),
                ("mem_wired", self.colors.mem_wired),
                ("mem_compressed", self.colors.mem_compressed),
                ("mem_cached", self.colors.mem_cached),
            ] {
                if let Some(rgb) = v {
                    out.push_str(&format!("{k} = \"{}\"\n", rgb.to_hex()));
                }
            }
        } else {
            out.push_str(
                "\n# Optional hex overrides:\n\
                 # [colors]\n\
                 # bg = \"#090e10\"\n\
                 # accent = \"#48eda0\"\n\
                 # warn = \"#ffbd59\"\n\
                 # danger = \"#ff5873\"\n",
            );
        }
        out
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create config dir: {e}"))?;
        }
        fs::write(path, self.to_toml()).map_err(|e| format!("write config: {e}"))
    }

    pub fn save_default(&self) -> Result<PathBuf, String> {
        let path = Self::default_path().ok_or_else(|| "cannot determine config path".to_owned())?;
        self.save_to(&path)?;
        Ok(path)
    }
}

fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (idx, ch) in line.char_indices() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == '#' && !in_quotes {
            return &line[..idx];
        }
    }
    line
}

fn unquote(val: &str) -> String {
    if val.len() >= 2
        && ((val.starts_with('"') && val.ends_with('"'))
            || (val.starts_with('\'') && val.ends_with('\'')))
    {
        val[1..val.len() - 1].to_owned()
    } else {
        val.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_config_and_color_overrides() {
        let mut cfg = Config {
            layout: LayoutPreset::Deck,
            theme: ThemePreset::Phosphor,
            transparent: true,
            interval_ms: 500,
            sort: SortField::Cpu,
            mem_mode: MemDisplayMode::Secondary,
            colors: ColorOverrides {
                accent: Some(Rgb(0x48, 0xde, 0xff)),
                danger: Some(Rgb(0xff, 0x55, 0x77)),
                ..ColorOverrides::default()
            },
        };
        let toml = cfg.to_toml();
        let (parsed, warn) = Config::parse_toml(&toml);
        assert!(warn.is_none(), "unexpected warning: {warn:?}");
        assert_eq!(parsed, cfg);

        // Comments after hex strings inside quotes must not corrupt the hex value.
        let commented = "theme = \"slate\" # comment\n[colors]\naccent = \"#48deff\" # cyan\n";
        let (parsed2, warn2) = Config::parse_toml(commented);
        assert!(warn2.is_none());
        assert_eq!(parsed2.theme, ThemePreset::Slate);
        assert_eq!(parsed2.colors.accent, Some(Rgb(0x48, 0xde, 0xff)));

        // Palette override takes effect.
        cfg.transparent = false;
        let pal = cfg.palette();
        assert_eq!(pal.accent, Rgb(0x48, 0xde, 0xff));
    }

    #[test]
    fn clamps_interval_and_survives_invalid_values() {
        let (cfg, warn) = Config::parse_toml("layout = \"nope\"\ninterval_ms = 50\n");
        assert!(warn.is_some());
        assert_eq!(cfg.layout, LayoutPreset::Classic);
        assert_eq!(cfg.interval_ms, 200);
    }
}
