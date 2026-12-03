//! Windows backend: raw DeviceIoControl queries against \\.\PhysicalDriveN.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, GetVolumeInformationW, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use super::parse::{
    BUS_TYPE_ATA, BUS_TYPE_NVME, BUS_TYPE_SATA, BUS_TYPE_USB, bus_name, c_string_at,
    first_disk_extent, parse_drive_layout, parse_temperature_descriptor, protocol_data_payload,
    u32_at, u64_at,
};
use super::{
    Disk, MediaKind, Partition, ScanOptions, ScanResult, SmartData, SmartUnavailable, Temperature,
    Volume, ata, health, nvme,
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

// ATA commands / SMART features.
const ATA_IDENTIFY_DEVICE: u8 = 0xEC;
const ATA_CHECK_POWER_MODE: u8 = 0xE5;
const ATA_SMART: u8 = 0xB0;
const SMART_READ_DATA: u8 = 0xD0;
const SMART_READ_THRESHOLDS: u8 = 0xD1;
const SMART_RETURN_STATUS: u8 = 0xDA;

// ATA_PASS_THROUGH_EX
const ATA_PT_HDR: usize = 48;
const ATA_FLAGS_DRDY_REQUIRED: u16 = 0x01;
const ATA_FLAGS_DATA_IN: u16 = 0x02;

struct Handle(HANDLE);

impl Handle {
    fn open(path: &str, access: u32) -> Option<Handle> {
        let path = wide(path.as_ref());
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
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

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

pub fn is_elevated() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let exe = wide(exe.as_os_str());
    let verb = wide("runas".as_ref());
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

pub fn scan(opts: ScanOptions, previous: Option<&ScanResult>) -> ScanResult {
    let elevated = is_elevated();
    let mut errors = Vec::new();
    let volumes = enumerate_volumes();
    let mut disks = Vec::new();
    let mut misses = 0;
    for index in 0..64u32 {
        let path = format!(r"\\.\PhysicalDrive{index}");
        // Read/write access is needed for SMART pass-through; fall back to a
        // query-only handle when not elevated.
        let (h, rw) = match Handle::open(&path, GENERIC_READ | GENERIC_WRITE) {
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
        let ctx = ReadCtx {
            index,
            rw,
            opts,
            previous,
            volumes: &volumes,
        };
        match read_disk(&h, &ctx) {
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

struct ReadCtx<'a> {
    index: u32,
    rw: bool,
    opts: ScanOptions,
    previous: Option<&'a ScanResult>,
    volumes: &'a [(u32, u64, Volume)],
}

fn read_disk(h: &Handle, ctx: &ReadCtx) -> Option<Disk> {
    let ReadCtx { index, rw, .. } = *ctx;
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

    let is_ata =
        bus_type != BUS_TYPE_NVME && (matches!(bus_type, BUS_TYPE_SATA | BUS_TYPE_ATA) || rw);

    // --- standby: keep the previous reading instead of spinning the drive up ---
    // Only on refreshes (there must be an earlier reading of this disk) and only
    // when the caller did not explicitly ask to wake drives.
    if is_ata
        && rw
        && !ctx.opts.wake_sleeping
        && let Some(prev) = ctx.previous.and_then(|p| {
            p.disks
                .iter()
                .find(|d| d.index == index && d.size_bytes == size_bytes)
        })
        && check_power_mode(h) == Some(PowerMode::Standby)
    {
        let mut d = prev.clone();
        d.asleep = true;
        // Partition layout and volume usage are served from OS caches.
        let (style, partitions) = read_layout(h, index, ctx.volumes);
        d.partition_style = style;
        d.partitions = partitions;
        return Some(d);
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
                temperature.current_c = temperature.current_c.or(log.temperature_c);
                smart = Some(SmartData::Nvme(log));
            }
            None => smart_error = Some(not_available_reason(rw)),
        }
        media = MediaKind::Ssd;
    } else if is_ata {
        if !rw {
            smart_error = Some(not_available_reason(false));
        } else {
            let target = u8::try_from(index).unwrap_or(0);
            if let Some(id) = ata_read(h, target, ATA_IDENTIFY_DEVICE, 0) {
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
            match ata_read(h, target, ATA_SMART, SMART_READ_DATA) {
                Some(values) => {
                    let thresholds = ata_read(h, target, ATA_SMART, SMART_READ_THRESHOLDS);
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
                    smart_error = Some(if bus_type == BUS_TYPE_USB {
                        SmartUnavailable::UsbBridge
                    } else {
                        SmartUnavailable::NoData
                    })
                }
            }
        }
    } else {
        smart_error = Some(SmartUnavailable::Unsupported(bus_name(bus_type)));
    }
    if trim && !features.contains(&"TRIM") {
        features.push("TRIM");
    }

    // --- partitions ---
    let (partition_style, partitions) = read_layout(h, index, ctx.volumes);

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
        asleep: false,
    })
}

fn not_available_reason(rw: bool) -> SmartUnavailable {
    if rw {
        SmartUnavailable::NoData
    } else {
        SmartUnavailable::NeedsAdmin
    }
}

fn read_temperature(h: &Handle) -> Temperature {
    let mut b = [0u8; 512];
    match h.query_property(STORAGE_DEVICE_TEMPERATURE_PROPERTY, &mut b) {
        Some(n) => parse_temperature_descriptor(&b[..n.min(b.len())]),
        None => Temperature::default(),
    }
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
        // Remaining fields (SubValue2..4) stay 0: global log page / controller identify.
        let Some(n) = h.ioctl_inplace(IOCTL_STORAGE_QUERY_PROPERTY, &mut buf) else {
            continue;
        };
        // Output: STORAGE_PROTOCOL_DATA_DESCRIPTOR { Version, Size, ProtocolSpecificData }
        if let Some(data) = protocol_data_payload(&buf, n, len) {
            return Some(data);
        }
    }
    None
}

/// Read a 512-byte ATA sector-sized response (IDENTIFY or SMART READ DATA/THRESHOLDS).
/// Tries the legacy SMART IOCTL first and then generic ATA pass-through.
fn ata_read(h: &Handle, target: u8, command: u8, feature: u8) -> Option<[u8; 512]> {
    smart_rcv(h, target, command, feature).or_else(|| ata_pass_through(h, command, feature))
}

/// IDEREGS / task file: features, sector count, sector number, cyl low, cyl high,
/// device/head, command, reserved. A handle to `\\.\PhysicalDriveN` already
/// addresses one device, so the device register is always 0xA0 (never the
/// legacy "slave" bit, which some drivers honour and then fail the command).
fn ide_regs(command: u8, feature: u8) -> [u8; 8] {
    let smart = command == ATA_SMART;
    [
        feature,
        1,
        1,
        if smart { 0x4F } else { 0 },
        if smart { 0xC2 } else { 0 },
        0xA0,
        command,
        0,
    ]
}

fn smart_rcv(h: &Handle, target: u8, command: u8, feature: u8) -> Option<[u8; 512]> {
    // SENDCMDINPARAMS (packed): cBufferSize u32, IDEREGS[8], bDriveNumber, bReserved[3], dwReserved[4]
    let mut input = [0u8; 32];
    input[0..4].copy_from_slice(&512u32.to_le_bytes());
    input[4..12].copy_from_slice(&ide_regs(command, feature));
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

/// Fill an ATA_PASS_THROUGH_EX header (x64 layout, 48 bytes).
fn ata_pt_header(buf: &mut [u8], flags: u16, data_len: u32, tf: [u8; 8]) {
    buf[0..2].copy_from_slice(&(ATA_PT_HDR as u16).to_le_bytes()); // Length
    buf[2..4].copy_from_slice(&flags.to_le_bytes()); // AtaFlags
    buf[8..12].copy_from_slice(&data_len.to_le_bytes()); // DataTransferLength
    buf[12..16].copy_from_slice(&5u32.to_le_bytes()); // TimeOutValue (s)
    if data_len > 0 {
        buf[24..32].copy_from_slice(&(ATA_PT_HDR as u64).to_le_bytes()); // DataBufferOffset
    }
    buf[40..48].copy_from_slice(&tf); // CurrentTaskFile
}

fn ata_pass_through(h: &Handle, command: u8, feature: u8) -> Option<[u8; 512]> {
    let mut buf = vec![0u8; ATA_PT_HDR + 512];
    ata_pt_header(
        &mut buf,
        ATA_FLAGS_DRDY_REQUIRED | ATA_FLAGS_DATA_IN,
        512,
        ide_regs(command, feature),
    );
    let n = h.ioctl_inplace(IOCTL_ATA_PASS_THROUGH, &mut buf)?;
    // Status register (CurrentTaskFile[6]) bit 0 = ERR.
    if n < ATA_PT_HDR || buf[46] & 0x01 != 0 {
        return None;
    }
    let mut r = [0u8; 512];
    r.copy_from_slice(&buf[ATA_PT_HDR..ATA_PT_HDR + 512]);
    (r.iter().any(|&b| b != 0)).then_some(r)
}

/// Non-data ATA command through ATA pass-through; returns the output task file.
/// Rejects results whose status register shows BSY or ERR - this also catches
/// drivers that hand the input registers back unchanged (the command opcodes
/// used here all have bit 7 set, which reads as BSY).
fn ata_non_data(h: &Handle, tf: [u8; 8]) -> Option<[u8; 8]> {
    let mut buf = [0u8; ATA_PT_HDR];
    ata_pt_header(&mut buf, ATA_FLAGS_DRDY_REQUIRED, 0, tf);
    let n = h.ioctl_inplace(IOCTL_ATA_PASS_THROUGH, &mut buf)?;
    let status = buf[46];
    if n < ATA_PT_HDR || status & 0x81 != 0 {
        return None;
    }
    buf[40..48].try_into().ok()
}

fn smart_return_status(h: &Handle, target: u8) -> Option<bool> {
    let decode = |lo: u8, hi: u8| match (lo, hi) {
        (0x4F, 0xC2) => Some(true),
        (0xF4, 0x2C) => Some(false),
        _ => None,
    };
    let mut input = [0u8; 32];
    input[4..12].copy_from_slice(&ide_regs(ATA_SMART, SMART_RETURN_STATUS));
    input[12] = target;
    let mut out = [0u8; 16 + 8];
    // Returned IDEREGS: cylinder low/high at bBuffer[3], [4].
    let legacy = h
        .ioctl(SMART_SEND_DRIVE_COMMAND, &input, &mut out)
        .and_then(|_| decode(out[16 + 3], out[16 + 4]));
    legacy.or_else(|| {
        let tf = ata_non_data(h, ide_regs(ATA_SMART, SMART_RETURN_STATUS))?;
        decode(tf[3], tf[4])
    })
}

#[derive(Debug, PartialEq, Eq)]
enum PowerMode {
    Standby,
    Active,
}

/// ATA CHECK POWER MODE. `None` when the drive/driver cannot answer, in which
/// case callers must assume the drive is awake.
fn check_power_mode(h: &Handle) -> Option<PowerMode> {
    // Sector count is pre-set to 0xFF ("active") so a driver that does not
    // return registers can never make an awake drive look asleep.
    let tf = ata_non_data(h, [0, 0xFF, 0, 0, 0, 0xA0, ATA_CHECK_POWER_MODE, 0])?;
    Some(match tf[1] {
        0x00 | 0x01 => PowerMode::Standby,
        _ => PowerMode::Active,
    })
}

fn read_layout(h: &Handle, index: u32, volumes: &[(u32, u64, Volume)]) -> (String, Vec<Partition>) {
    let mut buf = vec![0u8; 48 + 144 * 128];
    let Some((style, mut parts)) = h
        .ioctl(IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[], &mut buf)
        .and_then(|n| parse_drive_layout(&buf, n))
    else {
        return ("Unknown".into(), Vec::new());
    };
    for p in &mut parts {
        p.volume = volumes
            .iter()
            .find(|(disk, off, _)| *disk == index && *off == p.offset)
            .map(|(_, _, v)| v.clone());
    }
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
        let root = wide(format!("{letter}:\\").as_ref());
        let ty = unsafe { GetDriveTypeW(root.as_ptr()) };
        // DRIVE_REMOVABLE = 2, DRIVE_FIXED = 3
        if ty != 2 && ty != 3 {
            continue;
        }
        let Some(h) = Handle::open(&format!(r"\\.\{letter}:"), 0) else {
            continue;
        };
        let mut ext = [0u8; 8 + 24 * 8];
        let Some((disk, offset)) = h
            .ioctl(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut ext)
            .and_then(|n| first_disk_extent(&ext, n))
        else {
            continue;
        };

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
