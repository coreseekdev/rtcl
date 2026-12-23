use rtcl_ir::{decode_unit, encode_unit, validate_unit};
use rtcl_parser::Compiler;

fn roundtrip(i: usize, src: &str) {
    let bc = Compiler::compile_script(src).unwrap_or_else(|e| panic!("compile {i}: {e}"));
    validate_unit(&bc).unwrap_or_else(|e| panic!("validate {i}: {e}"));
    let enc = encode_unit(&bc).unwrap_or_else(|e| panic!("encode {i}: {e}"));
    let dec = decode_unit(&enc).unwrap_or_else(|e| panic!("decode {i}: {e}"));
    assert_eq!(dec.ops(), bc.ops(), "ops mismatch {i}");
    assert_eq!(
        dec.source.as_ref(),
        bc.source.as_ref(),
        "source mismatch {i}"
    );
    assert_eq!(dec.sites.len(), bc.sites.len(), "sites mismatch {i}");
    assert_eq!(dec.kind as u8, bc.kind as u8);
    assert_eq!(dec.constants(), bc.constants());
    assert_eq!(dec.locals(), bc.locals());
    let enc2 = encode_unit(&dec).unwrap();
    assert_eq!(enc, enc2, "re-encode mismatch {i}");
}

#[test]
fn compiled_units_roundtrip_v1() {
    let scripts = [
        "set x 1\nset y [expr {$x + 2}]\nproc f {a b} { if {$a > $b} { return $a } else { return $b } }\nputs [f 1 2]",
        "proc loop {n} { set s 0; for {set i 0} {$i < $n} {incr i} { incr s $i }; return $s }\nputs [loop 10]",
        "foreach {a b} {1 2 3 4} { puts \"$a $b\" }\nset l [list a b {c d}]",
        "set s \"line1\\\nline2\"\n# comment\nproc args_p {args} { lindex $args 1 }\nargs_p -k 5",
        "proc u {} { return \"héllo 世界\" }\nputs [u]",
        "proc frob {} { foreach x {1 2 3} { incr acc $x }; return $acc }\nputs [frob]",
        "if {[string length abc] > 1} { puts yes } else { puts no }\nwhile {[set ::i 1] == 0} { break }\n",
        "set data [dict create a 1 b 2]\ndict for {k v} $data { lappend out \"$k=$v\" }\nputs $out",
    ];
    for (i, s) in scripts.iter().enumerate() {
        roundtrip(i, s);
    }
}
