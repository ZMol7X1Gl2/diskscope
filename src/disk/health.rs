//! Turns raw SMART data into a Good / Caution / Bad verdict.

use super::{Health, HealthLevel, MediaKind, SmartData, Temperature, attr};

/// Attributes whose normalized value expresses remaining SSD life, in priority order.
const LIFE_ATTRS: [u8; 6] = [0xE7, 0xA9, 0xCA, 0xE9, 0xB1, 0xAD];

pub fn evaluate(smart: Option<&SmartData>, media: MediaKind, temp: &Temperature) -> Health {
    let mut level = HealthLevel::Good;
    let mut reasons = Vec::new();
    let mut life = None;
    let mut bump = |l: HealthLevel, why: String, level: &mut HealthLevel| {
        if l > *level {
            *level = l;
        }
        reasons.push(why);
    };

    match smart {
        None => {
            return Health {
                level: HealthLevel::Unknown,
                life_percent: None,
                reasons: Vec::new(),
            };
        }
        Some(SmartData::Nvme(n)) => {
            let cw = n.critical_warning;
            if cw & 0x01 != 0 {
                bump(
                    HealthLevel::Bad,
                    "Available spare below threshold".into(),
                    &mut level,
                );
            }
            if cw & 0x02 != 0 {
                bump(
                    HealthLevel::Caution,
                    "Temperature outside safe range".into(),
                    &mut level,
                );
            }
            if cw & 0x04 != 0 {
                bump(
                    HealthLevel::Bad,
                    "NVM subsystem reliability degraded".into(),
                    &mut level,
                );
            }
            if cw & 0x08 != 0 {
                bump(
                    HealthLevel::Bad,
                    "Media placed in read-only mode".into(),
                    &mut level,
                );
            }
            if cw & 0x10 != 0 {
                bump(
                    HealthLevel::Bad,
                    "Volatile memory backup device failed".into(),
                    &mut level,
                );
            }
            if n.spare_threshold > 0 && n.available_spare < n.spare_threshold && cw & 1 == 0 {
                bump(
                    HealthLevel::Bad,
                    format!(
                        "Available spare {}% < threshold {}%",
                        n.available_spare, n.spare_threshold
                    ),
                    &mut level,
                );
            }
            if n.media_errors > 0 {
                bump(
                    HealthLevel::Caution,
                    format!("{} media/data integrity errors", n.media_errors),
                    &mut level,
                );
            }
            let remaining = 100u8.saturating_sub(n.percent_used.min(100));
            life = Some(remaining);
        }
        Some(SmartData::Ata {
            attributes,
            status_ok,
        }) => {
            if *status_ok == Some(false) {
                bump(
                    HealthLevel::Bad,
                    "Drive reports SMART threshold exceeded".into(),
                    &mut level,
                );
            }
            for a in attributes {
                if a.failing() {
                    let l = if a.is_prefailure() {
                        HealthLevel::Bad
                    } else {
                        HealthLevel::Caution
                    };
                    bump(
                        l,
                        format!(
                            "{:02X} {} at {} (threshold {})",
                            a.id,
                            a.name,
                            a.current,
                            a.threshold.unwrap_or(0)
                        ),
                        &mut level,
                    );
                }
            }
            for (id, what) in [
                (0x05, "reallocated sectors"),
                (0xC5, "pending sectors"),
                (0xC6, "uncorrectable sectors"),
            ] {
                if let Some(a) = attr(attributes, id) {
                    let raw = a.raw_lo32() & 0xFFFF;
                    if raw > 0 {
                        bump(HealthLevel::Caution, format!("{raw} {what}"), &mut level);
                    }
                }
            }
            if media != MediaKind::Hdd {
                life = LIFE_ATTRS
                    .iter()
                    .find_map(|&id| attr(attributes, id))
                    .map(|a| a.current.min(100));
            }
        }
    }

    if let Some(l) = life
        && l <= 10
    {
        bump(
            HealthLevel::Caution,
            format!("Only {l}% rated endurance left"),
            &mut level,
        );
    }
    if let (Some(cur), Some(crit)) = (temp.current_c, temp.critical_c)
        && crit > 0
        && cur >= crit
    {
        bump(
            HealthLevel::Caution,
            format!("Temperature {cur} °C at/over critical {crit} °C"),
            &mut level,
        );
    }

    Health {
        level,
        life_percent: life,
        reasons,
    }
}
