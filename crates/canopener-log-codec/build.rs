use std::path::PathBuf;

fn main() {
    let schema = PathBuf::from("../../schema/canopener_log_v1.proto");
    println!("cargo:rerun-if-changed={}", schema.display());

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let out_file = out_dir.join("canopener_log_v1.rs");

    // ConfigBuilder::new(in_files, output_file, output_dir, include_paths)
    // headers(false): suppress the #![allow(...)] file-level attrs so the generated
    // file can be safely included inside a nested mod block.
    let configs = pb_rs::ConfigBuilder::new(&[schema], Some(&out_file), None, &[])
        .expect("pb-rs ConfigBuilder")
        .single_module(true)
        .dont_use_cow(true) // owned Vec<u8> / String — simpler for callers
        .headers(false)
        .build();

    pb_rs::types::FileDescriptor::run(&configs).expect("pb-rs codegen");
}
