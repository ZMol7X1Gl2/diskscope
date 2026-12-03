# DiskScope

A fast, native disk health and S.M.A.R.T. viewer for Windows, written in Rust with
[GPUI](https://gpui.rs) (the UI framework behind the Zed editor).

## Features

- **Health verdict** per drive — Good / Caution / Bad / Unknown — with the reasons spelled out
- **Remaining SSD endurance** from NVMe *Percentage Used* or the vendor's ATA life attribute
- **Temperature** with the drive's own warning / critical limits
- **NVMe**: full SMART / Health Information log (works without administrator rights)
- **SATA / ATA**: full S.M.A.R.T. attribute table (current / worst / threshold / raw), overall SMART status, IDENTIFY data (link speed, RPM, NCQ, TRIM, …)
- Power-on hours, power cycles, host reads/writes, unsafe shutdowns, media errors
- Partition map with drive letters, file systems and free space
- Auto-refresh (30 s / 1 min / 5 min / off) that leaves hard drives in standby
  asleep instead of spinning them up; **Refresh** (F5) reads them anyway
- **Copy report** / **Save report…**, and a `--report` CLI mode for scripts

All data is read directly from the drives with `DeviceIoControl` (storage
property queries, NVMe protocol-specific queries, `SMART_RCV_DRIVE_DATA` and ATA
pass-through) — no WMI, no drivers, no services.

## Download

Grab `diskscope-vX.Y.Z-windows-x64.exe` from the
[latest release](../../releases/latest). It is a single portable executable.

S.M.A.R.T. data for SATA drives requires administrator rights; use
**Restart as administrator** in the toolbar or right-click → *Run as administrator*.

### About the signature

Release binaries are currently signed with a **self-signed** certificate
(`signing/diskscope-selfsigned.cer`, also attached to each release). The
signature proves the file was built by this repository's release workflow and
not modified afterwards, but Windows SmartScreen does not trust it, so you will
still see an *“unrecognized app”* prompt (More info → Run anyway).

To check a download, compare the thumbprint shown under *Properties → Digital
Signatures* with the one in [`signing/README.md`](signing/README.md), and/or
compare its SHA-256 against `SHA256SUMS.txt` in the release.

## Keyboard shortcuts

| Key | Action |
|---|---|
| F5 / Ctrl+R | Refresh (wakes drives in standby) |
| ↑ / ↓ | Previous / next drive |
| Ctrl+C | Copy report |
| Ctrl+S | Save report… |

## Command line

```
diskscope.exe              # open the GUI
diskscope.exe --report     # print a plain-text report of every drive
diskscope.exe --version
diskscope.exe --help
```

`--report` exits with `0` when every drive is Good, `1` when any drive needs
attention (Caution) and `2` when any drive is failing (Bad), so it can be used
from scripts or Task Scheduler.

## Building

Requires the Rust stable toolchain (MSVC) on Windows.

```
cargo build --release
cargo test
```

## Releasing

1. Bump `version` in `Cargo.toml`, commit.
2. `git tag v0.1.1 && git push origin v0.1.1`
3. The **Release** workflow tests, builds, signs and publishes the GitHub release
   with the `.exe`, a `.zip`, `SHA256SUMS.txt` and the public certificate.

Signing uses the repository secrets `SIGNING_CERT_PFX_BASE64` and
`SIGNING_CERT_PASSWORD`. To switch to a trusted (OV/EV) certificate later, just
replace those two secrets — no workflow changes needed.

## License

MIT
