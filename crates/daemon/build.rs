#[path = "../native/zig.rs"]
mod zig;

fn main() {
    let pipewire =
        pkg_config::probe_library("libpipewire-0.3").expect("PipeWire development files");
    zig::build(
        "tributary_dsp",
        "src/equalizer.zig",
        &pipewire,
        Some("src/dsp.zig"),
    );
}
