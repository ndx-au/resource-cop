#[cfg(unix)]
mod io_pressure;
#[cfg(unix)]
mod leases;
#[cfg(unix)]
mod mesh_adapter;
#[cfg(target_os = "linux")]
mod recorder;
#[cfg(unix)]
mod unix_daemon;
#[cfg(target_os = "windows")]
mod windows_daemon;

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(unix)]
    {
        unix_daemon::main()
    }
    #[cfg(target_os = "windows")]
    {
        windows_daemon::main()
    }
}
