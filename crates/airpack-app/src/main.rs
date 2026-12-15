//! AirPack's desktop application entry point.

// Release builds use the Windows GUI subsystem so Explorer, the Start menu and self-extracting
// archives do not open a console window. Debug builds keep the console for diagnostics.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() -> Result<(), cpui::Error> {
    airpack_app::run(std::env::args().nth(1).map(std::path::PathBuf::from))
}
