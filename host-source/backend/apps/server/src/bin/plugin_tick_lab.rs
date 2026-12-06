//! Runs the signed fixture through Crucible's replication phase on Linux x86_64.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "plugin_tick_lab/linux.rs"]
mod linux;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "../station_package_runtime.rs"]
mod station_package_runtime;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    linux::run()
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() -> std::process::ExitCode {
    eprintln!("crucible-plugin-tick-lab requires Linux x86_64");
    std::process::ExitCode::FAILURE
}
