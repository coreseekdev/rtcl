#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../../.."
cargo build -p rtcl-capi
cc -shared -fPIC -DUSE_TCL_STUBS -I crates/rtcl-capi/include \
    crates/rtcl-capi/tests/c_sample_ext.c -o /tmp/libsample_ext.so
cc -I crates/rtcl-capi/include crates/rtcl-capi/tests/c_host.c \
    -L target/debug -lrtcl_capi -Wl,-rpath,"$PWD/target/debug" -ldl \
    -o /tmp/rtcl_capi_host
/tmp/rtcl_capi_host /tmp/libsample_ext.so
