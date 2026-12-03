//! GPUI front-end.

mod theme;

use std::time::{Duration, Instant};

use gpui::{
    App, Application, Bounds, ClickEvent, ClipboardItem, Context, Div, FocusHandle, FontWeight,
    KeyBinding, Rgba, SharedString, Task, TitlebarOptions, Window, WindowBounds, WindowOptions,
    actions, div, prelude::*, px, relative, size,
};

use crate::disk::{
    self, Disk, HealthLevel, MediaKind, ScanOptions, ScanResult, SmartAttribute, SmartData,
    SmartUnavailable, format_bytes, group_digits, nvme_rows,
};
use theme::with_alpha;

actions!(
    diskscope,
    [Refresh, CopyReport, SaveReport, SelectNext, SelectPrevious]
);

/// Auto-refresh choices, cycled by the toolbar button. `None` = off.
const REFRESH_INTERVALS: [Option<Duration>; 4] = [
    Some(Duration::from_secs(30)),
    Some(Duration::from_secs(60)),
    Some(Duration::from_secs(300)),
    None,
];

fn interval_label(i: Option<Duration>) -> String {
    match i {
        Some(d) if d.as_secs() >= 60 => format!("Auto: {} min", d.as_secs() / 60),
        Some(d) => format!("Auto: {} s", d.as_secs()),
        None => "Auto: off".into(),
    }
}

pub fn run() {
    Application::new().run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("f5", Refresh, None),
            KeyBinding::new("ctrl-r", Refresh, None),
            KeyBinding::new("ctrl-c", CopyReport, None),
            KeyBinding::new("ctrl-s", SaveReport, None),
            KeyBinding::new("down", SelectNext, None),
            KeyBinding::new("up", SelectPrevious, None),
        ]);
        let bounds = Bounds::centered(None, size(px(1180.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(860.), px(560.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("DiskScope".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(DiskScope::new);
                window.focus(&view.read(cx).focus_handle);
                view
            },
        )
        .unwrap();
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

struct DiskScope {
    scan: Option<ScanResult>,
    selected: usize,
    scanning: bool,
    last_scan: Option<Instant>,
    /// Transient toolbar message ("Copied ✓", "Saved ✓", errors).
    notice: Option<SharedString>,
    interval: usize,
    focus_handle: FocusHandle,
    _auto_refresh: Option<Task<()>>,
    _notice_timer: Option<Task<()>>,
}

impl DiskScope {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            scan: None,
            selected: 0,
            scanning: false,
            last_scan: None,
            notice: None,
            interval: 0,
            focus_handle: cx.focus_handle(),
            _auto_refresh: None,
            _notice_timer: None,
        };
        this.restart_auto_refresh(cx);
        // The first scan reads every drive, even sleeping ones.
        this.refresh(true, cx);
        this
    }

    fn restart_auto_refresh(&mut self, cx: &mut Context<Self>) {
        self._auto_refresh = REFRESH_INTERVALS[self.interval].map(|every| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(every).await;
                    // Periodic refreshes leave drives in standby asleep.
                    if this.update(cx, |this, cx| this.refresh(false, cx)).is_err() {
                        break;
                    }
                }
            })
        });
    }

    fn cycle_interval(&mut self, cx: &mut Context<Self>) {
        self.interval = (self.interval + 1) % REFRESH_INTERVALS.len();
        self.restart_auto_refresh(cx);
        cx.notify();
    }

    /// `wake`: also read drives that are in standby (spins them up).
    fn refresh(&mut self, wake: bool, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        cx.notify();
        let previous = self.scan.clone();
        cx.spawn(async move |this, cx| {
            let opts = ScanOptions {
                wake_sleeping: wake,
            };
            let result = cx
                .background_executor()
                .spawn(async move { disk::scan(opts, previous.as_ref()) })
                .await;
            this.update(cx, |this, cx| {
                // Keep the same physical disk selected across refreshes.
                let prev = this
                    .scan
                    .as_ref()
                    .and_then(|s| s.disks.get(this.selected))
                    .map(|d| d.index);
                this.selected = prev
                    .and_then(|i| result.disks.iter().position(|d| d.index == i))
                    .unwrap_or(0);
                this.scan = Some(result);
                this.scanning = false;
                this.last_scan = Some(Instant::now());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        cx.notify();
        // Replacing the task cancels a previous timer, so rapid clicks don't
        // clear the newest notice early.
        self._notice_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        }));
    }

    fn copy_report(&mut self, cx: &mut Context<Self>) {
        let Some(scan) = &self.scan else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(crate::report::render(scan)));
        self.show_notice("Report copied ✓", cx);
    }

    fn save_report(&mut self, cx: &mut Context<Self>) {
        let Some(scan) = &self.scan else { return };
        let text = crate::report::render(scan);
        let dir = std::env::var_os("USERPROFILE")
            .map(|p| std::path::PathBuf::from(p).join("Documents"))
            .filter(|p| p.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let picked = cx.prompt_for_new_path(&dir, Some("diskscope-report.txt"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let msg = match std::fs::write(&path, text) {
                Ok(()) => "Report saved ✓".to_string(),
                Err(e) => format!("Could not save report: {e}"),
            };
            this.update(cx, |this, cx| this.show_notice(msg, cx)).ok();
        })
        .detach();
    }

    fn select_offset(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.scan.as_ref().map_or(0, |s| s.disks.len());
        if count == 0 {
            return;
        }
        self.selected = self.selected.saturating_add_signed(delta).min(count - 1);
        cx.notify();
    }

    // ------------------------------------------------------------------ toolbar

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let elevated = self
            .scan
            .as_ref()
            .map_or(disk::is_elevated(), |s| s.elevated);
        let count = self.scan.as_ref().map_or(0, |s| s.disks.len());
        let status: SharedString = if let Some(n) = &self.notice {
            n.clone()
        } else if self.scanning {
            "Scanning…".into()
        } else if self.last_scan.is_some() {
            format!("{count} drive{}", if count == 1 { "" } else { "s" }).into()
        } else {
            "".into()
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(48.))
            .px_4()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::sidebar())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(disk_glyph(theme::accent()))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("DiskScope"),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::faint())
                    .ml_2()
                    .child(status),
            )
            .child(div().flex_1())
            .child(if elevated {
                chip("Administrator", theme::health(HealthLevel::Good)).into_any_element()
            } else {
                button("admin", "Restart as administrator", true)
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        if disk::relaunch_elevated() {
                            cx.quit();
                        }
                    }))
                    .into_any_element()
            })
            .child(
                button(
                    "interval",
                    &interval_label(REFRESH_INTERVALS[self.interval]),
                    false,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cycle_interval(cx))),
            )
            .child(
                button("save", "Save report…", false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_report(cx))),
            )
            .child(
                button("copy", "Copy report", false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.copy_report(cx))),
            )
            .child(
                button(
                    "refresh",
                    if self.scanning {
                        "Scanning…"
                    } else {
                        "Refresh"
                    },
                    false,
                )
                // A manual refresh wakes sleeping drives: the user asked for fresh data.
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(true, cx))),
            )
    }

    // ------------------------------------------------------------------ sidebar

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let disks = self
            .scan
            .as_ref()
            .map(|s| s.disks.as_slice())
            .unwrap_or(&[]);
        div()
            .id("sidebar")
            .flex()
            .flex_col()
            .gap_1()
            .w(px(290.))
            .flex_shrink_0()
            .h_full()
            .p_2()
            .overflow_y_scroll()
            .bg(theme::sidebar())
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::faint())
                    .child("PHYSICAL DRIVES"),
            )
            .children(disks.iter().enumerate().map(|(i, d)| {
                let selected = i == self.selected;
                let color = theme::health(d.health.level);
                let health_text = match d.health.life_percent {
                    Some(l) => format!("{} {l}%", d.health.level.label()),
                    None => d.health.level.label().to_string(),
                };
                div()
                    .id(("disk", i))
                    .flex()
                    .flex_row()
                    .gap_3()
                    .p_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme::selected()))
                    .when(!selected, |el| el.hover(|s| s.bg(theme::surface_hover())))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.selected = i;
                        cx.notify();
                    }))
                    .child(div().w(px(4.)).flex_shrink_0().rounded_full().bg(color))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(d.model.clone()),
                            )
                            .child(div().text_xs().text_color(theme::muted()).child(format!(
                                "Disk {} · {} · {} · {}",
                                d.index,
                                d.bus,
                                d.media,
                                format_bytes(d.size_bytes as u128)
                            )))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap_3()
                                    .mt_1()
                                    .text_xs()
                                    .child(
                                        div()
                                            .text_color(color)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(health_text),
                                    )
                                    .when_some(d.temperature.current_c, |el, t| {
                                        el.child(
                                            div()
                                                .text_color(temperature_color(d))
                                                .child(format!("{t} °C")),
                                        )
                                    })
                                    .when(d.asleep, |el| {
                                        el.child(div().text_color(theme::faint()).child("Standby"))
                                    })
                                    .when_some(volume_letters(d), |el, l| {
                                        el.child(div().text_color(theme::faint()).child(l))
                                    }),
                            ),
                    )
            }))
    }

    // ------------------------------------------------------------------ detail

    fn render_detail(&self, d: &Disk) -> impl IntoElement {
        div()
            .id("detail")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .overflow_y_scroll()
            .p_6()
            .gap_6()
            .child(header(d))
            .when(d.smart.is_some(), |el| el.child(overview(d)))
            .child(device_info(d))
            .when(!d.partitions.is_empty(), |el| el.child(partitions(d)))
            .child(smart_section(d))
    }
}

impl Render for DiskScope {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let elevated = self.scan.as_ref().is_none_or(|s| s.elevated);
        let needs_admin = self.scan.as_ref().is_some_and(|s| {
            s.disks
                .iter()
                .any(|d| d.smart_error == Some(SmartUnavailable::NeedsAdmin))
        });
        let selected = self.scan.as_ref().and_then(|s| s.disks.get(self.selected));

        div()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(true, cx)))
            .on_action(cx.listener(|this, _: &CopyReport, _, cx| this.copy_report(cx)))
            .on_action(cx.listener(|this, _: &SaveReport, _, cx| this.save_report(cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.select_offset(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.select_offset(-1, cx)))
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .font_family(theme::UI_FONT)
            .text_sm()
            .child(self.render_toolbar(cx))
            .when(!elevated && needs_admin, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .flex_shrink_0()
                        .bg(with_alpha(theme::health(HealthLevel::Caution), 0.12))
                        .border_b_1()
                        .border_color(with_alpha(theme::health(HealthLevel::Caution), 0.35))
                        .text_xs()
                        .child(div().text_color(theme::health(HealthLevel::Caution)).child("⚠"))
                        .child("S.M.A.R.T. data for SATA/ATA drives requires administrator rights. NVMe health is shown regardless."),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.render_sidebar(cx))
                    .child(match selected {
                        Some(d) => self.render_detail(d).into_any_element(),
                        None => div()
                            .flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .text_color(theme::muted())
                            .child(if self.scanning || self.scan.is_none() {
                                "Scanning drives…".to_string()
                            } else {
                                let errs = self.scan.as_ref().map(|s| s.errors.join("\n")).unwrap_or_default();
                                format!("No physical drives found. {errs}")
                            })
                            .into_any_element(),
                    }),
            )
    }
}

// ====================================================================== widgets

fn disk_glyph(color: Rgba) -> Div {
    div()
        .w(px(18.))
        .h(px(14.))
        .rounded(px(3.))
        .border_2()
        .border_color(color)
        .flex()
        .items_end()
        .justify_end()
        .p(px(1.))
        .child(div().w(px(3.)).h(px(3.)).rounded_full().bg(color))
}

fn button(id: &'static str, label: &str, primary: bool) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .border_1()
        .when(primary, |el| {
            el.bg(with_alpha(theme::accent(), 0.18))
                .border_color(with_alpha(theme::accent(), 0.5))
                .text_color(theme::accent())
                .hover(|s| s.bg(with_alpha(theme::accent(), 0.28)))
        })
        .when(!primary, |el| {
            el.bg(theme::surface())
                .border_color(theme::border())
                .hover(|s| s.bg(theme::surface_hover()))
        })
        .active(|s| s.opacity(0.8))
        .child(label.to_string())
}

fn chip(label: &str, color: Rgba) -> Div {
    div()
        .px_2()
        .py(px(2.))
        .rounded_md()
        .text_xs()
        .bg(with_alpha(color, 0.14))
        .text_color(color)
        .child(label.to_string())
}

fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .p_4()
        .rounded_lg()
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border())
}

fn section(title: &str) -> Div {
    div().flex().flex_col().gap_3().child(
        div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::faint())
            .child(title.to_uppercase()),
    )
}

fn meter(fraction: f32, color: Rgba, height: f32) -> Div {
    div()
        .w_full()
        .h(px(height))
        .rounded_full()
        .bg(theme::track())
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(relative(fraction.clamp(0.0, 1.0)))
                .bg(color),
        )
}

fn volume_letters(d: &Disk) -> Option<String> {
    let letters: Vec<String> = d
        .partitions
        .iter()
        .filter_map(|p| p.volume.as_ref().map(|v| format!("{}:", v.letter)))
        .collect();
    (!letters.is_empty()).then(|| letters.join(" "))
}

// ====================================================================== detail sections

fn header(d: &Disk) -> impl IntoElement {
    let level = d.health.level;
    let color = theme::health(level);

    let health_card = card()
        .w(px(220.))
        .gap_2()
        .border_color(with_alpha(color, 0.5))
        .bg(with_alpha(color, 0.08))
        .child(
            div()
                .text_xs()
                .text_color(theme::muted())
                .child("HEALTH STATUS"),
        )
        .child(
            div()
                .flex()
                .items_end()
                .gap_2()
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(color)
                        .child(level.label()),
                )
                .when_some(d.health.life_percent, |el, l| {
                    el.child(
                        div()
                            .text_lg()
                            .text_color(color)
                            .pb(px(2.))
                            .child(format!("{l}%")),
                    )
                }),
        )
        .when_some(d.health.life_percent, |el, l| {
            el.child(meter(l as f32 / 100.0, color, 6.)).child(
                div()
                    .text_xs()
                    .text_color(theme::faint())
                    .child("Estimated remaining endurance"),
            )
        })
        .when(
            d.health.life_percent.is_none() && level == HealthLevel::Unknown,
            |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(theme::faint())
                        .child("No S.M.A.R.T. data"),
                )
            },
        );

    let temp_card = card()
        .w(px(170.))
        .gap_2()
        .child(
            div()
                .text_xs()
                .text_color(theme::muted())
                .child("TEMPERATURE"),
        )
        .child(match d.temperature.current_c {
            Some(t) => div()
                .text_2xl()
                .font_weight(FontWeight::BOLD)
                .text_color(temperature_color(d))
                .child(format!("{t} °C")),
            None => div()
                .text_2xl()
                .font_weight(FontWeight::BOLD)
                .text_color(theme::faint())
                .child("—"),
        })
        .child(div().text_xs().text_color(theme::faint()).child(
            match (d.temperature.warning_c, d.temperature.critical_c) {
                (Some(w), Some(c)) => format!("Warn {w} · Crit {c} °C"),
                (Some(w), None) => format!("Warn {w} °C"),
                (None, Some(c)) => format!("Critical {c} °C"),
                _ => String::new(),
            },
        ));

    let mut subtitle = vec![
        format!("Disk {}", d.index),
        d.bus.clone(),
        d.media.to_string(),
    ];
    if let Some(r) = d.rotation_rpm {
        subtitle.push(format!("{r} RPM"));
    }
    if d.removable {
        subtitle.push("Removable".into());
    }

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_row()
                .gap_4()
                .items_start()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1()
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .child(d.model.clone()),
                        )
                        .child(div().text_color(theme::muted()).child(format!(
                            "{}  ·  {}",
                            format_bytes(d.size_bytes as u128),
                            subtitle.join("  ·  ")
                        ))),
                )
                .child(temp_card)
                .child(health_card),
        )
        .when(!d.health.reasons.is_empty(), |el| {
            el.child(
                card()
                    .gap_1()
                    .border_color(with_alpha(color, 0.4))
                    .children(d.health.reasons.iter().map(|r| {
                        div()
                            .flex()
                            .gap_2()
                            .child(div().text_color(color).child("●"))
                            .child(r.clone())
                    })),
            )
        })
        .when(d.asleep, |el| {
            el.child(
                card()
                    .flex_row()
                    .gap_2()
                    .text_color(theme::muted())
                    .child(div().text_color(theme::accent()).child("☾"))
                    .child(
                        "The drive is in standby, so it was not woken up to read it again. \
                         Values shown are from the last reading; press Refresh (F5) to wake it.",
                    ),
            )
        })
        .when_some(d.smart_error.as_ref().map(|e| e.to_string()), |el, e| {
            el.child(
                card()
                    .flex_row()
                    .gap_2()
                    .text_color(theme::muted())
                    .child(
                        div()
                            .text_color(theme::health(HealthLevel::Caution))
                            .child("ⓘ"),
                    )
                    .child(e),
            )
        })
}

fn stat(label: &str, value: String, sub: Option<String>) -> Div {
    card()
        .flex_1()
        .min_w(px(150.))
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(theme::muted())
                .child(label.to_string()),
        )
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
        .when_some(sub, |el, s| {
            el.child(div().text_xs().text_color(theme::faint()).child(s))
        })
}

fn overview(d: &Disk) -> impl IntoElement {
    let mut stats: Vec<Div> = Vec::new();
    if let Some(h) = d.power_on_hours() {
        let days = h as f64 / 24.0;
        let sub = if days >= 365.0 {
            format!("{:.1} years", days / 365.25)
        } else {
            format!("{days:.0} days")
        };
        stats.push(stat("Power-on time", format!("{h} h"), Some(sub)));
    }
    if let Some(c) = d.power_cycles() {
        stats.push(stat("Power cycles", c.to_string(), None));
    }
    let (reads, writes) = d.host_io_bytes();
    if let Some(w) = writes {
        stats.push(stat("Host writes", format_bytes(w), None));
    }
    if let Some(r) = reads {
        stats.push(stat("Host reads", format_bytes(r), None));
    }
    if let Some(u) = d.unsafe_shutdowns() {
        stats.push(stat("Unsafe shutdowns", u.to_string(), None));
    }
    if let Some(SmartData::Nvme(n)) = &d.smart {
        stats.push(stat(
            "Available spare",
            format!("{}%", n.available_spare),
            Some(format!("threshold {}%", n.spare_threshold)),
        ));
        stats.push(stat(
            "Media errors",
            n.media_errors.to_string(),
            Some(format!("{} error log entries", n.error_log_entries)),
        ));
    }
    if stats.is_empty() {
        return div();
    }
    section("Overview").child(div().flex().flex_row().flex_wrap().gap_3().children(stats))
}

fn device_info(d: &Disk) -> impl IntoElement {
    let mut rows: Vec<(&str, String)> = vec![
        ("Model", d.model.clone()),
        (
            "Serial number",
            if d.serial.is_empty() {
                "—".into()
            } else {
                d.serial.clone()
            },
        ),
        (
            "Firmware",
            if d.firmware.is_empty() {
                "—".into()
            } else {
                d.firmware.clone()
            },
        ),
        ("Interface", d.bus.clone()),
        (
            "Transfer mode",
            d.transfer_mode.clone().unwrap_or("—".into()),
        ),
        ("Media type", d.media.to_string()),
        (
            "Capacity",
            format!(
                "{} ({} bytes)",
                format_bytes(d.size_bytes as u128),
                group_digits(d.size_bytes as u128)
            ),
        ),
        ("Sector size", format!("{} bytes", d.bytes_per_sector)),
        ("Partition style", d.partition_style.clone()),
        ("Device path", format!(r"\\.\PhysicalDrive{}", d.index)),
    ];
    if let Some(r) = d.rotation_rpm {
        rows.insert(6, ("Rotation rate", format!("{r} RPM")));
    }
    if !d.vendor.is_empty() {
        rows.insert(1, ("Vendor", d.vendor.clone()));
    }
    let half = rows.len().div_ceil(2);
    let column = |rows: &[(&str, String)]| {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .children(rows.iter().map(|(k, v)| {
                div()
                    .flex()
                    .flex_row()
                    .gap_3()
                    .py(px(6.))
                    .border_b_1()
                    .border_color(with_alpha(theme::border(), 0.6))
                    .child(
                        div()
                            .w(px(120.))
                            .flex_shrink_0()
                            .text_color(theme::muted())
                            .child(k.to_string()),
                    )
                    .child(div().flex_1().min_w(px(0.)).truncate().child(v.clone()))
            }))
    };

    section("Device").child(
        card()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_8()
                    .child(column(&rows[..half]))
                    .child(column(&rows[half..])),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_color(theme::muted())
                            .w(px(120.))
                            .child("Features"),
                    )
                    .children(d.features.iter().map(|f| chip(f, theme::accent())))
                    .when(d.features.is_empty(), |el| {
                        el.child(div().text_color(theme::faint()).child("—"))
                    }),
            ),
    )
}

fn partitions(d: &Disk) -> impl IntoElement {
    let total = d.size_bytes.max(1) as f32;
    // Proportional layout strip of the whole disk.
    let palette = [
        0x5b9cf5u32,
        0xa371f7,
        0x3fb950,
        0xd29922,
        0x39c5cf,
        0xdb61a2,
    ];
    let strip = div()
        .flex()
        .flex_row()
        .w_full()
        .h(px(10.))
        .rounded_full()
        .overflow_hidden()
        .bg(theme::track())
        .gap(px(2.))
        .children(d.partitions.iter().enumerate().map(|(i, p)| {
            div()
                .h_full()
                .w(relative((p.length as f32 / total).max(0.004)))
                .bg(gpui::rgb(palette[i % palette.len()]))
        }));

    section("Partitions & volumes").child(card().gap_3().child(strip).children(
        d.partitions.iter().enumerate().map(|(i, p)| {
            let swatch = div()
                .w(px(10.))
                .h(px(10.))
                .rounded(px(2.))
                .flex_shrink_0()
                .bg(gpui::rgb(palette[i % palette.len()]));
            let title = match &p.volume {
                Some(v) => {
                    let label = if v.label.is_empty() {
                        "Local Disk".to_string()
                    } else {
                        v.label.clone()
                    };
                    format!("{label} ({}:)", v.letter)
                }
                None if !p.name.is_empty() => p.name.clone(),
                None => format!("Partition {}", p.number),
            };
            let mut meta = vec![p.kind.clone()];
            if let Some(v) = &p.volume
                && !v.file_system.is_empty()
            {
                meta.push(v.file_system.clone());
            }
            meta.push(format!("offset {}", format_bytes(p.offset as u128)));

            let mut row = div()
                .flex()
                .flex_col()
                .gap_1()
                .py_2()
                .border_t_1()
                .border_color(with_alpha(theme::border(), 0.6))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(swatch)
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::faint())
                                .child(meta.join(" · ")),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_color(theme::muted())
                                .child(format_bytes(p.length as u128)),
                        ),
                );
            if let Some(v) = &p.volume
                && v.total_bytes > 0
            {
                let used = v.total_bytes.saturating_sub(v.free_bytes);
                let frac = used as f32 / v.total_bytes as f32;
                row = row.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .pl(px(18.))
                        .child(div().flex_1().child(meter(frac, theme::usage(frac), 8.)))
                        .child(
                            div()
                                .w(px(240.))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme::muted())
                                .child(format!(
                                    "{} free of {} ({:.0}% used)",
                                    format_bytes(v.free_bytes as u128),
                                    format_bytes(v.total_bytes as u128),
                                    frac * 100.0
                                )),
                        ),
                );
            }
            row
        }),
    ))
}

fn smart_section(d: &Disk) -> impl IntoElement {
    match &d.smart {
        Some(SmartData::Ata {
            attributes,
            status_ok,
        }) => {
            let title = match status_ok {
                Some(true) => "S.M.A.R.T. attributes — overall status PASSED",
                Some(false) => "S.M.A.R.T. attributes — overall status FAILED",
                None => "S.M.A.R.T. attributes",
            };
            section(title)
                .child(ata_table(attributes, d.media))
                .into_any_element()
        }
        Some(SmartData::Nvme(n)) => {
            let rows = nvme_rows(n);
            section("NVMe SMART / health information log")
                .child(card().p_0().children(rows.into_iter().enumerate().map(
                    |(i, (k, v, lvl))| {
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .px_4()
                            .py(px(7.))
                            .when(i > 0, |el| {
                                el.border_t_1()
                                    .border_color(with_alpha(theme::border(), 0.6))
                            })
                            .child(status_dot(lvl))
                            .child(
                                div()
                                    .flex_1()
                                    .text_color(theme::muted())
                                    .child(k.to_string()),
                            )
                            .child(div().font_family(theme::MONO_FONT).child(v))
                    },
                )))
                .into_any_element()
        }
        None => div().into_any_element(),
    }
}

fn status_dot(level: Option<HealthLevel>) -> Div {
    div()
        .w(px(8.))
        .h(px(8.))
        .flex_shrink_0()
        .rounded_full()
        .bg(level
            .map(theme::health)
            .unwrap_or(with_alpha(theme::faint(), 0.4)))
}

fn ata_table(attrs: &[SmartAttribute], media: MediaKind) -> impl IntoElement {
    let head = |s: &str, w: Option<f32>| {
        let el = div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::faint())
            .child(s.to_string());
        match w {
            Some(w) => el.w(px(w)).flex_shrink_0(),
            None => el.flex_1().min_w(px(0.)),
        }
    };
    let num = |v: String, w: f32| {
        div()
            .w(px(w))
            .flex_shrink_0()
            .truncate()
            .font_family(theme::MONO_FONT)
            .child(v)
    };

    card()
        .p_0()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme::border())
                .child(div().w(px(8.)))
                .child(head("ID", Some(28.)))
                .child(head("ATTRIBUTE", None))
                .child(head("CURRENT", Some(60.)))
                .child(head("WORST", Some(52.)))
                .child(head("THRESH", Some(56.)))
                .child(head("RAW (HEX)", Some(110.)))
                .child(head("VALUE", Some(150.))),
        )
        .children(attrs.iter().enumerate().map(|(i, a)| {
            let level = attr_level(a, media);
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .py(px(6.))
                .when(i % 2 == 1, |el| el.bg(with_alpha(theme::bg(), 0.35)))
                .child(status_dot(Some(level)))
                .child(num(format!("{:02X}", a.id), 28.).text_color(theme::muted()))
                .child(div().flex_1().min_w(px(0.)).truncate().child(a.name))
                .child(num(a.current.to_string(), 60.))
                .child(num(a.worst.to_string(), 52.))
                .child(num(
                    a.threshold.map(|t| t.to_string()).unwrap_or("—".into()),
                    56.,
                ))
                .child(num(format!("{:012X}", a.raw_u64()), 110.).text_color(theme::muted()))
                .child(num(attr_value(a), 150.))
        }))
}

fn attr_level(a: &SmartAttribute, media: MediaKind) -> HealthLevel {
    if a.failing() {
        return if a.is_prefailure() {
            HealthLevel::Bad
        } else {
            HealthLevel::Caution
        };
    }
    if matches!(a.id, 0x05 | 0xC5 | 0xC6) && a.raw_lo32() & 0xFFFF > 0 {
        return HealthLevel::Caution;
    }
    if media == MediaKind::Ssd && matches!(a.id, 0xE7 | 0xA9 | 0xCA) && a.current <= 10 {
        return HealthLevel::Caution;
    }
    HealthLevel::Good
}

fn attr_value(a: &SmartAttribute) -> String {
    match a.id {
        0xC2 | 0xBE => format!("{} °C", a.raw[0]),
        0x09 | 0xF0 => format!("{} h", group_digits(a.raw_lo32() as u128)),
        0x01 | 0x07 | 0xC3 => group_digits(a.raw_lo32() as u128),
        _ => group_digits(a.raw_u64() as u128),
    }
}

fn temperature_color(d: &Disk) -> Rgba {
    d.temperature.level().map_or(theme::faint(), theme::health)
}
