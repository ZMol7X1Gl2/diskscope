//! Disk data model and the platform scan entry point.

pub mod ata;
pub mod health;
pub mod nvme;
pub mod parse;
#[cfg(windows)]
mod win;

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthLevel {
    Good,
    Unknown,
    Caution,
    Bad,
}

impl HealthLevel {
    pub fn label(self) -> &'static str {
        match self {
            HealthLevel::Good => "Good",
            HealthLevel::Caution => "Caution",
            HealthLevel::Bad => "Bad",
            HealthLevel::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Health {
    pub level: HealthLevel,
    /// Estimated remaining life in percent (SSDs only, when the drive reports it).
    pub life_percent: Option<u8>,
    /// Human readable reasons for the verdict (empty when everything is fine).
    pub reasons: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Ssd,
    Hdd,
    Unknown,
}

impl fmt::Display for MediaKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MediaKind::Ssd => "SSD",
            MediaKind::Hdd => "HDD",
            MediaKind::Unknown => "Unknown media",
        })
    }
}

#[derive(Clone, Debug)]
pub struct SmartAttribute {
    pub id: u8,
    pub name: &'static str,
    pub flags: u16,
    pub current: u8,
    pub worst: u8,
    pub threshold: Option<u8>,
    pub raw: [u8; 6],
}

impl SmartAttribute {
    pub fn raw_u64(&self) -> u64 {
        let mut v = 0u64;
        for (i, b) in self.raw.iter().enumerate() {
            v |= (*b as u64) << (8 * i);
        }
        v
    }
    /// Lower 32 bits – what most vendors use for counters such as power-on hours.
    pub fn raw_lo32(&self) -> u64 {
        u32::from_le_bytes([self.raw[0], self.raw[1], self.raw[2], self.raw[3]]) as u64
    }
    pub fn is_prefailure(&self) -> bool {
        self.flags & 1 != 0
    }
    /// Normalized value has dropped to (or below) the vendor threshold.
    pub fn failing(&self) -> bool {
        matches!(self.threshold, Some(t) if t > 0 && self.current <= t && self.current != 0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct NvmeHealthLog {
    pub critical_warning: u8,
    pub temperature_c: Option<i32>,
    pub available_spare: u8,
    pub spare_threshold: u8,
    pub percent_used: u8,
    pub data_units_read: u128,
    pub data_units_written: u128,
    pub host_read_commands: u128,
    pub host_write_commands: u128,
    pub controller_busy_minutes: u128,
    pub power_cycles: u128,
    pub power_on_hours: u128,
    pub unsafe_shutdowns: u128,
    pub media_errors: u128,
    pub error_log_entries: u128,
    pub warning_temp_minutes: u32,
    pub critical_temp_minutes: u32,
    pub temp_sensors_c: Vec<i32>,
}

/// Why S.M.A.R.T. data could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmartUnavailable {
    NeedsAdmin,
    UsbBridge,
    NoData,
    Unsupported(&'static str),
}

impl fmt::Display for SmartUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SmartUnavailable::NeedsAdmin => {
                f.write_str("Administrator rights are required to read S.M.A.R.T. data")
            }
            SmartUnavailable::UsbBridge => {
                f.write_str("S.M.A.R.T. is not available through this USB bridge")
            }
            SmartUnavailable::NoData => f.write_str("Drive did not return S.M.A.R.T. data"),
            SmartUnavailable::Unsupported(bus) => {
                write!(f, "S.M.A.R.T. is not supported on {bus} devices")
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum SmartData {
    Ata {
        attributes: Vec<SmartAttribute>,
        /// Result of SMART RETURN STATUS (`Some(false)` = threshold exceeded).
        status_ok: Option<bool>,
    },
    Nvme(NvmeHealthLog),
}

#[derive(Clone, Debug)]
pub struct Volume {
    pub letter: char,
    pub label: String,
    pub file_system: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct Partition {
    pub number: u32,
    pub offset: u64,
    pub length: u64,
    pub kind: String,
    pub name: String,
    pub volume: Option<Volume>,
}

#[derive(Clone, Debug, Default)]
pub struct Temperature {
    pub current_c: Option<i32>,
    pub warning_c: Option<i32>,
    pub critical_c: Option<i32>,
}

/// Limits used when the drive does not report its own.
pub const FALLBACK_WARNING_C: i32 = 55;
pub const FALLBACK_CRITICAL_C: i32 = 70;

impl Temperature {
    /// Effective (warning, critical) limits: the drive's own when plausible,
    /// otherwise conservative defaults.
    pub fn limits(&self) -> (i32, i32) {
        let sane = |v: Option<i32>| v.filter(|&t| t > 30 && t < 150);
        let crit = sane(self.critical_c).unwrap_or(FALLBACK_CRITICAL_C);
        let warn = sane(self.warning_c)
            .filter(|&w| w <= crit)
            .unwrap_or(FALLBACK_WARNING_C.min(crit));
        (warn, crit)
    }

    /// Good below the warning limit, Caution from warning, Bad from critical.
    /// This single rule drives both the colours and the health verdict.
    pub fn level(&self) -> Option<HealthLevel> {
        let cur = self.current_c?;
        let (warn, crit) = self.limits();
        Some(if cur >= crit {
            HealthLevel::Bad
        } else if cur >= warn {
            HealthLevel::Caution
        } else {
            HealthLevel::Good
        })
    }
}

#[derive(Clone, Debug)]
pub struct Disk {
    pub index: u32,
    pub model: String,
    pub vendor: String,
    pub serial: String,
    pub firmware: String,
    pub bus: String,
    pub media: MediaKind,
    pub removable: bool,
    pub size_bytes: u64,
    pub bytes_per_sector: u32,
    pub rotation_rpm: Option<u32>,
    pub transfer_mode: Option<String>,
    pub features: Vec<&'static str>,
    pub partition_style: String,
    pub partitions: Vec<Partition>,
    pub temperature: Temperature,
    pub smart: Option<SmartData>,
    /// Why SMART data is missing, when it is.
    pub smart_error: Option<SmartUnavailable>,
    pub health: Health,
    /// The drive was in standby, so SMART/temperature were not read again to
    /// avoid spinning it up; the values shown come from the previous scan.
    pub asleep: bool,
}

impl Disk {
    pub fn power_on_hours(&self) -> Option<u64> {
        match &self.smart {
            Some(SmartData::Nvme(n)) => Some(n.power_on_hours as u64),
            Some(SmartData::Ata { attributes, .. }) => attr(attributes, 0x09).map(|a| a.raw_lo32()),
            None => None,
        }
    }
    pub fn power_cycles(&self) -> Option<u64> {
        match &self.smart {
            Some(SmartData::Nvme(n)) => Some(n.power_cycles as u64),
            Some(SmartData::Ata { attributes, .. }) => attr(attributes, 0x0C).map(|a| a.raw_lo32()),
            None => None,
        }
    }
    pub fn unsafe_shutdowns(&self) -> Option<u64> {
        match &self.smart {
            Some(SmartData::Nvme(n)) => Some(n.unsafe_shutdowns as u64),
            Some(SmartData::Ata { attributes, .. }) => attr(attributes, 0xC0)
                .or_else(|| attr(attributes, 0xAE))
                .map(|a| a.raw_lo32()),
            None => None,
        }
    }
    /// (bytes read, bytes written) by the host, when the drive reports them.
    pub fn host_io_bytes(&self) -> (Option<u128>, Option<u128>) {
        match &self.smart {
            Some(SmartData::Nvme(n)) => (
                Some(n.data_units_read * 512_000),
                Some(n.data_units_written * 512_000),
            ),
            // HDD vendors use these counters inconsistently (often not LBAs), so
            // only derive totals for SSDs; raw values stay visible in the table.
            Some(SmartData::Ata { attributes, .. }) if self.media == MediaKind::Ssd => {
                let unit = ata::lba_unit_bytes(&self.model) as u128;
                (
                    attr(attributes, 0xF2).map(|a| a.raw_u64() as u128 * unit),
                    attr(attributes, 0xF1)
                        .map(|a| a.raw_u64() as u128 * unit)
                        .or_else(|| attr(attributes, 0xF6).map(|a| a.raw_u64() as u128 * 512)),
                )
            }
            Some(SmartData::Ata { .. }) => (None, None),
            None => (None, None),
        }
    }
}

pub fn attr(attrs: &[SmartAttribute], id: u8) -> Option<&SmartAttribute> {
    attrs.iter().find(|a| a.id == id)
}

#[derive(Clone, Debug)]
pub struct ScanResult {
    pub disks: Vec<Disk>,
    pub elevated: bool,
    pub errors: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ScanOptions {
    /// Read SMART data even from drives that are in standby (spinning them up).
    /// Without this, sleeping drives keep the readings from `previous`.
    pub wake_sleeping: bool,
}

pub fn scan(opts: ScanOptions, previous: Option<&ScanResult>) -> ScanResult {
    #[cfg(windows)]
    {
        win::scan(opts, previous)
    }
    #[cfg(not(windows))]
    {
        let _ = (opts, previous);
        ScanResult {
            disks: Vec::new(),
            elevated: false,
            errors: vec!["Only Windows is supported right now".into()],
        }
    }
}

pub fn is_elevated() -> bool {
    #[cfg(windows)]
    {
        win::is_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Relaunch the current executable with UAC elevation. Returns true if the new
/// process was started.
pub fn relaunch_elevated() -> bool {
    #[cfg(windows)]
    {
        win::relaunch_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn format_bytes(bytes: u128) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

pub fn format_hours(hours: u64) -> String {
    let days = hours / 24;
    if days >= 365 {
        format!("{hours} h ({:.1} years)", hours as f64 / 8766.0)
    } else if days > 0 {
        format!("{hours} h ({days} days)")
    } else {
        format!("{hours} h")
    }
}

pub fn group_digits(v: u128) -> String {
    let s = v.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn temp_str(t: Option<i32>) -> String {
    t.map_or("—".into(), |t| format!("{t} °C"))
}

/// Rows of the NVMe SMART / Health Information log, shared by the GUI table and
/// the text report. The level, when present, colours the row.
pub fn nvme_rows(n: &NvmeHealthLog) -> Vec<(&'static str, String, Option<HealthLevel>)> {
    let ok_if = |good: bool, bad: HealthLevel| Some(if good { HealthLevel::Good } else { bad });
    let units = |u: u128| format!("{} ({})", group_digits(u), format_bytes(u * 512_000));
    let mut rows = vec![
        (
            "Critical warning",
            format!("0x{:02X}", n.critical_warning),
            ok_if(n.critical_warning == 0, HealthLevel::Bad),
        ),
        ("Composite temperature", temp_str(n.temperature_c), None),
        (
            "Available spare",
            format!("{}%", n.available_spare),
            ok_if(n.available_spare >= n.spare_threshold, HealthLevel::Bad),
        ),
        (
            "Available spare threshold",
            format!("{}%", n.spare_threshold),
            None,
        ),
        (
            "Percentage used",
            format!("{}%", n.percent_used),
            ok_if(n.percent_used < 90, HealthLevel::Caution),
        ),
        ("Data units read", units(n.data_units_read), None),
        ("Data units written", units(n.data_units_written), None),
        (
            "Host read commands",
            group_digits(n.host_read_commands),
            None,
        ),
        (
            "Host write commands",
            group_digits(n.host_write_commands),
            None,
        ),
        (
            "Controller busy time",
            format!("{} min", group_digits(n.controller_busy_minutes)),
            None,
        ),
        ("Power cycles", group_digits(n.power_cycles), None),
        (
            "Power-on hours",
            format_hours(n.power_on_hours as u64),
            None,
        ),
        ("Unsafe shutdowns", group_digits(n.unsafe_shutdowns), None),
        (
            "Media and data integrity errors",
            group_digits(n.media_errors),
            ok_if(n.media_errors == 0, HealthLevel::Caution),
        ),
        (
            "Error information log entries",
            group_digits(n.error_log_entries),
            None,
        ),
        (
            "Warning temperature time",
            format!("{} min", n.warning_temp_minutes),
            None,
        ),
        (
            "Critical temperature time",
            format!("{} min", n.critical_temp_minutes),
            None,
        ),
    ];
    const SENSORS: [&str; 8] = [
        "Temperature sensor 1",
        "Temperature sensor 2",
        "Temperature sensor 3",
        "Temperature sensor 4",
        "Temperature sensor 5",
        "Temperature sensor 6",
        "Temperature sensor 7",
        "Temperature sensor 8",
    ];
    for (name, t) in SENSORS.iter().zip(&n.temp_sensors_c) {
        rows.push((name, format!("{t} °C"), None));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_digits() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1_000), "1,000");
        assert_eq!(group_digits(164_244_174), "164,244,174");
    }

    #[test]
    fn temperature_limits_and_levels() {
        let t = |cur, warn, crit| Temperature {
            current_c: Some(cur),
            warning_c: warn,
            critical_c: crit,
        };
        // Drive-reported limits win.
        assert_eq!(t(40, Some(83), Some(85)).limits(), (83, 85));
        assert_eq!(
            t(84, Some(83), Some(85)).level(),
            Some(HealthLevel::Caution)
        );
        assert_eq!(t(85, Some(83), Some(85)).level(), Some(HealthLevel::Bad));
        // Missing or implausible limits fall back to defaults.
        assert_eq!(t(40, None, None).limits(), (55, 70));
        assert_eq!(t(40, Some(0), Some(-1)).limits(), (55, 70));
        assert_eq!(t(54, None, None).level(), Some(HealthLevel::Good));
        assert_eq!(t(55, None, None).level(), Some(HealthLevel::Caution));
        // Warning above critical is ignored.
        assert_eq!(t(40, Some(90), Some(60)).limits(), (55, 60));
        assert_eq!(Temperature::default().level(), None);
    }

    #[test]
    fn nvme_rows_handle_missing_temperature() {
        let log = NvmeHealthLog {
            temp_sensors_c: vec![41, 52],
            ..Default::default()
        };
        let rows = nvme_rows(&log);
        let temp = rows
            .iter()
            .find(|r| r.0 == "Composite temperature")
            .unwrap();
        assert_eq!(temp.1, "—");
        assert_eq!(rows.last().unwrap().0, "Temperature sensor 2");
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(240_057_409_536), "240 GB");
        assert_eq!(format_bytes(84_093_017_088_000), "84.1 TB");
    }

    #[test]
    fn nvme_health_verdicts() {
        let temp = Temperature::default();
        let mut log = NvmeHealthLog {
            available_spare: 100,
            spare_threshold: 10,
            percent_used: 8,
            ..Default::default()
        };
        let h = health::evaluate(Some(&SmartData::Nvme(log.clone())), MediaKind::Ssd, &temp);
        assert_eq!(h.level, HealthLevel::Good);
        assert_eq!(h.life_percent, Some(92));

        log.media_errors = 3;
        let h = health::evaluate(Some(&SmartData::Nvme(log.clone())), MediaKind::Ssd, &temp);
        assert_eq!(h.level, HealthLevel::Caution);

        log.critical_warning = 0x08;
        let h = health::evaluate(Some(&SmartData::Nvme(log)), MediaKind::Ssd, &temp);
        assert_eq!(h.level, HealthLevel::Bad);
    }

    #[test]
    fn missing_smart_is_unknown() {
        let h = health::evaluate(None, MediaKind::Hdd, &Temperature::default());
        assert_eq!(h.level, HealthLevel::Unknown);
    }
}
