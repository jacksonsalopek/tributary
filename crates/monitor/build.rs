fn main() {
    println!("cargo:rustc-check-cfg=cfg(pipewire_monitor)");
    println!("cargo:rerun-if-changed=src/monitor.c");
    if let Ok(pw) = pkg_config::probe_library("libpipewire-0.3") {
        cc::Build::new()
            .file("src/monitor.c")
            .includes(pw.include_paths)
            .compile("tributary_monitor");
        println!("cargo:rustc-cfg=pipewire_monitor");
    }
}
