use rcop_core::PlatformBackend;
use rcop_linux::LinuxBackend;

fn main() {
    let backend = LinuxBackend::new();
    println!("rcop ({})", backend.platform_name());
}
