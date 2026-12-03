//! ATA IDENTIFY / SMART parsing.

use super::SmartAttribute;

/// Parse the 512-byte SMART READ DATA + READ THRESHOLDS sectors.
pub fn parse_attributes(data: &[u8; 512], thresholds: Option<&[u8; 512]>) -> Vec<SmartAttribute> {
    let mut out = Vec::new();
    for i in 0..30 {
        let o = 2 + i * 12;
        let id = data[o];
        if id == 0 {
            continue;
        }
        let threshold = thresholds.and_then(|t| {
            // Threshold table uses the same slot layout; match by ID to be safe.
            (0..30)
                .map(|j| 2 + j * 12)
                .find(|&p| t[p] == id)
                .map(|p| t[p + 1])
        });
        let mut raw = [0u8; 6];
        raw.copy_from_slice(&data[o + 5..o + 11]);
        out.push(SmartAttribute {
            id,
            name: attribute_name(id),
            flags: u16::from_le_bytes([data[o + 1], data[o + 2]]),
            current: data[o + 3],
            worst: data[o + 4],
            threshold,
            raw,
        });
    }
    out
}

/// Byte-swapped ATA string (words are big-endian pairs).
fn ata_string(id: &[u8; 512], word_start: usize, word_end: usize) -> String {
    let mut s = Vec::new();
    for w in word_start..=word_end {
        s.push(id[w * 2 + 1]);
        s.push(id[w * 2]);
    }
    String::from_utf8_lossy(&s).trim().to_string()
}

fn word(id: &[u8; 512], w: usize) -> u16 {
    u16::from_le_bytes([id[w * 2], id[w * 2 + 1]])
}

#[derive(Debug, Default)]
pub struct Identify {
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub rotation_rpm: Option<u32>,
    pub is_ssd: Option<bool>,
    pub transfer_mode: Option<String>,
    pub features: Vec<&'static str>,
}

pub fn parse_identify(id: &[u8; 512]) -> Identify {
    let mut out = Identify {
        serial: ata_string(id, 10, 19),
        firmware: ata_string(id, 23, 26),
        model: ata_string(id, 27, 46),
        ..Default::default()
    };

    match word(id, 217) {
        1 => {
            out.is_ssd = Some(true);
        }
        r @ 0x0401..=0xFFFE => {
            out.is_ssd = Some(false);
            out.rotation_rpm = Some(r as u32);
        }
        _ => {}
    }

    // SATA capabilities (word 76) and current negotiated speed (word 77 bits 1..3).
    let caps = word(id, 76);
    if caps != 0 && caps != 0xFFFF {
        let gen_name = |g: u16| match g {
            1 => "SATA/150",
            2 => "SATA/300",
            3 => "SATA/600",
            _ => "SATA",
        };
        let max = if caps & (1 << 3) != 0 {
            3
        } else if caps & (1 << 2) != 0 {
            2
        } else if caps & (1 << 1) != 0 {
            1
        } else {
            0
        };
        let cur = (word(id, 77) >> 1) & 0x7;
        if max > 0 {
            out.transfer_mode = Some(if (1..=3).contains(&cur) {
                format!("{} | {}", gen_name(cur), gen_name(max))
            } else {
                gen_name(max).to_string()
            });
        }
        if caps & (1 << 8) != 0 {
            out.features.push("NCQ");
        }
    }

    let cmd1 = word(id, 82);
    let cmd2 = word(id, 83);
    if cmd1 & 1 != 0 {
        out.features.push("S.M.A.R.T.");
    }
    if cmd2 & (1 << 10) != 0 {
        out.features.push("48-bit LBA");
    }
    if cmd2 & (1 << 3) != 0 {
        out.features.push("APM");
    }
    if cmd1 & (1 << 1) != 0 {
        out.features.push("Security");
    }
    if word(id, 169) & 1 != 0 {
        out.features.push("TRIM");
    }
    out
}

/// Size of one unit in the "Total LBAs Written/Read" attributes (F1/F2).
/// Vendors are inconsistent; some well-known families use larger units.
const LBA_UNITS: &[(&str, u64)] = &[
    // SanDisk / WD Blue & Green SSDs report GiB.
    ("SANDISK", 1 << 30),
    ("WDS", 1 << 30),
    ("WD ", 1 << 30),
    // Kingston A400 / UV400 report GiB.
    ("KINGSTON SA400", 1 << 30),
    ("KINGSTON SUV", 1 << 30),
    // Intel SATA SSDs report 32 MiB units.
    ("INTEL SSD", 32 << 20),
];

pub fn lba_unit_bytes(model: &str) -> u64 {
    let m = model.to_ascii_uppercase();
    LBA_UNITS
        .iter()
        .find(|(pat, _)| {
            // Prefixes ending in a space are matched at the start only.
            if pat.ends_with(' ') {
                m.starts_with(pat)
            } else {
                m.contains(pat)
            }
        })
        .map_or(512, |&(_, unit)| unit)
}

pub fn attribute_name(id: u8) -> &'static str {
    match id {
        0x01 => "Read Error Rate",
        0x02 => "Throughput Performance",
        0x03 => "Spin-Up Time",
        0x04 => "Start/Stop Count",
        0x05 => "Reallocated Sectors Count",
        0x06 => "Read Channel Margin",
        0x07 => "Seek Error Rate",
        0x08 => "Seek Time Performance",
        0x09 => "Power-On Hours",
        0x0A => "Spin Retry Count",
        0x0B => "Recalibration Retries",
        0x0C => "Power Cycle Count",
        0x0D => "Soft Read Error Rate",
        0x16 => "Current Helium Level",
        0x17 => "Helium Condition Lower",
        0x18 => "Helium Condition Upper",
        0x64 => "Erase/Program Cycles",
        0x67 => "Translation Table Rebuild",
        0xAA => "Available Reserved Space",
        0xAB => "Program Fail Count",
        0xAC => "Erase Fail Count",
        0xAD => "Wear Leveling Count",
        0xAE => "Unexpected Power Loss Count",
        0xAF => "Power Loss Protection Failure",
        0xA0 => "Uncorrectable Sectors (Online)",
        0xA1 => "Valid Spare Blocks",
        0xA3 => "Initial Invalid Blocks",
        0xA4 => "Total TLC Erase Count",
        0xA5 => "Maximum TLC Erase Count",
        0xA6 => "Minimum TLC Erase Count",
        0xA7 => "Average TLC Erase Count",
        0xA8 => "SATA PHY Error Count",
        0xA9 => "Remaining Life",
        0xB0 => "Erase Fail Count (Chip)",
        0xB1 => "Wear Range Delta / Wear Leveling",
        0xB2 => "Used Reserved Blocks (Chip)",
        0xB3 => "Used Reserved Blocks Total",
        0xB4 => "Unused Reserved Blocks Total",
        0xB5 => "Program Fail Count Total",
        0xB6 => "Erase Fail Count Total",
        0xB7 => "SATA Downshift Errors",
        0xB8 => "End-to-End Error",
        0xBB => "Reported Uncorrectable Errors",
        0xBC => "Command Timeout",
        0xBD => "High Fly Writes",
        0xBE => "Airflow Temperature",
        0xBF => "G-Sense Error Rate",
        0xC0 => "Power-Off Retract Count",
        0xC1 => "Load/Unload Cycle Count",
        0xC2 => "Temperature",
        0xC3 => "Hardware ECC Recovered",
        0xC4 => "Reallocation Event Count",
        0xC5 => "Current Pending Sector Count",
        0xC6 => "Uncorrectable Sector Count",
        0xC7 => "UltraDMA CRC Error Count",
        0xC8 => "Write Error Rate",
        0xCA => "Percent Lifetime Remaining",
        0xCC => "Soft ECC Correction",
        0xCE => "Flying Height",
        0xD2 => "Vibration During Write",
        0xD4 => "Shock During Write",
        0xDC => "Disk Shift",
        0xDD => "G-Sense Error Rate",
        0xDE => "Loaded Hours",
        0xDF => "Load/Unload Retry Count",
        0xE0 => "Load Friction",
        0xE1 => "Load/Unload Cycle Count",
        0xE2 => "Load 'In'-time",
        0xE6 => "GMR Head Amplitude / Drive Life Protection",
        0xE7 => "SSD Life Left",
        0xE8 => "Available Reserved Space",
        0xE9 => "Media Wearout Indicator",
        0xEA => "Average/Max Erase Count",
        0xEB => "Good Block Count",
        0xF0 => "Head Flying Hours",
        0xF1 => "Total Host Writes",
        0xF2 => "Total Host Reads",
        0xF3 => "Total LBAs Written (Expanded)",
        0xF4 => "Total LBAs Read (Expanded)",
        0xF5 => "Remaining Rated Write Endurance",
        0xF6 => "Cumulative Host Sectors Written",
        0xF7 => "Host Program Page Count",
        0xF8 => "Background Program Page Count",
        0xF9 => "NAND Writes (1 GiB)",
        0xFA => "Read Error Retry Rate",
        0xFE => "Free Fall Protection",
        _ => "Vendor Specific",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_attr(b: &mut [u8; 512], slot: usize, id: u8, cur: u8, worst: u8, raw: u64) {
        let o = 2 + slot * 12;
        b[o] = id;
        b[o + 1] = 0x03; // pre-failure | online
        b[o + 3] = cur;
        b[o + 4] = worst;
        b[o + 5..o + 11].copy_from_slice(&raw.to_le_bytes()[..6]);
    }

    #[test]
    fn parses_attributes_with_thresholds() {
        let mut data = [0u8; 512];
        let mut thr = [0u8; 512];
        put_attr(&mut data, 0, 0x05, 100, 100, 0);
        put_attr(&mut data, 1, 0x09, 72, 72, 24_612);
        put_attr(&mut data, 2, 0xCA, 5, 5, 95);
        thr[2] = 0x05;
        thr[3] = 10;
        thr[2 + 24] = 0xCA;
        thr[3 + 24] = 10;
        let attrs = parse_attributes(&data, Some(&thr));
        assert_eq!(attrs.len(), 3);
        assert_eq!(attrs[0].threshold, Some(10));
        assert!(!attrs[0].failing());
        assert_eq!(attrs[1].raw_lo32(), 24_612);
        assert_eq!(attrs[1].threshold, None);
        assert!(attrs[2].failing());
        assert_eq!(attrs[2].name, "Percent Lifetime Remaining");
    }

    #[test]
    fn lba_units_by_model() {
        assert_eq!(lba_unit_bytes("Samsung SSD 870 EVO 1TB"), 512);
        assert_eq!(lba_unit_bytes("WDC WDS500G2B0A-00SM50"), 1 << 30);
        assert_eq!(lba_unit_bytes("SanDisk SDSSDA240G"), 1 << 30);
        assert_eq!(lba_unit_bytes("KINGSTON SA400S37240G"), 1 << 30);
        assert_eq!(lba_unit_bytes("INTEL SSDSC2KW256G8"), 32 << 20);
        // "WD " must be a prefix, not anywhere in the model.
        assert_eq!(lba_unit_bytes("FOO WD 123"), 512);
    }

    #[test]
    fn parses_identify_strings_and_media() {
        let mut id = [0u8; 512];
        let put = |id: &mut [u8; 512], start: usize, s: &str, words: usize| {
            let s = format!("{:<w$}", s, w = words * 2);
            for (i, pair) in s.as_bytes().chunks(2).enumerate() {
                id[(start + i) * 2] = pair[1];
                id[(start + i) * 2 + 1] = pair[0];
            }
        };
        put(&mut id, 27, "ST1000DX001-1NS162", 20);
        put(&mut id, 10, "Z4YCRE8E", 10);
        put(&mut id, 23, "CC41", 4);
        id[217 * 2..217 * 2 + 2].copy_from_slice(&7200u16.to_le_bytes());
        id[76 * 2] = 0b1110; // SATA gen 1-3
        id[77 * 2] = 3 << 1; // current gen 3
        let p = parse_identify(&id);
        assert_eq!(p.model, "ST1000DX001-1NS162");
        assert_eq!(p.serial, "Z4YCRE8E");
        assert_eq!(p.firmware, "CC41");
        assert_eq!(p.rotation_rpm, Some(7200));
        assert_eq!(p.is_ssd, Some(false));
        assert_eq!(p.transfer_mode.as_deref(), Some("SATA/600 | SATA/600"));
    }
}
