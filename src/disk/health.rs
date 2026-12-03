//! Turns raw SMART data into a Good / Caution / Bad verdict.

use super::{Health, HealthLevel, MediaKind, SmartData, Temperature, attr};

/// Attributes whose normalized value expresses remaining SSD life, in priority order.
const LIFE_ATTRS: [u8; 6] = [0xE7, 0xA9, 0xCA, 0xE9, 0xB1, 0xAD];

/// Accumulates the worst level seen together with the reasons for it.
struct Verdict {
    level: HealthLevel,
    reasons: Vec<String>,
}

impl Verdict {
    fn flag(&mut self, level: HealthLevel, why: impl Into<String>) {
        self.level = self.level.max(level);
        self.reasons.push(why.into());
    }
}

pub fn evaluate(smart: Option<&SmartData>, media: MediaKind, temp: &Temperature) -> Health {
    let Some(smart) = smart else {
        return Health {
            level: HealthLevel::Unknown,
            life_percent: None,
            reasons: Vec::new(),
        };
    };
    let mut v = Verdict {
        level: HealthLevel::Good,
        reasons: Vec::new(),
    };
    let life = match smart {
        SmartData::Nvme(n) => {
            const CRITICAL_BITS: [(u8, HealthLevel, &str); 5] = [
                (0x01, HealthLevel::Bad, "Available spare below threshold"),
                (0x02, HealthLevel::Caution, "Temperature outside safe range"),
                (0x04, HealthLevel::Bad, "NVM subsystem reliability degraded"),
                (0x08, HealthLevel::Bad, "Media placed in read-only mode"),
                (
                    0x10,
                    HealthLevel::Bad,
                    "Volatile memory backup device failed",
                ),
            ];
            for (bit, level, why) in CRITICAL_BITS {
                if n.critical_warning & bit != 0 {
                    v.flag(level, why);
                }
            }
            if n.spare_threshold > 0
                && n.available_spare < n.spare_threshold
                && n.critical_warning & 0x01 == 0
            {
                v.flag(
                    HealthLevel::Bad,
                    format!(
                        "Available spare {}% < threshold {}%",
                        n.available_spare, n.spare_threshold
                    ),
                );
            }
            if n.media_errors > 0 {
                v.flag(
                    HealthLevel::Caution,
                    format!("{} media/data integrity errors", n.media_errors),
                );
            }
            Some(100u8.saturating_sub(n.percent_used.min(100)))
        }
        SmartData::Ata {
            attributes,
            status_ok,
        } => {
            if *status_ok == Some(false) {
                v.flag(HealthLevel::Bad, "Drive reports SMART threshold exceeded");
            }
            for a in attributes.iter().filter(|a| a.failing()) {
                let level = if a.is_prefailure() {
                    HealthLevel::Bad
                } else {
                    HealthLevel::Caution
                };
                v.flag(
                    level,
                    format!(
                        "{:02X} {} at {} (threshold {})",
                        a.id,
                        a.name,
                        a.current,
                        a.threshold.unwrap_or(0)
                    ),
                );
            }
            for (id, what) in [
                (0x05, "reallocated sectors"),
                (0xC5, "pending sectors"),
                (0xC6, "uncorrectable sectors"),
            ] {
                if let Some(a) = attr(attributes, id) {
                    let raw = a.raw_lo32() & 0xFFFF;
                    if raw > 0 {
                        v.flag(HealthLevel::Caution, format!("{raw} {what}"));
                    }
                }
            }
            if media == MediaKind::Hdd {
                None
            } else {
                LIFE_ATTRS
                    .iter()
                    .find_map(|&id| attr(attributes, id))
                    .map(|a| a.current.min(100))
            }
        }
    };

    if let Some(l) = life
        && l <= 10
    {
        v.flag(
            HealthLevel::Caution,
            format!("Only {l}% rated endurance left"),
        );
    }
    if let (Some(cur), Some(level)) = (temp.current_c, temp.level()) {
        let (warn, crit) = temp.limits();
        match level {
            HealthLevel::Bad => v.flag(
                HealthLevel::Caution,
                format!("Temperature {cur} °C at/over critical {crit} °C"),
            ),
            HealthLevel::Caution => v.flag(
                HealthLevel::Caution,
                format!("Temperature {cur} °C at/over warning {warn} °C"),
            ),
            _ => {}
        }
    }

    Health {
        level: v.level,
        life_percent: life,
        reasons: v.reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::SmartAttribute;

    fn attr(id: u8, flags: u16, current: u8, threshold: u8, raw: u64) -> SmartAttribute {
        let mut r = [0u8; 6];
        r.copy_from_slice(&raw.to_le_bytes()[..6]);
        SmartAttribute {
            id,
            name: crate::disk::ata::attribute_name(id),
            flags,
            current,
            worst: current,
            threshold: Some(threshold),
            raw: r,
        }
    }

    fn ata(attributes: Vec<SmartAttribute>, status_ok: Option<bool>) -> SmartData {
        SmartData::Ata {
            attributes,
            status_ok,
        }
    }

    #[test]
    fn healthy_ata_drive_is_good() {
        let smart = ata(
            vec![attr(0x05, 0x33, 100, 10, 0), attr(0x09, 0x32, 90, 0, 1234)],
            Some(true),
        );
        let h = evaluate(Some(&smart), MediaKind::Hdd, &Temperature::default());
        assert_eq!(h.level, HealthLevel::Good);
        assert!(h.reasons.is_empty());
        assert_eq!(h.life_percent, None);
    }

    #[test]
    fn failing_prefailure_attribute_is_bad() {
        let smart = ata(vec![attr(0x05, 0x33, 5, 10, 0)], None);
        let h = evaluate(Some(&smart), MediaKind::Hdd, &Temperature::default());
        assert_eq!(h.level, HealthLevel::Bad);
    }

    #[test]
    fn failing_old_age_attribute_is_caution() {
        let smart = ata(vec![attr(0xC7, 0x32, 5, 10, 0)], None);
        let h = evaluate(Some(&smart), MediaKind::Hdd, &Temperature::default());
        assert_eq!(h.level, HealthLevel::Caution);
    }

    #[test]
    fn reallocated_sectors_are_caution() {
        let smart = ata(vec![attr(0x05, 0x33, 100, 10, 8)], Some(true));
        let h = evaluate(Some(&smart), MediaKind::Hdd, &Temperature::default());
        assert_eq!(h.level, HealthLevel::Caution);
        assert_eq!(h.reasons, vec!["8 reallocated sectors".to_string()]);
    }

    #[test]
    fn smart_status_failed_is_bad() {
        let smart = ata(vec![], Some(false));
        let h = evaluate(Some(&smart), MediaKind::Ssd, &Temperature::default());
        assert_eq!(h.level, HealthLevel::Bad);
    }

    #[test]
    fn ssd_life_from_attribute() {
        let smart = ata(vec![attr(0xE7, 0x13, 8, 0, 0)], Some(true));
        let h = evaluate(Some(&smart), MediaKind::Ssd, &Temperature::default());
        assert_eq!(h.life_percent, Some(8));
        assert_eq!(h.level, HealthLevel::Caution);
    }

    #[test]
    fn temperature_over_warning_is_caution() {
        let smart = ata(vec![], Some(true));
        let temp = Temperature {
            current_c: Some(60),
            warning_c: None,
            critical_c: None,
        };
        let h = evaluate(Some(&smart), MediaKind::Hdd, &temp);
        assert_eq!(h.level, HealthLevel::Caution);
        assert!(h.reasons[0].contains("warning 55"));
    }
}
