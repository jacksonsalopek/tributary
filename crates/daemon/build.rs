fn main() {
    let pipewire =
        pkg_config::probe_library("libpipewire-0.3").expect("PipeWire development files");
    println!("cargo:rerun-if-changed=src/gain_filter.c");
    cc::Build::new()
        .file("src/gain_filter.c")
        .includes(pipewire.include_paths)
        .compile("tributary_gain_filter");
}
