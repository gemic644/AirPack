//! AirPack's desktop application entry point.

fn main() -> Result<(), cpui::Error> {
    airpack_app::run(std::env::args().nth(1).map(std::path::PathBuf::from))
}
