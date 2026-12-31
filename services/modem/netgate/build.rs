use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/filter.bpf.c");
    let output = format!("{}/filter.o", env::var("OUT_DIR").unwrap());
    let status = Command::new("clang")
        .args([
            "-target",
            "bpfel",
            "-O2",
            "-c",
            "src/filter.bpf.c",
            "-o",
            &output,
        ])
        .status()
        .expect("clang with BPF support");
    assert!(status.success());
}
