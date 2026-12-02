#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod disk;
mod report;
mod ui;

fn main() {
    if std::env::args().any(|a| a == "--report") {
        #[cfg(windows)]
        unsafe {
            // Release builds use the GUI subsystem; borrow the parent console for output.
            windows_sys::Win32::System::Console::AttachConsole(u32::MAX);
        }
        print!("{}", report::render(&disk::scan()));
        return;
    }
    ui::run();
}
