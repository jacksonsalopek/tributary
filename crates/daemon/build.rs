fn main() {
    let pipewire =
        pkg_config::probe_library("libpipewire-0.3").expect("PipeWire development files");
    println!("cargo:rerun-if-changed=src/gain_filter.c");
    println!("cargo:rerun-if-changed=src/equalizer.c");
    println!("cargo:rerun-if-changed=src/equalizer_dsp.h");
    println!("cargo:rerun-if-changed=src/output_limiter.h");
    println!("cargo:rerun-if-changed=src/equalizer_phase.h");
    cc::Build::new()
        .file("src/gain_filter.c")
        .file("src/equalizer.c")
        .includes(pipewire.include_paths)
        .compile("tributary_gain_filter");
}
