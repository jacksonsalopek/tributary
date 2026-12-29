#[path = "../native/zig.rs"]
mod zig;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(pipewire_monitor)");
    if let Ok(pw) = pkg_config::probe_library("libpipewire-0.3") {
        zig::build("tributary_monitor", "src/monitor.zig", &pw, None);
        println!("cargo:rustc-cfg=pipewire_monitor");
    }
}
