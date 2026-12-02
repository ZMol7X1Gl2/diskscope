//! Plain-text report (used by `--report` and the "Copy report" button).

use std::fmt::Write;

use crate::disk::{Disk, ScanResult, SmartData, format_bytes, format_hours};

pub fn render(scan: &ScanResult) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "DiskScope {} report", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(s, "Elevated: {}", if scan.elevated { "yes" } else { "no" });
    for e in &scan.errors {
        let _ = writeln!(s, "Error: {e}");
    }
    for d in &scan.disks {
        s.push('\n');
        disk(&mut s, d);
    }
    s
}

pub fn disk(s: &mut String, d: &Disk) {
    let rule = "-".repeat(72);
    let _ = writeln!(s, "{rule}");
    let _ = writeln!(s, " Disk {}: {}", d.index, d.model);
    let _ = writeln!(s, "{rule}");
    let mut kv = |k: &str, v: String| {
        let _ = writeln!(s, "  {k:<22} {v}");
    };
    let health = match d.health.life_percent {
        Some(l) => format!("{} ({l}%)", d.health.level.label()),
        None => d.health.level.label().to_string(),
    };
    kv("Health", health);
    for r in &d.health.reasons {
        kv("", format!("- {r}"));
    }
    if let Some(t) = d.temperature.current_c {
        kv("Temperature", format!("{t} °C"));
    }
    kv("Serial", d.serial.clone());
    kv("Firmware", d.firmware.clone());
    kv("Interface", d.bus.clone());
    if let Some(t) = &d.transfer_mode {
        kv("Transfer mode", t.clone());
    }
    kv("Media", d.media.to_string());
    if let Some(r) = d.rotation_rpm {
        kv("Rotation", format!("{r} RPM"));
    }
    kv(
        "Capacity",
        format!(
            "{} ({} bytes)",
            format_bytes(d.size_bytes as u128),
            d.size_bytes
        ),
    );
    kv("Sector size", format!("{} bytes", d.bytes_per_sector));
    kv("Partition style", d.partition_style.clone());
    kv("Features", d.features.join(", "));
    if let Some(h) = d.power_on_hours() {
        kv("Power-on hours", format_hours(h));
    }
    if let Some(c) = d.power_cycles() {
        kv("Power cycles", c.to_string());
    }
    let (r, w) = d.host_io_bytes();
    if let Some(r) = r {
        kv("Host reads", format_bytes(r));
    }
    if let Some(w) = w {
        kv("Host writes", format_bytes(w));
    }
    if let Some(e) = &d.smart_error {
        kv("S.M.A.R.T.", e.clone());
    }

    for p in &d.partitions {
        let vol = p
            .volume
            .as_ref()
            .map(|v| {
                format!(
                    " {}: [{}] {} — {} free of {}",
                    v.letter,
                    v.file_system,
                    v.label,
                    format_bytes(v.free_bytes as u128),
                    format_bytes(v.total_bytes as u128)
                )
            })
            .unwrap_or_default();
        let _ = writeln!(
            s,
            "  Partition {:<3} {:>10}  {}{}{}",
            p.number,
            format_bytes(p.length as u128),
            p.kind,
            if p.name.is_empty() {
                String::new()
            } else {
                format!(" \"{}\"", p.name)
            },
            vol
        );
    }

    match &d.smart {
        Some(SmartData::Ata {
            attributes,
            status_ok,
        }) => {
            if let Some(ok) = status_ok {
                let _ = writeln!(
                    s,
                    "  SMART status: {}",
                    if *ok { "PASSED" } else { "FAILED" }
                );
            }
            let _ = writeln!(
                s,
                "\n  ID  Attribute                          Cur Wor Thr  Raw"
            );
            for a in attributes {
                let _ = writeln!(
                    s,
                    "  {:02X}  {:<34} {:>3} {:>3} {:>3}  {:012X}{}",
                    a.id,
                    a.name,
                    a.current,
                    a.worst,
                    a.threshold.map(|t| t.to_string()).unwrap_or("-".into()),
                    a.raw_u64(),
                    if a.failing() { "  <-- FAILING" } else { "" }
                );
            }
        }
        Some(SmartData::Nvme(n)) => {
            let _ = writeln!(s, "\n  NVMe SMART/Health log");
            let rows: [(&str, String); 16] = [
                ("Critical warning", format!("0x{:02X}", n.critical_warning)),
                ("Composite temperature", format!("{} °C", n.temperature_c)),
                ("Available spare", format!("{}%", n.available_spare)),
                ("Spare threshold", format!("{}%", n.spare_threshold)),
                ("Percentage used", format!("{}%", n.percent_used)),
                (
                    "Data units read",
                    format!(
                        "{} ({})",
                        n.data_units_read,
                        format_bytes(n.data_units_read * 512_000)
                    ),
                ),
                (
                    "Data units written",
                    format!(
                        "{} ({})",
                        n.data_units_written,
                        format_bytes(n.data_units_written * 512_000)
                    ),
                ),
                ("Host read commands", n.host_read_commands.to_string()),
                ("Host write commands", n.host_write_commands.to_string()),
                (
                    "Controller busy time",
                    format!("{} min", n.controller_busy_minutes),
                ),
                ("Power cycles", n.power_cycles.to_string()),
                ("Power-on hours", n.power_on_hours.to_string()),
                ("Unsafe shutdowns", n.unsafe_shutdowns.to_string()),
                ("Media errors", n.media_errors.to_string()),
                ("Error log entries", n.error_log_entries.to_string()),
                (
                    "Warning/critical temp time",
                    format!(
                        "{} / {} min",
                        n.warning_temp_minutes, n.critical_temp_minutes
                    ),
                ),
            ];
            for (k, v) in rows {
                let _ = writeln!(s, "  {k:<28} {v}");
            }
        }
        None => {}
    }
}
