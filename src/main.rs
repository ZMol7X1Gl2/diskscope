#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod disk;
mod report;
mod ui;

use disk::{HealthLevel, ScanOptions};

const USAGE: &str = "\
Usage: diskscope [OPTIONS]

Without options, opens the GUI.

Options:
  --report     Print a plain-text report of every drive and exit
  --help       Show this help
  --version    Show the version

Exit status with --report:
  0  every drive is Good (or has no S.M.A.R.T. data)
  1  at least one drive needs attention (Caution)
  2  at least one drive is failing (Bad)
  3  invalid arguments
";

enum Mode {
    Gui,
    Report,
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Mode, String> {
    let mut mode = Mode::Gui;
    for a in args {
        mode = match a.as_str() {
            "--report" => Mode::Report,
            "-h" | "--help" | "/?" => return Ok(Mode::Help),
            "-V" | "--version" => return Ok(Mode::Version),
            other => return Err(format!("unknown option: {other}")),
        };
    }
    Ok(mode)
}

/// Exit code for `--report`, from the worst health verdict.
fn exit_code(scan: &disk::ScanResult) -> i32 {
    match scan.disks.iter().map(|d| d.health.level).max() {
        Some(HealthLevel::Bad) => 2,
        Some(HealthLevel::Caution) => 1,
        _ => 0,
    }
}

fn main() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode,
        };
        // Never pop up "There is no disk in the drive" while probing empty
        // card readers / removable drives.
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }

    let mode = parse_args(std::env::args().skip(1));
    if !matches!(mode, Ok(Mode::Gui)) {
        #[cfg(windows)]
        unsafe {
            // Release builds use the GUI subsystem; borrow the parent console for output.
            windows_sys::Win32::System::Console::AttachConsole(u32::MAX);
        }
    }
    match mode {
        Ok(Mode::Gui) => ui::run(),
        Ok(Mode::Report) => {
            let scan = disk::scan(
                ScanOptions {
                    wake_sleeping: true,
                },
                None,
            );
            print!("{}", report::render(&scan));
            let _ = std::io::Write::flush(&mut std::io::stdout());
            std::process::exit(exit_code(&scan));
        }
        Ok(Mode::Help) => print!("{USAGE}"),
        Ok(Mode::Version) => println!("diskscope {}", env!("CARGO_PKG_VERSION")),
        Err(e) => {
            eprint!("diskscope: {e}\n\n{USAGE}");
            std::process::exit(3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Mode, String> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses_arguments() {
        assert!(matches!(parse(&[]), Ok(Mode::Gui)));
        assert!(matches!(parse(&["--report"]), Ok(Mode::Report)));
        assert!(matches!(parse(&["--report", "--help"]), Ok(Mode::Help)));
        assert!(matches!(parse(&["-V"]), Ok(Mode::Version)));
        assert!(parse(&["--bogus"]).is_err());
    }

    #[test]
    fn exit_code_follows_worst_disk() {
        let mut scan = disk::ScanResult {
            disks: Vec::new(),
            elevated: false,
            errors: Vec::new(),
        };
        assert_eq!(exit_code(&scan), 0);
        for level in [HealthLevel::Good, HealthLevel::Bad, HealthLevel::Caution] {
            let mut d = report::tests::sample_disk();
            d.health.level = level;
            scan.disks.push(d);
        }
        assert_eq!(exit_code(&scan), 2);
        scan.disks.remove(1);
        assert_eq!(exit_code(&scan), 1);
    }
}
