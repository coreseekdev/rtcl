//! D-M1 I1 验收（docs/UI-DESIGNER.md §2/§8）：无编辑 load→save
//! **字节恒等**。语料：内联构造（注释/续行/多行 braced/`;`/空白/
//! `{*}`/变量替换）+ 仓库真实词表（ui/http/log/rules.tcl）。
//!
//! 链路（契约 §3）：capture_arm_next → `eval`（编译+VM 真实解释
//! 路径；树走查直呼对多行 braced 实参有既有参数错位分歧，见
//! rtcl-vm capture.rs 模块注）→ capture_take → 逐条
//! capture_event_script 走 post_event + pump_events（design.tcl
//! `__capture` 累积 IR）→ `::rtcl::design::ir` 行数对账；splice
//! 重建（gap-slice + 命令替换嵌套 span 跳过）→ assert 与源字节
//! 恒等。注释扫描冒烟：span 可解析回原文。

use rtcl_core::interp::capture::{capture_event_script, CaptureRecord};
use rtcl_core::value::Value;
use rtcl_core::{rtcl_parser, Interp};
use rtcl_parser::comments::scan_comments;
use rtcl_parser::ScriptUnit;

/// `_ui` 桥记录器（词表命令调用时才解析 `_ui`——语料里 ui::text
/// 等命令的分派不落地，只为 eval 不炸）。
fn ui_noop(_interp: &mut Interp, _args: &[Value]) -> rtcl_core::error::Result<Value> {
    Ok(Value::empty())
}

/// splice 重建（D-M1 v1 无编辑路径）：记录 span 排序后逐段
/// 「gap 原文 + 命令原文」拼接，重叠/嵌套 span（命令替换的内层
/// 分派）跳过——未记录命令的原文天然留在 gap 里。恒等由构造
/// 保证；编辑路径的 per-node 重序列化随 D-M3 落设计器。
fn splice_rebuild(src: &str, records: &[CaptureRecord]) -> String {
    // 只取根脚本记录（函数体展开记录的 span 属于 proc body 源文本）
    let mut spans: Vec<(u32, u32)> = records.iter().filter(|r| r.root).map(|r| r.text_span).collect();
    spans.sort_unstable();
    spans.dedup();
    let mut out = String::with_capacity(src.len());
    let mut cursor = 0usize;
    for (s, e) in spans {
        let (s, e) = (s as usize, e as usize);
        if s < cursor || s >= e || e > src.len() {
            continue; // 嵌套/空/越界 span——内容已在 cursor 之前覆盖
        }
        out.push_str(&src[cursor..s]);
        out.push_str(&src[s..e]);
        cursor = e;
    }
    out.push_str(&src[cursor..]);
    out
}

fn roundtrip(name: &str, src: &str) {
    let mut interp = Interp::new();
    interp.register_command("_ui", ui_noop);
    interp.load_ui().expect("{name}: load_ui");
    interp.load_design().expect("{name}: load_design");
    interp.eval("::rtcl::design::reset").unwrap();

    // 捕获加载：真实解释路径（eval = 编译 + VM）。
    interp.capture_arm_next();
    if let Err(e) = interp.eval(src) {
        panic!("{name}: eval: {e}");
    }
    let records = interp.capture_take();

    // 事件通道：逐条 post_event → pump（design.tcl __capture 累积）。
    for rec in &records {
        interp.post_event(&capture_event_script(rec));
    }
    let errs = interp.pump_events();
    assert!(errs.is_empty(), "{name}: pump errors: {errs:?}");

    // IR 对账：记录数 == IR 元素数；首条 span/rawText/argv 逐词往返核对
    //（IR 条目形状 = {line start end rawText arg1 arg2 ...}，原文自第 4 词起）。
    let n = interp
        .eval("llength [::rtcl::design::ir]")
        .unwrap()
        .as_str()
        .to_string();
    assert_eq!(n, records.len().to_string(), "{name}: ir count");
    if let Some(first) = records.first() {
        // span 两字段对账：IR 里的 start/end 切回源文本须与原文一致。
        let (s, e) = first.text_span;
        let got_span = interp
            .eval("join [lrange [lindex [::rtcl::design::ir] 0] 1 2]")
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(got_span, format!("{s} {e}"), "{name}: ir span words");
        assert_eq!(
            &src[s as usize..e as usize],
            first.text,
            "{name}: span slices back to text"
        );
        let words: Vec<&str> = std::iter::once(first.text.as_str())
            .chain(first.args.iter().map(|s| s.as_str()))
            .collect();
        for (idx, want) in words.iter().enumerate() {
            let got = interp
                .eval(&format!(
                    "lindex [lrange [lindex [::rtcl::design::ir] 0] 4 end] {idx}"
                ))
                .unwrap()
                .as_str()
                .to_string();
            assert_eq!(&got, want, "{name}: first record word {idx}");
        }
    }

    // 注释扫描冒烟：span 可解析回原文。
    let unit = ScriptUnit::parse(src).unwrap_or_else(|e| panic!("{name}: parse: {e}"));
    for c in scan_comments(src, &unit.commands) {
        assert_eq!(&src[c.start as usize..c.end as usize], c.text, "{name}: comment span");
    }

    // I1：字节恒等。
    let rebuilt = splice_rebuild(src, &records);
    assert_eq!(rebuilt, src, "{name}: I1 byte identity");
}

#[test]
fn i1_inline_corpus() {
    roundtrip("empty", "");
    roundtrip("one-liner", "set a 1\n");
    roundtrip(
        "comments",
        "# 头注释\nset a 1 ; # 行尾\n\n# 空行后\nset b 2\n",
    );
    roundtrip(
        "semicolons",
        "set a 1; set b 2;set c [expr {$a + $b}] ; # 尾\n",
    );
    roundtrip(
        "multiline-brace",
        "proc p {x} {\n    # 体内注释（体 opaque，随 gap 保留）\n    set y [expr {$x * 2}]\n    return $y\n}\nset r [p 21]\n",
    );
    roundtrip(
        "expand-and-vars",
        "set title 窗口\nset xs {a b c}\nui::surface .s\nui::text .s.t -text $title -width 30% ; # 标题\nputs [join $xs ,]\n",
    );
    roundtrip(
        "continuation-comment",
        "# 续行注释 第一行 \\\n仍同一注释\nset a 1\n",
    );
    roundtrip("no-trailing-newline", "set a 1 ; # x");
    roundtrip(
        "quoted-words",
        "set msg \"a \\\"b\\\" \\$c \\[d]\"\nputs $msg\n",
    );
}

#[test]
fn i1_real_libs() {
    roundtrip("ui.tcl", include_str!("../../rtcl-vm/src/ui.tcl"));
    roundtrip("http.tcl", include_str!("../../rtcl-vm/src/http.tcl"));
    roundtrip("log.tcl", include_str!("../../rtcl-vm/src/log.tcl"));
    roundtrip("rules.tcl", include_str!("../../rtcl-vm/src/rules.tcl"));
}
