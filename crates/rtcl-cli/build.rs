//! 链接期体积/启动优化：Linux glibc 目标启用 DT_RELR 相对重定位压缩。
//!
//! 现有 PIE 链接产生 ~13k 条 RELA（`.rela.dyn` ~308KB，每项 24B）；
//! `-z pack-relative-relocs` 改存 DT_RELR 位图（~5KB），文件/加载段
//! 减少 ~300KB 且动态链接器启动重定位更少。仅 `target_os=linux` +
//! `target_env=gnu`（glibc ≥ 2.36 支持）；Android/musl/wasm/Windows 不加。

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os == "linux" && env == "gnu" {
        println!("cargo:rustc-link-arg=-Wl,-z,pack-relative-relocs");
    }
}
