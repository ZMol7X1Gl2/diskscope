use gpui::{Rgba, rgb};

use crate::disk::HealthLevel;

pub const UI_FONT: &str = "Segoe UI";
pub const MONO_FONT: &str = "Consolas";

pub fn bg() -> Rgba {
    rgb(0x14161b)
}
pub fn sidebar() -> Rgba {
    rgb(0x1a1d23)
}
pub fn surface() -> Rgba {
    rgb(0x20242c)
}
pub fn surface_hover() -> Rgba {
    rgb(0x272c36)
}
pub fn selected() -> Rgba {
    rgb(0x2a3242)
}
pub fn border() -> Rgba {
    rgb(0x2d323c)
}
pub fn text() -> Rgba {
    rgb(0xe6e8eb)
}
pub fn muted() -> Rgba {
    rgb(0x9aa1ad)
}
pub fn faint() -> Rgba {
    rgb(0x6b7280)
}
pub fn accent() -> Rgba {
    rgb(0x5b9cf5)
}
pub fn track() -> Rgba {
    rgb(0x2d323c)
}

pub fn health(level: HealthLevel) -> Rgba {
    match level {
        HealthLevel::Good => rgb(0x3fb950),
        HealthLevel::Caution => rgb(0xd29922),
        HealthLevel::Bad => rgb(0xf85149),
        HealthLevel::Unknown => rgb(0x8b949e),
    }
}

pub fn temperature_level(c: i32, warning: Option<i32>) -> HealthLevel {
    let warn = warning.filter(|&w| w > 30).unwrap_or(60);
    if c >= warn {
        HealthLevel::Bad
    } else if c >= warn - 10 {
        HealthLevel::Caution
    } else {
        HealthLevel::Good
    }
}

/// Fill colour for a volume usage bar.
pub fn usage(fraction: f32) -> Rgba {
    if fraction >= 0.95 {
        health(HealthLevel::Bad)
    } else if fraction >= 0.85 {
        health(HealthLevel::Caution)
    } else {
        accent()
    }
}

pub fn with_alpha(c: Rgba, a: f32) -> Rgba {
    Rgba { a, ..c }
}
