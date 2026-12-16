fn main() {
    println!("cargo:rerun-if-env-changed=RTCL_PROBE_TAG");
    let tag = std::env::var("RTCL_PROBE_TAG").unwrap_or_else(|_| "v1".to_string());
    println!("cargo:rustc-env=RTCL_PROBE_TAG={tag}");
}
