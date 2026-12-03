//! Pure parsers for the Windows storage IOCTL output structures. Kept free of
//! any OS calls so they can be unit-tested on every platform.

use super::{Partition, Temperature};

pub fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
pub fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
pub fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// NUL-terminated string at `offset` (0 = absent), as used by STORAGE_DEVICE_DESCRIPTOR.
pub fn c_string_at(b: &[u8], offset: u32) -> String {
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

// STORAGE_BUS_TYPE values used for decisions.
pub const BUS_TYPE_ATA: u32 = 3;
pub const BUS_TYPE_USB: u32 = 7;
pub const BUS_TYPE_SATA: u32 = 11;
pub const BUS_TYPE_NVME: u32 = 17;

pub fn bus_name(bus: u32) -> &'static str {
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

/// STORAGE_TEMPERATURE_DATA_DESCRIPTOR: limits plus the first (composite) sensor.
pub fn parse_temperature_descriptor(b: &[u8]) -> Temperature {
    let mut t = Temperature::default();
    if b.len() < 24 {
        return t;
    }
    let crit = u16_at(b, 8) as i16;
    let warn = u16_at(b, 10) as i16;
    let count = u16_at(b, 12) as usize;
    if crit > 0 {
        t.critical_c = Some(crit as i32);
    }
    if warn > 0 {
        t.warning_c = Some(warn as i32);
    }
    // First STORAGE_TEMPERATURE_INFO entry (16 bytes at offset 24); Temperature at +2.
    if count > 0 && b.len() >= 24 + 16 {
        let temp = u16_at(b, 26) as i16;
        if temp > -60 && temp < 150 && temp != 0 {
            t.current_c = Some(temp as i32);
        }
    }
    t
}

/// Extract the payload of a STORAGE_PROTOCOL_DATA_DESCRIPTOR returned in-place
/// by an NVMe protocol-specific query. `buf` is the whole IOCTL buffer and
/// `len` the requested payload size; short payloads are zero-padded.
pub fn protocol_data_payload(buf: &[u8], returned: usize, len: usize) -> Option<Vec<u8>> {
    const HDR: usize = 8; // Version + Size
    const PSD: usize = 40; // sizeof(STORAGE_PROTOCOL_SPECIFIC_DATA)
    if returned < HDR + PSD || buf.len() < HDR + PSD {
        return None;
    }
    let off = u32_at(buf, HDR + 16) as usize;
    let dlen = u32_at(buf, HDR + 20) as usize;
    let start = HDR + off;
    let take = dlen.min(len);
    if dlen == 0 || start + take > buf.len() {
        return None;
    }
    let mut data = buf[start..start + take].to_vec();
    data.resize(len, 0);
    Some(data)
}

/// VOLUME_DISK_EXTENTS: (disk number, starting offset) of the first extent.
pub fn first_disk_extent(b: &[u8], returned: usize) -> Option<(u32, u64)> {
    if returned < 32 || b.len() < 32 || u32_at(b, 0) == 0 {
        return None;
    }
    Some((u32_at(b, 8), u64_at(b, 16)))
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

pub const LAYOUT_HEADER: usize = 48;
pub const PARTITION_ENTRY: usize = 144;

/// DRIVE_LAYOUT_INFORMATION_EX → (partition style, partitions sorted by offset).
/// Volumes are not attached here.
pub fn parse_drive_layout(buf: &[u8], returned: usize) -> Option<(&'static str, Vec<Partition>)> {
    let n = returned.min(buf.len());
    if n < LAYOUT_HEADER {
        return None;
    }
    let style = match u32_at(buf, 0) {
        0 => "MBR",
        1 => "GPT",
        _ => "RAW",
    };
    let count = u32_at(buf, 4) as usize;
    let mut parts = Vec::new();
    for i in 0..count {
        let p = LAYOUT_HEADER + i * PARTITION_ENTRY;
        if p + PARTITION_ENTRY > n {
            break;
        }
        let e = &buf[p..p + PARTITION_ENTRY];
        let length = u64_at(e, 16);
        if length == 0 {
            continue;
        }
        let (kind, name) = if u32_at(e, 0) == 1 {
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
        parts.push(Partition {
            number: u32_at(e, 24),
            offset: u64_at(e, 8),
            length,
            kind,
            name,
            volume: None,
        });
    }
    parts.sort_by_key(|p| p.offset);
    Some((style, parts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_strings() {
        let mut b = vec![0u8; 32];
        b[8..13].copy_from_slice(b" ABC ");
        assert_eq!(c_string_at(&b, 8), "ABC");
        assert_eq!(c_string_at(&b, 0), "");
        assert_eq!(c_string_at(&b, 99), "");
        // Unterminated string runs to the end of the buffer.
        let b = b"xxXYZ".to_vec();
        assert_eq!(c_string_at(&b, 2), "XYZ");
    }

    #[test]
    fn temperature_descriptor() {
        let mut b = [0u8; 40];
        b[8..10].copy_from_slice(&85i16.to_le_bytes());
        b[10..12].copy_from_slice(&75i16.to_le_bytes());
        b[12..14].copy_from_slice(&1u16.to_le_bytes());
        b[26..28].copy_from_slice(&38i16.to_le_bytes());
        let t = parse_temperature_descriptor(&b);
        assert_eq!(t.current_c, Some(38));
        assert_eq!(t.warning_c, Some(75));
        assert_eq!(t.critical_c, Some(85));
        // Header only: limits but no reading.
        let t = parse_temperature_descriptor(&b[..24]);
        assert_eq!((t.current_c, t.critical_c), (None, Some(85)));
        assert_eq!(parse_temperature_descriptor(&b[..10]).critical_c, None);
    }

    #[test]
    fn protocol_payload() {
        let len = 16;
        let mut buf = vec![0u8; 8 + 40 + len];
        buf[8 + 16..8 + 20].copy_from_slice(&40u32.to_le_bytes()); // offset
        buf[8 + 20..8 + 24].copy_from_slice(&4u32.to_le_bytes()); // length
        buf[48..52].copy_from_slice(&[1, 2, 3, 4]);
        let d = protocol_data_payload(&buf, buf.len(), len).unwrap();
        assert_eq!(d.len(), len);
        assert_eq!(&d[..5], &[1, 2, 3, 4, 0]);
        assert!(protocol_data_payload(&buf, 20, len).is_none());
        buf[8 + 16..8 + 20].copy_from_slice(&4000u32.to_le_bytes());
        assert!(protocol_data_payload(&buf, buf.len(), len).is_none());
    }

    #[test]
    fn disk_extent() {
        let mut b = [0u8; 32];
        b[0] = 1;
        b[8] = 2;
        b[16..24].copy_from_slice(&1_048_576u64.to_le_bytes());
        assert_eq!(first_disk_extent(&b, 32), Some((2, 1_048_576)));
        assert_eq!(first_disk_extent(&b, 16), None);
    }

    fn gpt_entry(
        buf: &mut [u8],
        i: usize,
        number: u32,
        offset: u64,
        length: u64,
        ty: [u8; 16],
        name: &str,
    ) {
        let e = &mut buf[LAYOUT_HEADER + i * PARTITION_ENTRY..][..PARTITION_ENTRY];
        e[0..4].copy_from_slice(&1u32.to_le_bytes());
        e[8..16].copy_from_slice(&offset.to_le_bytes());
        e[16..24].copy_from_slice(&length.to_le_bytes());
        e[24..28].copy_from_slice(&number.to_le_bytes());
        e[32..48].copy_from_slice(&ty);
        for (k, c) in name.encode_utf16().enumerate() {
            e[72 + k * 2..74 + k * 2].copy_from_slice(&c.to_le_bytes());
        }
    }

    #[test]
    fn gpt_layout() {
        // EFI System partition type GUID in its on-disk (mixed-endian) form.
        let efi = [
            0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E,
            0xC9, 0x3B,
        ];
        let mut buf = vec![0u8; LAYOUT_HEADER + 3 * PARTITION_ENTRY];
        buf[0..4].copy_from_slice(&1u32.to_le_bytes());
        buf[4..8].copy_from_slice(&3u32.to_le_bytes());
        gpt_entry(&mut buf, 0, 2, 105_906_176, 1 << 30, [0xAB; 16], "data");
        gpt_entry(
            &mut buf,
            1,
            1,
            1_048_576,
            104_857_600,
            efi,
            "EFI system partition",
        );
        gpt_entry(&mut buf, 2, 3, 0, 0, [0; 16], ""); // unused slot
        let (style, parts) = parse_drive_layout(&buf, buf.len()).unwrap();
        assert_eq!(style, "GPT");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].kind, "EFI System");
        assert_eq!(parts[0].name, "EFI system partition");
        assert_eq!(parts[0].number, 1);
        assert_eq!(parts[1].kind, "ABABABAB-ABAB-ABAB-ABAB-ABABABABABAB");
        assert!(parse_drive_layout(&buf, 10).is_none());
    }

    #[test]
    fn mbr_layout() {
        let mut buf = vec![0u8; LAYOUT_HEADER + 2 * PARTITION_ENTRY];
        buf[4..8].copy_from_slice(&2u32.to_le_bytes());
        let e = &mut buf[LAYOUT_HEADER..];
        e[16..24].copy_from_slice(&1000u64.to_le_bytes());
        e[32] = 0x07;
        let (style, parts) = parse_drive_layout(&buf, buf.len()).unwrap();
        assert_eq!(style, "MBR");
        assert_eq!(parts.len(), 1, "empty MBR slot must be skipped");
        assert_eq!(parts[0].kind, "NTFS/exFAT (0x07)");
    }
}
