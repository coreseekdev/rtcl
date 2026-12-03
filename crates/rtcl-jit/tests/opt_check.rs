// temp diagnostic: wasm-opt roundtrip on tail-call module (deleted after C2d verify)
use wasmparser::{Parser, Payload, Operator};

#[test]
fn opt_tail_roundtrip() {
    for path in ["/tmp/tsum-raw.wasm", "/tmp/tsum-opt.wasm"] {
        let data = std::fs::read(path).expect("read module");
        let engine = wasmi::Engine::default();
        wasmi::Module::new(&engine, &data).expect("wasmi validates");
        let mut found = 0usize;
        for payload in Parser::new(0).parse_all(&data) {
            if let Payload::CodeSectionEntry(body) = payload.expect("parse") {
                let rd = match body.get_operators_reader() {
                    Ok(rd) => rd,
                    Err(_) => continue,
                };
                for item in rd.into_iter_with_offsets() {
                    let (op, _) = match item {
                        Ok(pair) => pair,
                        Err(_) => break,
                    };
                    if matches!(op, Operator::ReturnCall { .. }) {
                        found += 1;
                    }
                }
            }
        }
        println!("{path}: validates OK, return_call ops = {found}");
        if path.ends_with("raw.wasm") {
            assert!(found >= 1, "raw module should contain return_call");
        }
    }
}
