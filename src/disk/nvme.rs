//! NVMe Identify Controller and SMART / Health Information log parsing.

use super::NvmeHealthLog;

fn u128_at(b: &[u8], o: usize) -> u128 {
    let mut a = [0u8; 16];
    a.copy_from_slice(&b[o..o + 16]);
    u128::from_le_bytes(a)
}

fn kelvin_to_c(k: u16) -> Option<i32> {
    (k != 0).then(|| k as i32 - 273)
}

pub fn parse_health_log(b: &[u8]) -> Option<NvmeHealthLog> {
    if b.len() < 512 {
        return None;
    }
    let mut sensors = Vec::new();
    for i in 0..8 {
        let o = 200 + i * 2;
        if let Some(c) = kelvin_to_c(u16::from_le_bytes([b[o], b[o + 1]])) {
            sensors.push(c);
        }
    }
    Some(NvmeHealthLog {
        critical_warning: b[0],
        temperature_c: kelvin_to_c(u16::from_le_bytes([b[1], b[2]])),
        available_spare: b[3],
        spare_threshold: b[4],
        percent_used: b[5],
        data_units_read: u128_at(b, 32),
        data_units_written: u128_at(b, 48),
        host_read_commands: u128_at(b, 64),
        host_write_commands: u128_at(b, 80),
        controller_busy_minutes: u128_at(b, 96),
        power_cycles: u128_at(b, 112),
        power_on_hours: u128_at(b, 128),
        unsafe_shutdowns: u128_at(b, 144),
        media_errors: u128_at(b, 160),
        error_log_entries: u128_at(b, 176),
        warning_temp_minutes: u32::from_le_bytes(b[192..196].try_into().unwrap()),
        critical_temp_minutes: u32::from_le_bytes(b[196..200].try_into().unwrap()),
        temp_sensors_c: sensors,
    })
}

#[derive(Debug, Default)]
pub struct IdentifyController {
    pub serial: String,
    pub model: String,
    pub firmware: String,
    pub version: Option<String>,
    pub warning_temp_c: Option<i32>,
    pub critical_temp_c: Option<i32>,
    pub features: Vec<&'static str>,
}

fn ascii(b: &[u8]) -> String {
    String::from_utf8_lossy(b)
        .trim()
        .trim_matches('\0')
        .trim()
        .to_string()
}

pub fn parse_identify_controller(b: &[u8]) -> Option<IdentifyController> {
    if b.len() < 4096 {
        return None;
    }
    let ver = u32::from_le_bytes(b[80..84].try_into().unwrap());
    let version = (ver != 0).then(|| {
        let tert = ver & 0xFF;
        let minor = (ver >> 8) & 0xFF;
        let major = ver >> 16;
        if tert == 0 {
            format!("NVMe {major}.{minor}")
        } else {
            format!("NVMe {major}.{minor}.{tert}")
        }
    });
    let oncs = u16::from_le_bytes([b[520], b[521]]);
    let vwc = b[525];
    let oacs = u16::from_le_bytes([b[256], b[257]]);
    let mut features = vec!["S.M.A.R.T."];
    if oncs & (1 << 2) != 0 {
        features.push("TRIM");
    }
    if vwc & 1 != 0 {
        features.push("Volatile Write Cache");
    }
    if oacs & (1 << 2) != 0 {
        features.push("Firmware Update");
    }
    if oacs & (1 << 1) != 0 {
        features.push("Format NVM");
    }
    if oacs & 1 != 0 {
        features.push("Security");
    }
    Some(IdentifyController {
        serial: ascii(&b[4..24]),
        model: ascii(&b[24..64]),
        firmware: ascii(&b[64..72]),
        version,
        warning_temp_c: kelvin_to_c(u16::from_le_bytes([b[266], b[267]])),
        critical_temp_c: kelvin_to_c(u16::from_le_bytes([b[268], b[269]])),
        features,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_health_log() {
        let mut b = [0u8; 512];
        b[0] = 0x00;
        b[1..3].copy_from_slice(&306u16.to_le_bytes()); // 33 °C
        b[3] = 100;
        b[4] = 10;
        b[5] = 8;
        b[48..64].copy_from_slice(&164_244_174u128.to_le_bytes());
        b[128..144].copy_from_slice(&12_739u128.to_le_bytes());
        b[200..202].copy_from_slice(&341u16.to_le_bytes()); // sensor 1: 68 °C
        let log = parse_health_log(&b).unwrap();
        assert_eq!(log.temperature_c, Some(33));
        assert_eq!(log.available_spare, 100);
        assert_eq!(log.percent_used, 8);
        assert_eq!(log.data_units_written, 164_244_174);
        assert_eq!(log.power_on_hours, 12_739);
        assert_eq!(log.temp_sensors_c, vec![68]);
    }

    #[test]
    fn rejects_short_buffers() {
        assert!(parse_health_log(&[0u8; 100]).is_none());
        assert_eq!(parse_health_log(&[0u8; 512]).unwrap().temperature_c, None);
        assert!(parse_identify_controller(&[0u8; 512]).is_none());
    }

    #[test]
    fn parses_identify_controller() {
        let mut b = vec![0u8; 4096];
        b[4..24].copy_from_slice(b"50026B76860BA61B    ");
        b[24..64].copy_from_slice(format!("{:<40}", "KINGSTON SKC3000S1024G").as_bytes());
        b[64..72].copy_from_slice(b"EIFK31.6");
        b[80..84].copy_from_slice(&0x0001_0400u32.to_le_bytes());
        b[520] = 1 << 2; // ONCS: Dataset Management (TRIM)
        let id = parse_identify_controller(&b).unwrap();
        assert_eq!(id.model, "KINGSTON SKC3000S1024G");
        assert_eq!(id.serial, "50026B76860BA61B");
        assert_eq!(id.firmware, "EIFK31.6");
        assert_eq!(id.version.as_deref(), Some("NVMe 1.4"));
        assert!(id.features.contains(&"TRIM"));
    }
}
