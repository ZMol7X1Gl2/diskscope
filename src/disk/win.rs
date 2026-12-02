//! Windows backend: raw DeviceIoControl queries against \\.\PhysicalDriveN.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, GetVolumeInformationW, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use super::{
    Disk, MediaKind, Partition, ScanResult, SmartData, Temperature, Volume, ata, health, nvme,
};

// IOCTL codes (winioctl.h / ntddscsi.h / ntddvol.h).
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
const IOCTL_DISK_GET_DRIVE_LAYOUT_EX: u32 = 0x0007_0050;
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
const SMART_SEND_DRIVE_COMMAND: u32 = 0x0007_C084;
const SMART_RCV_DRIVE_DATA: u32 = 0x0007_C088;
const IOCTL_ATA_PASS_THROUGH: u32 = 0x0004_D02C;

// STORAGE_PROPERTY_ID
const STORAGE_DEVICE_PROPERTY: u32 = 0;
const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;
const STORAGE_DEVICE_TRIM_PROPERTY: u32 = 8;
const STORAGE_ADAPTER_PROTOCOL_SPECIFIC_PROPERTY: u32 = 49;
const STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY: u32 = 50;
const STORAGE_DEVICE_TEMPERATURE_PROPERTY: u32 = 52;

const PROTOCOL_TYPE_NVME: u32 = 3;
const NVME_DATA_TYPE_IDENTIFY: u32 = 1;
const NVME_DATA_TYPE_LOG_PAGE: u32 = 2;

const BUS_TYPE_NVME: u32 = 17;
const BUS_TYPE_SATA: u32 = 11;
const BUS_TYPE_ATA: u32 = 3;

struct Handle(HANDLE);

impl Handle {
    fn open(path: &str, access: u32) -> Option<Handle> {
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        (h != INVALID_HANDLE_VALUE && !h.is_null()).then_some(Handle(h))
    }

    /// Issue an IOCTL; returns the number of bytes written to `out`.
    fn ioctl(&self, code: u32, input: &[u8], out: &mut [u8]) -> Option<usize> {
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                code,
                if input.is_empty() {
                    null()
                } else {
                    input.as_ptr() as *const c_void
                },
                input.len() as u32,
                if out.is_empty() {
                    null_mut()
                } else {
                    out.as_mut_ptr() as *mut c_void
                },
                out.len() as u32,
                &mut returned,
                null_mut(),
            )
        };
        (ok != 0).then_some(returned as usize)
    }

    /// In-place IOCTL (same buffer for input and output), as required by
    /// protocol-specific queries and ATA pass-through.
    fn ioctl_inplace(&self, code: u32, buf: &mut [u8]) -> Option<usize> {
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                code,
                buf.as_ptr() as *const c_void,
                buf.len() as u32,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut returned,
                null_mut(),
            )
        };
        (ok != 0).then_some(returned as usize)
    }

    fn query_property(&self, property: u32, out: &mut [u8]) -> Option<usize> {
        // STORAGE_PROPERTY_QUERY { PropertyId, QueryType = PropertyStandardQuery, AdditionalParameters[1] }
        let mut q = [0u8; 12];
        q[0..4].copy_from_slice(&property.to_le_bytes());
        self.ioctl(IOCTL_STORAGE_QUERY_PROPERTY, &q, out)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn c_string_at(b: &[u8], offset: u32) -> String {
    let o = offset as usize;
    if o == 0 || o >= b.len() {
        return String::new();
    }
    let end = b[o..]
        .iter()
        .position(|&c| c == 0)
        .map_or(b.len(), |p| o + p);
    String::from_utf8_lossy(&b[o..end]).trim().to_string()
}

fn bus_name(bus: u32) -> &'static str {
    match bus {
        1 => "SCSI",
        2 => "ATAPI",
        3 => "ATA",
        4 => "IEEE 1394",
        5 => "SSA",
        6 => "Fibre Channel",
        7 => "USB",
        8 => "RAID",
        9 => "iSCSI",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        14 => "Virtual",
        15 => "File-backed Virtual",
        16 => "Storage Spaces",
        17 => "NVMe",
        18 => "SCM",
        19 => "UFS",
        _ => "Unknown",
    }
}

pub fn is_elevated() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let exe: Vec<u16> = exe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain(Some(0)).collect();
    let r = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            exe.as_ptr(),
            null(),
            null(),
            windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        )
    };
    r as usize > 32
}

pub fn scan() -> ScanResult {
    let elevated = is_elevated();
    let mut errors = Vec::new();
    let volumes = enumerate_volumes();
    let mut disks = Vec::new();
    let mut misses = 0;
    for index in 0..64u32 {
        let path = format!(r"\\.\PhysicalDrive{index}");
        // Read/write access is needed for SMART pass-through; fall back to a
        // query-only handle when not elevated.
        let rw = Handle::open(&path, GENERIC_READ | GENERIC_WRITE);
        let h = match rw {
            Some(h) => (h, true),
            None => match Handle::open(&path, 0) {
                Some(h) => (h, false),
                None => {
                    misses += 1;
                    if misses > 8 {
                        break;
                    }
                    continue;
                }
            },
        };
        misses = 0;
        match read_disk(index, &h.0, h.1, &volumes) {
            Some(d) => disks.push(d),
            None => errors.push(format!(
                "PhysicalDrive{index}: could not read device descriptor"
            )),
        }
    }
    ScanResult {
        disks,
        elevated,
        errors,
    }
}

fn read_disk(index: u32, h: &Handle, rw: bool, volumes: &[(u32, u64, Volume)]) -> Option<Disk> {
    // --- STORAGE_DEVICE_DESCRIPTOR ---
    let mut buf = vec![0u8; 4096];
    let n = h.query_property(STORAGE_DEVICE_PROPERTY, &mut buf)?;
    if n < 36 {
        return None;
    }
    let d = &buf[..n];
    let removable = d[10] != 0;
    let mut vendor = c_string_at(d, u32_at(d, 12));
    let mut model = c_string_at(d, u32_at(d, 16));
    let mut firmware = c_string_at(d, u32_at(d, 20));
    let mut serial = c_string_at(d, u32_at(d, 24));
    let bus_type = u32_at(d, 28);
    if !vendor.is_empty() && !model.starts_with(&vendor) && vendor != "NVMe" && vendor != "ATA" {
        model = format!("{vendor} {model}");
    }
    if vendor == "NVMe" || vendor == "ATA" {
        vendor.clear();
    }

    // --- media type ---
    let mut media = MediaKind::Unknown;
    let mut small = [0u8; 64];
    if h.query_property(STORAGE_DEVICE_SEEK_PENALTY_PROPERTY, &mut small)
        .is_some_and(|n| n >= 9)
    {
        media = if small[8] != 0 {
            MediaKind::Hdd
        } else {
            MediaKind::Ssd
        };
    }
    let mut features: Vec<&'static str> = Vec::new();
    let mut trim = false;
    if h.query_property(STORAGE_DEVICE_TRIM_PROPERTY, &mut small)
        .is_some_and(|n| n >= 9)
    {
        trim = small[8] != 0;
    }

    // --- geometry / size ---
    let mut geo = [0u8; 256];
    let (mut size_bytes, mut bytes_per_sector) = (0u64, 512u32);
    if h.ioctl(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], &mut geo)
        .is_some_and(|n| n >= 32)
    {
        bytes_per_sector = u32_at(&geo, 20);
        size_bytes = u64_at(&geo, 24);
    }

    // --- temperature ---
    let mut temperature = read_temperature(h);

    // --- SMART ---
    let mut smart = None;
    let mut smart_error = None;
    let mut rotation_rpm = None;
    let mut transfer_mode = None;
    if bus_type == BUS_TYPE_NVME {
        if let Some(id) = nvme_query(h, NVME_DATA_TYPE_IDENTIFY, 1, 0, 4096)
            .and_then(|b| nvme::parse_identify_controller(&b))
        {
            if !id.model.is_empty() {
                model = id.model;
            }
            if !id.serial.is_empty() {
                serial = id.serial;
            }
            if !id.firmware.is_empty() {
                firmware = id.firmware;
            }
            transfer_mode = id.version;
            features.extend(id.features);
            temperature.warning_c = temperature.warning_c.or(id.warning_temp_c);
            temperature.critical_c = temperature.critical_c.or(id.critical_temp_c);
        }
        match nvme_query(h, NVME_DATA_TYPE_LOG_PAGE, 2, 0, 512)
            .and_then(|b| nvme::parse_health_log(&b))
        {
            Some(log) => {
                if temperature.current_c.is_none() && log.temperature_c != 0 {
                    temperature.current_c = Some(log.temperature_c);
                }
                smart = Some(SmartData::Nvme(log));
            }
            None => smart_error = Some(not_available_reason(rw)),
        }
        media = MediaKind::Ssd;
    } else if matches!(bus_type, BUS_TYPE_SATA | BUS_TYPE_ATA) || rw {
        if !rw {
            smart_error = Some(not_available_reason(false));
        } else {
            let target = u8::try_from(index).unwrap_or(0);
            if let Some(id) = ata_read(h, target, 0xEC, 0) {
                let id = ata::parse_identify(&id);
                if !id.model.is_empty() {
                    model = id.model;
                }
                if !id.serial.is_empty() {
                    serial = id.serial;
                }
                if !id.firmware.is_empty() {
                    firmware = id.firmware;
                }
                rotation_rpm = id.rotation_rpm;
                match id.is_ssd {
                    Some(true) => media = MediaKind::Ssd,
                    Some(false) => media = MediaKind::Hdd,
                    None => {}
                }
                transfer_mode = id.transfer_mode;
                features.extend(id.features);
            }
            match ata_read(h, target, 0xB0, 0xD0) {
                Some(values) => {
                    let thresholds = ata_read(h, target, 0xB0, 0xD1);
                    let attributes = ata::parse_attributes(&values, thresholds.as_ref());
                    let status_ok = smart_return_status(h, target);
                    if temperature.current_c.is_none() {
                        temperature.current_c = super::attr(&attributes, 0xC2)
                            .or_else(|| super::attr(&attributes, 0xBE))
                            .map(|a| a.raw[0] as i32)
                            .filter(|&t| t > 0 && t < 120);
                    }
                    smart = Some(SmartData::Ata {
                        attributes,
                        status_ok,
                    });
                }
                None => {
                    smart_error = Some(if bus_type == 7 {
                        "S.M.A.R.T. is not available through this USB bridge".into()
                    } else {
                        "Drive did not return S.M.A.R.T. data".into()
                    })
                }
            }
        }
    } else {
        smart_error = Some(format!(
            "S.M.A.R.T. is not supported on {} devices",
            bus_name(bus_type)
        ));
    }
    if trim && !features.contains(&"TRIM") {
        features.push("TRIM");
    }

    // --- partitions ---
    let (partition_style, partitions) = read_layout(h, index, volumes);

    let health = health::evaluate(smart.as_ref(), media, &temperature);
    Some(Disk {
        index,
        model,
        vendor,
        serial,
        firmware,
        bus: bus_name(bus_type).to_string(),
        media,
        removable,
        size_bytes,
        bytes_per_sector,
        rotation_rpm,
        transfer_mode,
        features,
        partition_style,
        partitions,
        temperature,
        smart,
        smart_error,
        health,
    })
}

fn not_available_reason(rw: bool) -> String {
    if rw {
        "Drive did not return S.M.A.R.T. data".into()
    } else {
        "Administrator rights are required to read S.M.A.R.T. data".into()
    }
}

fn read_temperature(h: &Handle) -> Temperature {
    let mut b = [0u8; 512];
    let mut t = Temperature::default();
    let Some(n) = h.query_property(STORAGE_DEVICE_TEMPERATURE_PROPERTY, &mut b) else {
        return t;
    };
    if n < 24 {
        return t;
    }
    let crit = u16_at(&b, 8) as i16;
    let warn = u16_at(&b, 10) as i16;
    let count = u16_at(&b, 12) as usize;
    if crit > 0 {
        t.critical_c = Some(crit as i32);
    }
    if warn > 0 {
        t.warning_c = Some(warn as i32);
    }
    // First STORAGE_TEMPERATURE_INFO entry (index 0 = composite / device temperature).
    if count > 0 && n >= 24 + 16 {
        let temp = u16_at(&b, 26) as i16;
        if temp > -60 && temp < 150 && temp != 0 {
            t.current_c = Some(temp as i32);
        }
    }
    t
}

/// Query NVMe data through STORAGE_PROTOCOL_SPECIFIC_DATA (stornvme.sys).
fn nvme_query(
    h: &Handle,
    data_type: u32,
    value: u32,
    sub_value: u32,
    len: usize,
) -> Option<Vec<u8>> {
    const HDR: usize = 8; // PropertyId + QueryType
    const PSD: usize = 40; // sizeof(STORAGE_PROTOCOL_SPECIFIC_DATA)
    for property in [
        STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY,
        STORAGE_ADAPTER_PROTOCOL_SPECIFIC_PROPERTY,
    ] {
        let mut buf = vec![0u8; HDR + PSD + len];
        buf[0..4].copy_from_slice(&property.to_le_bytes());
        let p = HDR;
        buf[p..p + 4].copy_from_slice(&PROTOCOL_TYPE_NVME.to_le_bytes());
        buf[p + 4..p + 8].copy_from_slice(&data_type.to_le_bytes());
        buf[p + 8..p + 12].copy_from_slice(&value.to_le_bytes());
        buf[p + 12..p + 16].copy_from_slice(&sub_value.to_le_bytes());
        buf[p + 16..p + 20].copy_from_slice(&(PSD as u32).to_le_bytes());
        buf[p + 20..p + 24].copy_from_slice(&(len as u32).to_le_bytes());
        if data_type == NVME_DATA_TYPE_LOG_PAGE {
            // ProtocolDataRequestSubValue2 (NSID high) left 0; global log page.
            buf[p + 28..p + 32].copy_from_slice(&0u32.to_le_bytes());
        }
        let Some(n) = h.ioctl_inplace(IOCTL_STORAGE_QUERY_PROPERTY, &mut buf) else {
            continue;
        };
        // Output: STORAGE_PROTOCOL_DATA_DESCRIPTOR { Version, Size, ProtocolSpecificData }
        if n < HDR + PSD {
            continue;
        }
        let off = u32_at(&buf, HDR + 16) as usize;
        let dlen = u32_at(&buf, HDR + 20) as usize;
        let start = HDR + off;
        if dlen == 0 || start + dlen.min(len) > buf.len() {
            continue;
        }
        let mut data = buf[start..start + dlen.min(len)].to_vec();
        data.resize(len, 0);
        return Some(data);
    }
    None
}

/// Read a 512-byte ATA sector-sized response (IDENTIFY or SMART READ DATA/THRESHOLDS).
/// Tries the legacy SMART IOCTL first and then generic ATA pass-through.
fn ata_read(h: &Handle, target: u8, command: u8, feature: u8) -> Option<[u8; 512]> {
    smart_rcv(h, target, command, feature).or_else(|| ata_pass_through(h, command, feature))
}

fn ide_regs(command: u8, feature: u8, target: u8) -> [u8; 8] {
    let smart = command == 0xB0;
    [
        feature,
        1,
        1,
        if smart { 0x4F } else { 0 },
        if smart { 0xC2 } else { 0 },
        0xA0 | ((target & 1) << 4),
        command,
        0,
    ]
}

fn smart_rcv(h: &Handle, target: u8, command: u8, feature: u8) -> Option<[u8; 512]> {
    // SENDCMDINPARAMS (packed): cBufferSize u32, IDEREGS[8], bDriveNumber, bReserved[3], dwReserved[4]
    let mut input = [0u8; 32];
    input[0..4].copy_from_slice(&512u32.to_le_bytes());
    input[4..12].copy_from_slice(&ide_regs(command, feature, target));
    input[12] = target;
    // SENDCMDOUTPARAMS: cBufferSize u32, DRIVERSTATUS[12], bBuffer[512]
    let mut out = [0u8; 16 + 512];
    let n = h.ioctl(SMART_RCV_DRIVE_DATA, &input, &mut out)?;
    if n < 16 + 512 || out[4] != 0 {
        return None;
    }
    let mut r = [0u8; 512];
    r.copy_from_slice(&out[16..]);
    (r.iter().any(|&b| b != 0)).then_some(r)
}

fn ata_pass_through(h: &Handle, command: u8, feature: u8) -> Option<[u8; 512]> {
    // ATA_PASS_THROUGH_EX (x64) is 48 bytes; data follows at offset 48.
    const HDR: usize = 48;
    let mut buf = vec![0u8; HDR + 512];
    buf[0..2].copy_from_slice(&(HDR as u16).to_le_bytes()); // Length
    buf[2..4].copy_from_slice(&(0x01u16 | 0x02).to_le_bytes()); // DRDY_REQUIRED | DATA_IN
    buf[8..12].copy_from_slice(&512u32.to_le_bytes()); // DataTransferLength
    buf[12..16].copy_from_slice(&5u32.to_le_bytes()); // TimeOutValue
    buf[24..32].copy_from_slice(&(HDR as u64).to_le_bytes()); // DataBufferOffset
    let mut tf = ide_regs(command, feature, 0);
    tf[5] = 0xA0; // device register
    buf[40..48].copy_from_slice(&tf);
    let n = h.ioctl_inplace(IOCTL_ATA_PASS_THROUGH, &mut buf)?;
    // Status register (CurrentTaskFile[6]) bit 0 = ERR.
    if n < HDR || buf[46] & 0x01 != 0 {
        return None;
    }
    let mut r = [0u8; 512];
    r.copy_from_slice(&buf[HDR..HDR + 512]);
    (r.iter().any(|&b| b != 0)).then_some(r)
}

fn smart_return_status(h: &Handle, target: u8) -> Option<bool> {
    let mut input = [0u8; 32];
    input[4..12].copy_from_slice(&ide_regs(0xB0, 0xDA, target));
    input[12] = target;
    let mut out = [0u8; 16 + 8];
    h.ioctl(SMART_SEND_DRIVE_COMMAND, &input, &mut out)?;
    // Returned IDEREGS: cylinder low/high at bBuffer[3], [4].
    match (out[16 + 3], out[16 + 4]) {
        (0x4F, 0xC2) => Some(true),
        (0xF4, 0x2C) => Some(false),
        _ => None,
    }
}

fn guid_string(b: &[u8]) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        u32_at(b, 0),
        u16_at(b, 4),
        u16_at(b, 6),
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

fn gpt_type_name(guid: &str) -> Option<&'static str> {
    Some(match guid {
        "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" => "EFI System",
        "E3C9E316-0B5C-4DB8-817D-F92DF00215AE" => "Microsoft Reserved",
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" => "Basic Data",
        "DE94BBA4-06D1-4D40-A16A-BFD50179D6AC" => "Windows Recovery",
        "5808C8AA-7E8F-42E0-85D2-E1E90434CFB3" => "LDM Metadata",
        "AF9B60A0-1431-4F62-BC68-3311714A69AD" => "LDM Data",
        "E75CAF8F-F680-4CEE-AFA3-B001E56EFC2D" => "Storage Spaces",
        "0FC63DAF-8483-4772-8E79-3D69D8477DE4" => "Linux Filesystem",
        "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F" => "Linux Swap",
        _ => return None,
    })
}

fn mbr_type_name(t: u8) -> &'static str {
    match t {
        0x01 | 0x04 | 0x06 | 0x0E => "FAT",
        0x07 => "NTFS/exFAT",
        0x0B | 0x0C => "FAT32",
        0x05 | 0x0F => "Extended",
        0x27 => "Windows Recovery",
        0x82 => "Linux Swap",
        0x83 => "Linux",
        0xEE => "GPT Protective",
        _ => "Unknown",
    }
}

fn read_layout(h: &Handle, index: u32, volumes: &[(u32, u64, Volume)]) -> (String, Vec<Partition>) {
    let mut buf = vec![0u8; 48 + 144 * 128];
    let Some(n) = h.ioctl(IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[], &mut buf) else {
        return ("Unknown".into(), Vec::new());
    };
    if n < 48 {
        return ("Unknown".into(), Vec::new());
    }
    let style = match u32_at(&buf, 0) {
        0 => "MBR",
        1 => "GPT",
        _ => "RAW",
    };
    let count = u32_at(&buf, 4) as usize;
    let mut parts = Vec::new();
    for i in 0..count {
        let p = 48 + i * 144;
        if p + 144 > n {
            break;
        }
        let e = &buf[p..p + 144];
        let pstyle = u32_at(e, 0);
        let offset = u64_at(e, 8);
        let length = u64_at(e, 16);
        let number = u32_at(e, 24);
        if length == 0 {
            continue;
        }
        let (kind, name) = if pstyle == 1 {
            let ty = guid_string(&e[32..48]);
            let name_u16: Vec<u16> = (0..36)
                .map(|k| u16_at(e, 72 + k * 2))
                .take_while(|&c| c != 0)
                .collect();
            (
                gpt_type_name(&ty).map(str::to_string).unwrap_or(ty),
                String::from_utf16_lossy(&name_u16),
            )
        } else {
            let t = e[32];
            if t == 0 {
                continue;
            }
            (format!("{} (0x{t:02X})", mbr_type_name(t)), String::new())
        };
        let volume = volumes
            .iter()
            .find(|(disk, off, _)| *disk == index && *off == offset)
            .map(|(_, _, v)| v.clone());
        parts.push(Partition {
            number,
            offset,
            length,
            kind,
            name,
            volume,
        });
    }
    parts.sort_by_key(|p| p.offset);
    (style.into(), parts)
}

/// (disk number, starting offset, volume) for every mounted drive letter.
fn enumerate_volumes() -> Vec<(u32, u64, Volume)> {
    let mut out = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root: Vec<u16> = format!("{letter}:\\")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let ty = unsafe { GetDriveTypeW(root.as_ptr()) };
        // DRIVE_REMOVABLE = 2, DRIVE_FIXED = 3
        if ty != 2 && ty != 3 {
            continue;
        }
        let Some(h) = Handle::open(&format!(r"\\.\{letter}:"), 0) else {
            continue;
        };
        let mut ext = [0u8; 8 + 24 * 8];
        let Some(n) = h.ioctl(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut ext) else {
            continue;
        };
        if n < 32 {
            continue;
        }
        let disk = u32_at(&ext, 8);
        let offset = u64_at(&ext, 16);

        let mut label = [0u16; 261];
        let mut fs = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                null_mut(),
                null_mut(),
                null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        };
        let wstr = |b: &[u16]| {
            String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
        };
        let (mut free, mut total) = (0u64, 0u64);
        unsafe { GetDiskFreeSpaceExW(root.as_ptr(), null_mut(), &mut total, &mut free) };
        out.push((
            disk,
            offset,
            Volume {
                letter,
                label: if ok != 0 { wstr(&label) } else { String::new() },
                file_system: if ok != 0 { wstr(&fs) } else { String::new() },
                total_bytes: total,
                free_bytes: free,
            },
        ));
    }
    out
}
