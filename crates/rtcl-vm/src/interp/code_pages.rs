use rtcl_parser::ByteCode;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CodeAddr {
    pub page_no: u32,
    pub offset: u32,
}

impl CodeAddr {
    pub const INVALID: CodeAddr = CodeAddr {
        page_no: 0,
        offset: 0,
    };

    #[inline]
    pub const fn new(page_no: u32, offset: u32) -> Self {
        Self { page_no, offset }
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        self.page_no != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeKind {
    ByteCode,
    Wasm,
}

#[derive(Debug)]
pub struct CodePage {
    pub kind: CodeKind,
    pub epoch: u64,
    pub bytecode: Option<Rc<ByteCode>>,
    pub retired: bool,
}

#[derive(Debug, Default)]
pub struct CodePages {
    pages: Vec<CodePage>,
}

impl CodePages {
    pub fn install_bytecode(&mut self, code: Rc<ByteCode>) -> CodeAddr {
        let page_no = self.pages.len() as u32 + 1;
        self.pages.push(CodePage {
            kind: CodeKind::ByteCode,
            epoch: 1,
            bytecode: Some(code),
            retired: false,
        });
        CodeAddr::new(page_no, 0)
    }

    #[inline]
    pub fn page(&self, addr: CodeAddr) -> Option<&CodePage> {
        let idx = addr.page_no.checked_sub(1)? as usize;
        self.pages.get(idx)
    }

    #[inline]
    pub fn bytecode(&self, addr: CodeAddr) -> Option<&Rc<ByteCode>> {
        if addr.offset != 0 {
            return None;
        }
        let page = self.page(addr)?;
        if page.kind != CodeKind::ByteCode {
            return None;
        }
        page.bytecode.as_ref()
    }

    #[inline]
    pub fn bytecode_rc(&self, addr: CodeAddr) -> Option<Rc<ByteCode>> {
        self.bytecode(addr).cloned()
    }

    pub fn replace_bytecode(&mut self, addr: CodeAddr, code: Rc<ByteCode>) -> bool {
        if addr.offset != 0 {
            return false;
        }
        let Some(idx) = addr.page_no.checked_sub(1).map(|n| n as usize) else {
            return false;
        };
        let Some(page) = self.pages.get_mut(idx) else {
            return false;
        };
        if page.kind != CodeKind::ByteCode || page.retired {
            return false;
        }
        page.bytecode = Some(code);
        page.epoch = page.epoch.wrapping_add(1);
        true
    }

    pub fn retire(&mut self, addr: CodeAddr) -> bool {
        if addr.offset != 0 {
            return false;
        }
        let Some(idx) = addr.page_no.checked_sub(1).map(|n| n as usize) else {
            return false;
        };
        let Some(page) = self.pages.get_mut(idx) else {
            return false;
        };
        if page.retired {
            return false;
        }
        page.retired = true;
        page.epoch = page.epoch.wrapping_add(1);
        true
    }

    #[inline]
    pub fn epoch(&self, addr: CodeAddr) -> Option<u64> {
        self.page(addr).map(|p| p.epoch)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.pages.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtcl_parser::Compiler;

    #[test]
    fn install_resolve_replace_retire() {
        let mut pages = CodePages::default();
        let a = Compiler::compile_script("set x 1").unwrap();
        let b = Compiler::compile_script("set x 2").unwrap();
        let addr = pages.install_bytecode(Rc::new(a));
        assert!(addr.is_valid());
        assert_eq!(addr.offset, 0);
        let first_ptr = Rc::as_ptr(pages.bytecode(addr).unwrap());
        assert!(!pages.bytecode(addr).unwrap().ops().is_empty());
        assert_eq!(pages.epoch(addr), Some(1));
        assert!(pages.replace_bytecode(addr, Rc::new(b)));
        assert_ne!(first_ptr, Rc::as_ptr(pages.bytecode(addr).unwrap()));
        assert_eq!(pages.epoch(addr), Some(2));
        assert!(pages.retire(addr));
        assert!(!pages.retire(addr));
        assert!(pages.bytecode(addr).is_some());
        assert_eq!(pages.epoch(addr), Some(3));
        assert!(pages.bytecode(CodeAddr::new(addr.page_no, 1)).is_none());
        assert!(pages.bytecode(CodeAddr::new(addr.page_no + 1, 0)).is_none());
    }
}
