//! C99 数学函数后端（tcl::mathfunc:: 的 9.1 全集，TIP 745/TIP 521）。
//!
//! # 为什么 unix 目标直连系统 libm（extern "C"）
//!
//! tclsh 9.1 的 BuiltinFuncTable（generic/tclBasic.c）把 acosh/asinh/atanh/
//! cbrt/fdim/erf/erfc/exp2/expm1/tgamma/lgamma/log1p/log2/logb/nextafter/
//! remainder/trunc/copysign/fma/ldexp/frexp/modf/remquo 全部直映射到 C 库
//! 同名函数；oracle 与 rtcl 同机同 glibc，直连同一 `.so` 才能逐字节一致。
//! Rust std 的对应 f64 方法走的是 rust-libm（musl 移植），与 glibc 在最后
//! 一个 ulp 上**实测有分歧**（本机 pin 形：atanh(0.5)、cbrt(2)、
//! expm1(1) 都差 1 ulp），因此不能用作 unix 后端。
//!
//! 非 unix 目标（wasm32 等）退回 Rust std / 手写实现：wasm 门禁只要求
//! 编译通过与语义近似，不做逐字节钉形。
//!
//! # FFI 门控形（2026-12-15 统一，同 icu_ffi 门）
//!
//! unix 面的 cfg 形 = `all(unix, not(target_arch = "wasm32"))`（与
//! icu_ffi.rs / dynmod::native_dlopen_available 同一单形——门内是
//! libm extern + dlopen/dlsym 取符号路径，门外回落 = 既有纯 Rust 后端
//! （下方 `any(not(unix), target_arch = "wasm32")` mod sys）：cbrt 经
//! `f64::cbrt`（dlopen 仅服务 unix 侧逐字节钉形）。现工具链两 wasm
//! target（unknown-unknown / wasip1）的 rustc cfg 均无 unix family
//! （rustc --print cfg 实证），门外形与旧 `#[cfg(not(unix))]` 扩展等
//! 价——本统一对 wasm 组合防未来 target family 变更（wasi 系若打
//! unix 家族旗，dlopen/dlsym 声明即进链接面）。
//!
//! # errno 口径（Tcl_CheckDoubleResult，tclBasic.c）
//!
//! tclsh 清 errno 后调用 C 函数，然后：
//! - 结果 NaN（或 errno EDOM）→ `domain error: argument not in valid range`；
//! - errno ERANGE 且结果为 0.0 或 ±Inf → **接受**（溢出给 Inf、下溢给 0）；
//! - 其余 errno ≠ 0（glibc 的 subnormal 下溢即 ERANGE）→ 报错，文案按
//!   TclExprFloatError 取 `floating-point value too large to represent`。
//!
//! Rust 不经 errno，所以等价判定用结果分类实现：NaN→域错误；对 **实测
//! 会置 ERANGE** 的子正规结果函数（atanh/asinh/nextafter/erfc，本机
//! oracle 逐个探针确认）报 too-large；其余函数（erf/exp2/exp/log1p/cbrt/
//! fma/remainder/ldexp——同样逐个探针确认）子正规结果原样返回。

/// unix 后端：直连系统 libm（与 tclsh 同一实现，逐字节一致的前提）。
/// 每个 extern 都包一层安全函数——unsafe extern fn 指针不实现 Fn，
/// 包完才能与 wasm 后端共用同一分派面。门形同 icu_ffi 门（见模块头
/// FFI 门控形节）。
#[cfg(all(unix, not(target_arch = "wasm32")))]
pub(crate) mod sys {
    use crate::types::fn_rows;

    /// 真实 libm 符号名集中在一个子模块里，避免与上面的安全包装同名
    /// （E0428）；`lgamma` 等 POSIX 符号在 glibc 里带版本别名，直接用
    /// 默认符号名链接即可。
    macro_rules! libm {
        (
            [$($name:ident($($arg:ident: $ty:ty),*);)*]
            [$($rname:ident($($rarg:ident: $rty:ty),*) -> $rret:ty;)*]
        ) => {
            #[allow(non_snake_case, dead_code)]
            mod ffi {
                extern "C" {
                    $(pub fn $name($($arg: $ty),*) -> f64;)*
                    $(pub fn $rname($($rarg: $rty),*) -> $rret;)*
                }
            }
            $(
                pub(crate) fn $name($($arg: $ty),*) -> f64 {
                    unsafe { ffi::$name($($arg),*) }
                }
            )*
        };
    }
    libm! {
        [
        acosh(x: f64);
        asinh(x: f64);
        atanh(x: f64);
        fdim(x: f64, y: f64);
        erf(x: f64);
        erfc(x: f64);
        exp2(x: f64);
        expm1(x: f64);
        tgamma(x: f64);
        lgamma(x: f64);
        log1p(x: f64);
        log2(x: f64);
        logb(x: f64);
        nextafter(x: f64, y: f64);
        remainder(x: f64, y: f64);
        trunc(x: f64);
        copysign(x: f64, y: f64);
        fma(x: f64, y: f64, z: f64);
        ldexp(x: f64, exp: i32);
        ]
        [
        frexp(x: f64, exp: *mut i32) -> f64;
        modf(x: f64, iptr: *mut f64) -> f64;
        remquo(x: f64, y: f64, quo: *mut i32) -> f64;
        ]
    }

    /// cbrt 特殊：compiler-builtins（rust-libm）在静态对象里抢出了
    /// `cbrt`/`copysign`/`fdim`/`fma`/`trunc` 五个符号（nm 实测），
    /// `extern "C"` 声明会被绑到 rust-libm 的实现——cbrt 两家差 1 ulp
    /// （cbrt(2)：rust …732 vs glibc …734，tclsh 用 glibc）。经
    /// dlopen 既有 libm.so.6 + dlsym 取动态定义绕开静态劫持；dlopen
    /// 失败（病态环境）才退回 rust 实现。其余四个是 IEEE 精确运算，
    /// 两实现逐位相同，不受劫持影响。dlopen/dlsym 声明与取符号路径
    /// 整体在 [`cbrt_via_dlopen`]（同 icu_ffi 门）内——门外回落
    /// `f64::cbrt`（纯 Rust 对应物）。
    pub(crate) fn cbrt(x: f64) -> f64 {
        cbrt_via_dlopen(x).unwrap_or_else(|| x.cbrt())
    }

    /// cbrt 的 dlopen 取符号路径（绕 compiler-builtins 静态劫持）——
    /// dlopen/dlsym 声明整体在闸内（同 icu_ffi 门），wasm 组合该 FFI
    /// 不进链接面。
    fn cbrt_via_dlopen(x: f64) -> Option<f64> {
        type CbrtFn = unsafe extern "C" fn(f64) -> f64;
        unsafe extern "C" {
            fn dlopen(
                filename: *const std::os::raw::c_char,
                flags: std::os::raw::c_int,
            ) -> *mut core::ffi::c_void;
            fn dlsym(
                handle: *mut core::ffi::c_void,
                symbol: *const std::os::raw::c_char,
            ) -> *mut core::ffi::c_void;
        }
        static CBRT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let addr = *CBRT.get_or_init(|| unsafe {
            let handle = dlopen(b"libm.so.6\0".as_ptr() as *const std::os::raw::c_char, 1);
            if handle.is_null() {
                return 0;
            }
            dlsym(handle, b"cbrt\0".as_ptr() as *const std::os::raw::c_char) as usize
        });
        if addr != 0 {
            let f: CbrtFn = unsafe { std::mem::transmute(addr) };
            return Some(unsafe { f(x) });
        }
        None
    }
    pub(crate) fn frexp(x: f64) -> (f64, i32) {
        let mut e = 0i32;
        let f = unsafe { ffi::frexp(x, &mut e) };
        (f, e)
    }
    pub(crate) fn modf(x: f64) -> (f64, f64) {
        let mut i = 0.0f64;
        let f = unsafe { ffi::modf(x, &mut i) };
        (i, f)
    }
    pub(crate) fn remquo(x: f64, y: f64) -> (f64, i32) {
        let mut q = 0i32;
        let r = unsafe { ffi::remquo(x, y, &mut q) };
        (r, q)
    }
}

/// 非 unix 后端：Rust std 有稳定实现的走 std，其余手写（wasm 编译面）。
/// 门形同 icu_ffi 门外侧（见模块头 FFI 门控形节）。
#[cfg(any(not(unix), target_arch = "wasm32"))]
pub(crate) mod sys {

    macro_rules! std_unary {
        ($($name:ident, $method:ident);* $(;)?) => {
            $(
                pub(crate) fn $name(x: f64) -> f64 {
                    x.$method()
                }
            )*
        };
    }
    std_unary!(
        acosh, acosh;
        asinh, asinh;
        atanh, atanh;
        cbrt, cbrt;
        exp2, exp2;
        expm1, exp_m1;
        log1p, ln_1p;
        log2, log2;
        trunc, trunc;
    );
    pub(crate) fn fdim(x: f64, y: f64) -> f64 {
        (x - y).max(0.0)
    }
    pub(crate) fn erf(x: f64) -> f64 {
        erfc(x)
    }
    /// Abramowitz–Stegun 7.1.26 的互补误差函数近似（仅 wasm 编译面；
    /// 非逐字节钉形目标）。
    pub(crate) fn erfc(x: f64) -> f64 {
        let (a1, a2, a3, a4, a5, p) = (
            0.254829592f64,
            -0.284496736,
            1.421413741,
            -1.453152027,
            1.061405429,
            0.3275911,
        );
        let sign = if x < 0.0 { -1.0 } else { 1.0 };
        let x = x.abs();
        let t = 1.0 / (1.0 + p * x);
        let y = 1.0 - ((((t * a5 + a4) * t + a3) * t + a2) * t + a1) * t * (-x * x).exp();
        sign * y
    }
    /// Lanczos 近似（g=7, n=9；仅 wasm 编译面）。极点（非正整数）给 NaN。
    pub(crate) fn tgamma(x: f64) -> f64 {
        if x < 0.5 {
            let s = (core::f64::consts::PI * x).sin();
            if s == 0.0 {
                return f64::NAN;
            }
            return core::f64::consts::PI / (s * tgamma(1.0 - x));
        }
        const G: f64 = 7.0;
        const C: [f64; 9] = [
            0.99999999999980993,
            676.5203681218851,
            -1259.1392167224028,
            771.32342877765313,
            -176.61502916214059,
            12.507343278686905,
            -0.13857109526572012,
            9.9843695780195716e-6,
            1.5056327351493116e-7,
        ];
        let (z, t) = (x - 1.0, x - 1.0 + G - 0.5);
        let mut a = C[0];
        for (i, c) in C.iter().enumerate().skip(1) {
            a += c / (z + i as f64);
        }
        let w = t / (2.0 * core::f64::consts::PI);
        (0.5 * core::f64::consts::PI + w.sin()) * a * t.powf(z + 0.5) * (-t).exp()
    }
    pub(crate) fn lgamma(x: f64) -> f64 {
        if x == 0.0 || x.is_infinite() || (x < 0.0 && x.fract() == 0.0) {
            return f64::INFINITY;
        }
        tgamma(x).abs().ln()
    }
    pub(crate) fn logb(x: f64) -> f64 {
        if x == 0.0 {
            return f64::NEG_INFINITY;
        }
        let e = x.abs().log2().floor();
        let m = x.abs() / 2f64.powf(e);
        if (0.5..1.0).contains(&m) {
            e - 1.0
        } else {
            e
        }
    }
    pub(crate) fn nextafter(x: f64, y: f64) -> f64 {
        if x.is_nan() || y.is_nan() {
            return f64::NAN;
        }
        if x == y {
            return y;
        }
        if x == 0.0 {
            return if y.is_sign_negative() {
                -f64::from_bits(1)
            } else {
                f64::from_bits(1)
            };
        }
        let mut bits = x.to_bits();
        bits = if (y > x) == (x.is_sign_negative()) {
            bits.wrapping_sub(1)
        } else {
            bits.wrapping_add(1)
        };
        f64::from_bits(bits)
    }
    pub(crate) fn remainder(x: f64, y: f64) -> f64 {
        if y.is_infinite() && !x.is_infinite() {
            return x;
        }
        if x.is_nan() || y.is_nan() || y == 0.0 || x.is_infinite() {
            return f64::NAN;
        }
        let r = x - (x / y).round_ties_even() * y;
        if r == 0.0 {
            f64::copysign(0.0, x)
        } else {
            r
        }
    }
    pub(crate) fn copysign(x: f64, y: f64) -> f64 {
        x.copysign(y)
    }
    pub(crate) fn fma(x: f64, y: f64, z: f64) -> f64 {
        x.mul_add(y, z)
    }
    pub(crate) fn frexp(x: f64) -> (f64, i32) {
        if x == 0.0 || !x.is_finite() {
            return (x, 0);
        }
        let lg = x.abs().log2();
        let mut e = lg.floor() as i32 + 1;
        let mut f = x / 2f64.powi(e);
        if f.abs() >= 1.0 {
            e += 1;
            f /= 2.0;
        } else if f.abs() < 0.5 {
            e -= 1;
            f *= 2.0;
        }
        (f, e)
    }
    pub(crate) fn ldexp(x: f64, exp: i32) -> f64 {
        if x == 0.0 || !x.is_finite() {
            return x;
        }
        let (big, small) = (exp / 2, exp - exp / 2);
        let s = 2f64.powi(big.clamp(-2200, 2200)) * 2f64.powi(small.clamp(-2200, 2200));
        x * s
    }
    pub(crate) fn modf(x: f64) -> (f64, f64) {
        let f = x.trunc();
        let r = x - f;
        (f, if r == 0.0 { f64::copysign(0.0, x) } else { r })
    }
    pub(crate) fn remquo(x: f64, y: f64) -> (f64, i32) {
        let r = remainder(x, y);
        let mut q = ((x / y).round_ties_even() as i64 & 0x7) as i32;
        if (x < 0.0) != (y < 0.0) {
            q -= 8;
        }
        (r, q)
    }
}
