//! Build a native Zig archive using the same PipeWire headers as Cargo.
use std::{env, fs, path::PathBuf, process::Command};

fn run(cmd: &mut Command) {
    let status = cmd
        .status()
        .expect("running Zig 0.17 (set ZIG to its executable)");
    assert!(status.success(), "{cmd:?} failed with {status}");
}

pub fn build(name: &str, root: &str, pw: &pkg_config::Library, dsp: Option<&str>) {
    println!("cargo:rerun-if-env-changed=ZIG");
    println!("cargo:rerun-if-env-changed=TRIBUTARY_ZIG_MODE");
    println!("cargo:rerun-if-changed=../native");
    for path in fs::read_dir("src").unwrap().flatten().map(|e| e.path()) {
        if path.extension().is_some_and(|ext| ext == "zig") {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let zig = env::var_os("ZIG").unwrap_or_else(|| "zig".into());
    let mode = env::var("TRIBUTARY_ZIG_MODE").unwrap_or_else(|_| {
        if env::var("PROFILE").as_deref() == Ok("release") {
            "fast"
        } else {
            "safe"
        }
        .into()
    });
    assert!(
        matches!(mode.as_str(), "safe" | "fast"),
        "TRIBUTARY_ZIG_MODE must be safe or fast"
    );
    let headers = out.join("headers.h");
    let bindings = out.join("bindings.zig");
    fs::write(
        &headers,
        concat!(
            "#include <errno.h>\n",
            "#include <pipewire/pipewire.h>\n",
            "#include <pipewire/filter.h>\n",
            "#include <spa/param/audio/format-utils.h>\n",
            "#include <spa/param/audio/raw-types.h>\n",
            "#include <spa/param/latency-utils.h>\n",
            "#include <spa/param/buffers.h>\n",
            "#include <spa/param/props.h>\n",
        ),
    )
    .unwrap();
    let mut translate = Command::new(&zig);
    translate.args(["translate-c", "-lc"]);
    for dir in &pw.include_paths {
        translate.arg("-I").arg(dir);
    }
    run(translate
        .arg(headers)
        .stdout(fs::File::create(&bindings).unwrap()));
    let mut build = Command::new(&zig);
    build.args([
        "build-lib",
        "-lc",
        "-fPIC",
        "-fllvm",
        "-fcompiler-rt",
        "--name",
        name,
    ]);
    // Keep the entire FFI layer checked, including monitor and gain callbacks.
    // Only the DSP module and its imports use the selected optimization mode.
    build.args(["-O", "safe", "-mcpu=baseline", "--dep", "pw"]);
    if dsp.is_some() {
        build.args(["--dep", "dsp"]);
    }
    build.arg(format!("-Mroot={root}"));
    build.args([
        "-O",
        "safe",
        "-mcpu=baseline",
        "--dep",
        "c",
        "-Mpw=../native/pipewire.zig",
    ]);
    build
        .args(["-O", "safe", "-mcpu=baseline"])
        .arg(format!("-Mc={}", bindings.display()));
    if let Some(path) = dsp {
        build
            .args(["-O", &mode, "-mcpu=baseline"])
            .arg(format!("-Mdsp={path}"));
    }
    run(build.arg(format!("-femit-bin={}/lib{name}.a", out.display())));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static={name}");
}
