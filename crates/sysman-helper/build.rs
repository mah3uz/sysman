fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let failed = "compiling the eBPF program (needs clang)";
    libbpf_cargo::SkeletonBuilder::new()
        .source("src/bpf/net.bpf.c")
        .build_and_generate(out.join("net.skel.rs"))
        .expect(failed);
    libbpf_cargo::SkeletonBuilder::new()
        .source("src/bpf/flows.bpf.c")
        .obj(out.join("flows.bpf.o"))
        .build()
        .expect(failed);
    println!("cargo:rerun-if-changed=src/bpf");
}
