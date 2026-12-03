//! Plain-text report (used by `--report` and the "Copy report" button).

use std::fmt::Write;

use crate::disk::{Disk, ScanResult, SmartData, format_bytes, format_hours, nvme_rows};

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
    if d.asleep {
        kv("Power state", "standby (showing the last reading)".into());
    }
    if let Some(t) = d.temperature.current_c {
        let (warn, crit) = d.temperature.limits();
        kv(
            "Temperature",
            format!("{t} °C (warning {warn} °C, critical {crit} °C)"),
        );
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
    if let Some(u) = d.unsafe_shutdowns() {
        kv("Unsafe shutdowns", u.to_string());
    }
    let (r, w) = d.host_io_bytes();
    if let Some(r) = r {
        kv("Host reads", format_bytes(r));
    }
    if let Some(w) = w {
        kv("Host writes", format_bytes(w));
    }
    if let Some(e) = &d.smart_error {
        kv("S.M.A.R.T.", e.to_string());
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
            let rows = nvme_rows(n);
            for (k, v, _) in rows {
                let _ = writeln!(s, "  {k:<32} {v}");
            }
        }
        None => {}
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::disk::{
        Health, HealthLevel, MediaKind, NvmeHealthLog, Partition, SmartUnavailable, Temperature,
        Volume,
    };

    pub fn sample_disk() -> Disk {
        Disk {
            index: 0,
            model: "KINGSTON SKC3000S1024G".into(),
            vendor: String::new(),
            serial: "50026B76860BA61B".into(),
            firmware: "EIFK31.6".into(),
            bus: "NVMe".into(),
            media: MediaKind::Ssd,
            removable: false,
            size_bytes: 1_024_209_543_168,
            bytes_per_sector: 512,
            rotation_rpm: None,
            transfer_mode: Some("NVMe 1.4".into()),
            features: vec!["S.M.A.R.T.", "TRIM"],
            partition_style: "GPT".into(),
            partitions: vec![Partition {
                number: 1,
                offset: 1_048_576,
                length: 1_000_000_000_000,
                kind: "Basic Data".into(),
                name: "Basic data partition".into(),
                volume: Some(Volume {
                    letter: 'C',
                    label: "System".into(),
                    file_system: "NTFS".into(),
                    total_bytes: 1_000_000_000_000,
                    free_bytes: 400_000_000_000,
                }),
            }],
            temperature: Temperature {
                current_c: Some(41),
                warning_c: Some(83),
                critical_c: Some(85),
            },
            smart: Some(SmartData::Nvme(NvmeHealthLog {
                temperature_c: Some(41),
                available_spare: 100,
                spare_threshold: 10,
                percent_used: 3,
                data_units_written: 20_000_000,
                power_on_hours: 1_500,
                ..Default::default()
            })),
            smart_error: None,
            health: Health {
                level: HealthLevel::Good,
                life_percent: Some(97),
                reasons: Vec::new(),
            },
            asleep: false,
        }
    }

    #[test]
    fn renders_nvme_disk() {
        let scan = ScanResult {
            disks: vec![sample_disk()],
            elevated: true,
            errors: Vec::new(),
        };
        let r = render(&scan);
        assert!(r.contains(" Disk 0: KINGSTON SKC3000S1024G"));
        assert!(r.contains("Health                 Good (97%)"));
        assert!(r.contains("Temperature            41 °C (warning 83 °C, critical 85 °C)"));
        assert!(r.contains("Host writes            10.2 TB"));
        assert!(r.contains(r#"Basic Data "Basic data partition" C: [NTFS] System"#));
        assert!(r.contains("Data units written               20,000,000 (10.2 TB)"));
        assert!(!r.contains("Power state"));
    }

    #[test]
    fn renders_missing_smart_and_standby() {
        let mut d = sample_disk();
        d.smart = None;
        d.smart_error = Some(SmartUnavailable::NeedsAdmin);
        d.asleep = true;
        let mut s = String::new();
        disk(&mut s, &d);
        assert!(s.contains("Administrator rights are required"));
        assert!(s.contains("Power state            standby"));
        assert!(!s.contains("NVMe SMART/Health log"));
    }
}
