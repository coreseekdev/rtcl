use rtcl_vm::interp::Interp;

#[test]
fn repl_inputs_append_rtbs_units_preserving_prefix() {
    let mut interp = Interp::new();
    let mut stream = Vec::new();
    assert_eq!(
        interp
            .eval_record_stream("set x 1", &mut stream)
            .unwrap()
            .as_str(),
        "1"
    );
    let prefix = stream.clone();
    assert_eq!(&stream[..4], b"RTBS");
    assert_eq!(
        interp
            .eval_record_stream("set y [expr {$x + 2}]", &mut stream)
            .unwrap()
            .as_str(),
        "3"
    );
    assert!(
        stream.starts_with(&prefix),
        "existing RTBS prefix must stay byte-identical"
    );
    let units = rtcl_ir::decode_stream(&stream).expect("decode RTBS stream");
    assert_eq!(units.len(), 2);
    assert_eq!(units[0].source.as_ref(), "set x 1");
    assert_eq!(units[1].source.as_ref(), "set y [expr {$x + 2}]");
    assert!(units.iter().all(|u| !u.ops().is_empty()));
    // A parse error leaves the stream prefix untouched.
    let before = stream.clone();
    assert!(interp.eval_record_stream("set x {", &mut stream).is_err());
    assert_eq!(stream, before);
}
