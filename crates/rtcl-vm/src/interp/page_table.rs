use rtcl_parser::ByteCode;
use std::any::Any;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageId {
    page_no: u32,
    epoch: u64,
}

impl PageId {
    #[inline]
    pub const fn new(page_no: u32, epoch: u64) -> Self {
        Self { page_no, epoch }
    }

    #[inline]
    pub const fn page_no(self) -> u32 {
        self.page_no
    }

    #[inline]
    pub const fn epoch(self) -> u64 {
        self.epoch
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodeKind {
    ByteCode,
    Wasm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageKind {
    Code(CodeKind),
    Stack,
    Data,
    Object,
    String,
    Resource,
}

impl PageKind {
    #[inline]
    pub const fn is_code(self) -> bool {
        matches!(self, PageKind::Code(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageHeader {
    pub kind: PageKind,
    pub epoch: u64,
    pub retired: bool,
}

pub enum PageData {
    ByteCode(Rc<ByteCode>),
    Wasm(Rc<[u8]>),
    Bytes(Vec<u8>),
    Typed(Box<dyn Any>),
    Released,
}

impl std::fmt::Debug for PageData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PageData::ByteCode(code) => f.debug_tuple("ByteCode").field(code).finish(),
            PageData::Wasm(bytes) => f.debug_tuple("Wasm").field(bytes).finish(),
            PageData::Bytes(bytes) => f.debug_tuple("Bytes").field(bytes).finish(),
            PageData::Typed(_) => f.write_str("Typed(..)"),
            PageData::Released => f.write_str("Released"),
        }
    }
}

#[derive(Debug)]
pub struct Page {
    pub header: PageHeader,
    pub data: PageData,
    entries: Vec<u32>,
}

impl Page {
    #[inline]
    pub fn kind(&self) -> PageKind {
        self.header.kind
    }

    #[inline]
    pub fn epoch(&self) -> u64 {
        self.header.epoch
    }

    #[inline]
    pub fn is_retired(&self) -> bool {
        self.header.retired
    }

    #[inline]
    pub fn entries(&self) -> &[u32] {
        &self.entries
    }

    #[inline]
    pub fn entry_offset(&self, index: u32) -> Option<u32> {
        self.entries.get(index as usize).copied()
    }

    #[inline]
    pub fn is_released(&self) -> bool {
        matches!(self.data, PageData::Released)
    }

    #[inline]
    pub fn bytecode(&self) -> Option<&Rc<ByteCode>> {
        match &self.data {
            PageData::ByteCode(code) => Some(code),
            _ => None,
        }
    }

    #[inline]
    pub fn wasm_bytes(&self) -> Option<&Rc<[u8]>> {
        match &self.data {
            PageData::Wasm(bytes) => Some(bytes),
            _ => None,
        }
    }

    #[inline]
    pub fn bytes(&self) -> Option<&[u8]> {
        match &self.data {
            PageData::Bytes(bytes) => Some(bytes),
            PageData::Typed(value) => value.downcast_ref::<Vec<u8>>().map(Vec::as_slice),
            _ => None,
        }
    }

    #[inline]
    pub fn bytes_mut(&mut self) -> Option<&mut Vec<u8>> {
        match &mut self.data {
            PageData::Bytes(bytes) => Some(bytes),
            PageData::Typed(value) => value.downcast_mut::<Vec<u8>>(),
            _ => None,
        }
    }

    #[inline]
    pub fn typed<T: 'static>(&self) -> Option<&T> {
        match &self.data {
            PageData::Typed(value) => value.downcast_ref::<T>(),
            _ => None,
        }
    }

    #[inline]
    pub fn typed_mut<T: 'static>(&mut self) -> Option<&mut T> {
        match &mut self.data {
            PageData::Typed(value) => value.downcast_mut::<T>(),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct PageTable {
    pages: Vec<Page>,
    free_pages: Vec<u32>,
}

impl PageTable {
    pub fn install_bytecode(&mut self, code: Rc<ByteCode>) -> CodeAddr {
        let page_no = self.pages.len() as u32 + 1;
        self.pages.push(Page {
            header: PageHeader {
                kind: PageKind::Code(CodeKind::ByteCode),
                epoch: 1,
                retired: false,
            },
            data: PageData::ByteCode(code),
            entries: vec![0],
        });
        CodeAddr::new(page_no, 0)
    }

    pub fn install_bytecode_entries(&mut self, code: Rc<ByteCode>, entries: &[u32]) -> Option<u32> {
        if entries.is_empty()
            || !entries.windows(2).all(|w| w[0] < w[1])
            || entries
                .iter()
                .any(|&entry| entry as usize > code.ops().len())
        {
            return None;
        }
        let page_no = self.pages.len() as u32 + 1;
        self.pages.push(Page {
            header: PageHeader {
                kind: PageKind::Code(CodeKind::ByteCode),
                epoch: 1,
                retired: false,
            },
            data: PageData::ByteCode(code),
            entries: entries.to_vec(),
        });
        Some(page_no)
    }

    pub fn install_wasm(&mut self, bytes: Rc<[u8]>) -> CodeAddr {
        let page_no = self.pages.len() as u32 + 1;
        self.pages.push(Page {
            header: PageHeader {
                kind: PageKind::Code(CodeKind::Wasm),
                epoch: 1,
                retired: false,
            },
            data: PageData::Wasm(bytes),
            entries: vec![0],
        });
        CodeAddr::new(page_no, 0)
    }

    pub fn install_wasm_entries(&mut self, bytes: Rc<[u8]>, entries: &[u32]) -> Option<u32> {
        if entries.is_empty()
            || !entries.windows(2).all(|w| w[0] < w[1])
            || entries.iter().any(|&entry| entry as usize > bytes.len())
        {
            return None;
        }
        let page_no = self.pages.len() as u32 + 1;
        self.pages.push(Page {
            header: PageHeader {
                kind: PageKind::Code(CodeKind::Wasm),
                epoch: 1,
                retired: false,
            },
            data: PageData::Wasm(bytes),
            entries: entries.to_vec(),
        });
        Some(page_no)
    }

    pub fn alloc_bytes_page(&mut self, kind: PageKind) -> u32 {
        self.alloc_typed_page(kind, Vec::<u8>::new())
    }

    pub fn alloc_typed_page<T: 'static>(&mut self, kind: PageKind, value: T) -> u32 {
        let data = PageData::Typed(Box::new(value));
        if let Some(page_no) = self.free_pages.pop() {
            let page = &mut self.pages[(page_no - 1) as usize];
            debug_assert!(page.header.retired && page.is_released());
            page.header = PageHeader {
                kind,
                epoch: page.header.epoch.wrapping_add(1),
                retired: false,
            };
            page.data = data;
            page.entries.clear();
            return page_no;
        }
        let page_no = self.pages.len() as u32 + 1;
        self.pages.push(Page {
            header: PageHeader {
                kind,
                epoch: 1,
                retired: false,
            },
            data,
            entries: Vec::new(),
        });
        page_no
    }

    pub fn alloc_typed_page_id<T: 'static>(&mut self, kind: PageKind, value: T) -> PageId {
        let page_no = self.alloc_typed_page(kind, value);
        self.page_id(page_no)
            .expect("freshly allocated typed page has a generation")
    }

    #[inline]
    pub fn page_id(&self, page_no: u32) -> Option<PageId> {
        let page = self.page_by_no(page_no)?;
        (!page.header.retired).then(|| PageId::new(page_no, page.header.epoch))
    }

    #[inline]
    pub fn page_by_id(&self, id: PageId) -> Option<&Page> {
        if id.page_no() == 0 {
            return None;
        }
        let page = self.page_by_no(id.page_no())?;
        (!page.header.retired && page.header.epoch == id.epoch()).then_some(page)
    }

    #[inline]
    pub fn page_mut_by_id(&mut self, id: PageId) -> Option<&mut Page> {
        if id.page_no() == 0 {
            return None;
        }
        let page = self.page_mut_by_no(id.page_no())?;
        (!page.header.retired && page.header.epoch == id.epoch()).then_some(page)
    }

    #[inline]
    pub fn is_current(&self, id: PageId) -> bool {
        self.page_by_id(id).is_some()
    }

    #[inline]
    pub fn typed_by_id<T: 'static>(&self, id: PageId) -> Option<&T> {
        self.page_by_id(id)?.typed::<T>()
    }

    #[inline]
    pub fn typed_mut_by_id<T: 'static>(&mut self, id: PageId) -> Option<&mut T> {
        self.page_mut_by_id(id)?.typed_mut::<T>()
    }

    #[inline]
    pub fn typed<T: 'static>(&self, page_no: u32) -> Option<&T> {
        self.page_by_no(page_no)?.typed::<T>()
    }

    #[inline]
    pub fn typed_mut<T: 'static>(&mut self, page_no: u32) -> Option<&mut T> {
        self.page_mut_by_no(page_no)?.typed_mut::<T>()
    }

    pub fn retire_page(&mut self, page_no: u32) -> bool {
        let Some(page) = self.page_mut_by_no(page_no) else {
            return false;
        };
        if page.header.retired {
            return false;
        }
        page.header.retired = true;
        page.header.epoch = page.header.epoch.wrapping_add(1);
        true
    }

    pub fn release_retired(&mut self, page_no: u32) -> bool {
        let Some(page) = self.page_mut_by_no(page_no) else {
            return false;
        };
        if !page.header.retired || page.is_released() {
            return false;
        }
        page.data = PageData::Released;
        true
    }

    pub fn recycle_released(&mut self, page_no: u32) -> bool {
        let Some(page) = self.page_by_no(page_no) else {
            return false;
        };
        if page.kind().is_code()
            || !page.header.retired
            || !page.is_released()
            || self.free_pages.contains(&page_no)
        {
            return false;
        }
        self.free_pages.push(page_no);
        true
    }

    pub fn reclaim_retired(&mut self) -> usize {
        let mut released = 0;
        for page in &mut self.pages {
            if page.header.retired && !page.is_released() {
                page.data = PageData::Released;
                released += 1;
            }
        }
        released
    }

    #[inline]
    pub fn is_released(&self, page_no: u32) -> bool {
        self.page_by_no(page_no).is_some_and(Page::is_released)
    }

    pub fn append_bytes(&mut self, page_no: u32, data: &[u8]) -> Option<(u32, u32)> {
        let page = self.page_mut_by_no(page_no)?;
        if page.header.kind.is_code() || page.header.retired {
            return None;
        }
        let bytes = page.bytes_mut()?;
        let off = u32::try_from(bytes.len()).ok()?;
        let len = u32::try_from(data.len()).ok()?;
        bytes.extend_from_slice(data);
        Some((off, len))
    }

    #[inline]
    pub fn page(&self, addr: CodeAddr) -> Option<&Page> {
        self.page_by_no(addr.page_no)
    }

    #[inline]
    pub fn page_by_no(&self, page_no: u32) -> Option<&Page> {
        let idx = page_no.checked_sub(1)? as usize;
        self.pages.get(idx)
    }

    #[inline]
    pub fn page_mut_by_no(&mut self, page_no: u32) -> Option<&mut Page> {
        let idx = page_no.checked_sub(1)? as usize;
        self.pages.get_mut(idx)
    }

    #[inline]
    pub fn bytecode(&self, addr: CodeAddr) -> Option<&Rc<ByteCode>> {
        let page = self.page(addr)?;
        if page.kind() != PageKind::Code(CodeKind::ByteCode) {
            return None;
        }
        page.entry_offset(addr.offset)?;
        page.bytecode()
    }

    #[inline]
    pub fn bytecode_entry(&self, addr: CodeAddr) -> Option<(&Rc<ByteCode>, u32)> {
        let page = self.page(addr)?;
        if page.kind() != PageKind::Code(CodeKind::ByteCode) {
            return None;
        }
        let pc = page.entry_offset(addr.offset)?;
        Some((page.bytecode()?, pc))
    }

    #[inline]
    pub fn bytecode_rc(&self, addr: CodeAddr) -> Option<Rc<ByteCode>> {
        self.bytecode(addr).cloned()
    }

    #[inline]
    pub fn wasm_bytes(&self, addr: CodeAddr) -> Option<&Rc<[u8]>> {
        let page = self.page(addr)?;
        if page.kind() != PageKind::Code(CodeKind::Wasm) {
            return None;
        }
        page.entry_offset(addr.offset)?;
        page.wasm_bytes()
    }

    #[inline]
    pub fn wasm_entry(&self, addr: CodeAddr) -> Option<u32> {
        let page = self.page(addr)?;
        if page.kind() != PageKind::Code(CodeKind::Wasm) {
            return None;
        }
        page.entry_offset(addr.offset)
    }

    pub fn replace_bytecode(&mut self, addr: CodeAddr, code: Rc<ByteCode>) -> bool {
        let Some(page) = self.page_mut_by_no(addr.page_no) else {
            return false;
        };
        if page.kind() != PageKind::Code(CodeKind::ByteCode)
            || page.header.retired
            || page.entry_offset(addr.offset).is_none()
            || page
                .entries
                .iter()
                .any(|&entry| entry as usize > code.ops().len())
        {
            return false;
        }
        page.data = PageData::ByteCode(code);
        page.header.epoch = page.header.epoch.wrapping_add(1);
        true
    }

    pub fn replace_wasm(&mut self, addr: CodeAddr, bytes: Rc<[u8]>) -> bool {
        let Some(page) = self.page_mut_by_no(addr.page_no) else {
            return false;
        };
        if page.kind() != PageKind::Code(CodeKind::Wasm)
            || page.header.retired
            || page.entry_offset(addr.offset).is_none()
            || page
                .entries
                .iter()
                .any(|&entry| entry as usize > bytes.len())
        {
            return false;
        }
        page.data = PageData::Wasm(bytes);
        page.header.epoch = page.header.epoch.wrapping_add(1);
        true
    }

    pub fn retire(&mut self, addr: CodeAddr) -> bool {
        let Some(page) = self.page_mut_by_no(addr.page_no) else {
            return false;
        };
        if page.entries.get(addr.offset as usize).is_none() {
            return false;
        }
        if page.header.retired {
            return false;
        }
        page.header.retired = true;
        page.header.epoch = page.header.epoch.wrapping_add(1);
        true
    }

    #[inline]
    pub fn epoch(&self, addr: CodeAddr) -> Option<u64> {
        self.page(addr).map(|p| p.header.epoch)
    }

    #[inline]
    pub fn header(&self, addr: CodeAddr) -> Option<PageHeader> {
        self.page(addr).map(|p| p.header)
    }

    #[inline]
    pub fn page_kind(&self, page_no: u32) -> Option<PageKind> {
        self.page_by_no(page_no).map(Page::kind)
    }

    #[inline]
    pub fn page_bytes_by_id(&self, id: PageId) -> Option<&[u8]> {
        self.page_by_id(id)?.bytes()
    }

    #[inline]
    pub fn page_bytes_mut_by_id(&mut self, id: PageId) -> Option<&mut Vec<u8>> {
        self.page_mut_by_id(id)?.bytes_mut()
    }

    pub fn append_bytes_by_id(&mut self, id: PageId, bytes: &[u8]) -> Option<(u32, u32)> {
        let page = self.page_mut_by_id(id)?;
        if page.kind() != PageKind::String {
            return None;
        }
        let buf = page.bytes_mut()?;
        let off = u32::try_from(buf.len()).ok()?;
        let len = u32::try_from(bytes.len()).ok()?;
        buf.extend_from_slice(bytes);
        Some((off, len))
    }

    #[inline]
    pub fn page_bytes(&self, page_no: u32) -> Option<&[u8]> {
        self.page_by_no(page_no)?.bytes()
    }

    #[inline]
    pub fn page_bytes_mut(&mut self, page_no: u32) -> Option<&mut Vec<u8>> {
        self.page_mut_by_no(page_no)?.bytes_mut()
    }

    #[inline]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    #[inline]
    pub fn bytes_used(&self) -> usize {
        self.pages
            .iter()
            .map(|page| match &page.data {
                PageData::ByteCode(_) => 0,
                PageData::Wasm(bytes) => bytes.len(),
                PageData::Bytes(bytes) => bytes.len(),
                PageData::Typed(_) => 0,
                PageData::Released => 0,
            })
            .sum()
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
        let mut pages = PageTable::default();
        let a = Compiler::compile_script("set x 1").unwrap();
        let b = Compiler::compile_script("set x 2").unwrap();
        let addr = pages.install_bytecode(Rc::new(a));
        assert!(addr.is_valid());
        assert_eq!(addr.offset, 0);
        let first_ptr = Rc::as_ptr(pages.bytecode(addr).unwrap());
        assert!(!pages.bytecode(addr).unwrap().ops().is_empty());
        assert_eq!(pages.epoch(addr), Some(1));
        assert_eq!(
            pages.header(addr).map(|h| h.kind),
            Some(PageKind::Code(CodeKind::ByteCode))
        );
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

    #[test]
    fn retired_pages_release_payloads_without_reusing_numbers() {
        let mut pages = PageTable::default();
        let a = pages.install_bytecode(Rc::new(Compiler::compile_script("set x 1").unwrap()));
        let b = pages.install_bytecode(Rc::new(Compiler::compile_script("set x 2").unwrap()));
        assert!(!pages.release_retired(a.page_no));
        assert!(!pages.is_released(a.page_no));
        assert!(pages.retire(a));
        assert!(pages.bytecode(a).is_some());
        assert!(pages.release_retired(a.page_no));
        assert!(pages.is_released(a.page_no));
        assert!(pages.bytecode(a).is_none());
        assert_eq!(
            pages.page_kind(a.page_no),
            Some(PageKind::Code(CodeKind::ByteCode))
        );
        assert!(pages.header(a).unwrap().retired);
        assert!(!pages.release_retired(a.page_no));
        assert_eq!(pages.reclaim_retired(), 0);
        assert!(pages.retire(b));
        assert_eq!(pages.reclaim_retired(), 1);
        assert!(pages.is_released(b.page_no));
        assert!(pages.bytecode(b).is_none());
        let c = pages.install_bytecode(Rc::new(Compiler::compile_script("set x 3").unwrap()));
        assert_eq!(c.page_no, 3);
        assert_eq!(pages.page_count(), 3);
    }

    #[test]
    fn code_pages_support_multiple_entries() {
        let mut pages = PageTable::default();
        let code = Rc::new(Compiler::compile_script("set a 1\nset b 2\nreturn 3").unwrap());
        assert!(code.ops().len() >= 3);
        let page_no = pages
            .install_bytecode_entries(Rc::clone(&code), &[0, 2])
            .unwrap();
        let entry0 = CodeAddr::new(page_no, 0);
        let entry1 = CodeAddr::new(page_no, 1);
        assert_eq!(pages.bytecode_entry(entry0).map(|(_, pc)| pc), Some(0));
        assert_eq!(pages.bytecode_entry(entry1).map(|(_, pc)| pc), Some(2));
        assert!(pages.bytecode(CodeAddr::new(page_no, 2)).is_none());
        assert!(pages.bytecode_entry(CodeAddr::new(page_no, 2)).is_none());
        assert!(pages
            .install_bytecode_entries(Rc::clone(&code), &[2, 1])
            .is_none());
        assert!(pages
            .install_bytecode_entries(Rc::clone(&code), &[0, code.ops().len() as u32 + 1])
            .is_none());
        assert!(pages.replace_bytecode(
            entry1,
            Rc::new(Compiler::compile_script("set c 1").unwrap())
        ));
        assert_eq!(pages.bytecode_entry(entry1).map(|(_, pc)| pc), Some(2));
        assert!(pages.retire(CodeAddr::new(page_no, 2)) == false);
        assert!(pages.retire(entry1));
        assert!(!pages.retire(entry0));

        let wasm = Rc::from(&b"\0asm\x01\x02\x03"[..]);
        let wpage = pages
            .install_wasm_entries(Rc::clone(&wasm), &[0, 4])
            .unwrap();
        let w0 = CodeAddr::new(wpage, 0);
        let w1 = CodeAddr::new(wpage, 1);
        assert_eq!(pages.wasm_entry(w0), Some(0));
        assert_eq!(pages.wasm_entry(w1), Some(4));
        assert!(pages.wasm_bytes(w1).is_some());
        assert!(pages.wasm_bytes(CodeAddr::new(wpage, 2)).is_none());
        assert!(pages.replace_wasm(w0, Rc::from(&b"\0asm"[..])));
        assert!(!pages.replace_wasm(w0, Rc::from(&b"\0as"[..])));
    }

    #[test]
    fn recycled_typed_pages_bump_generation_and_reject_stale_handles() {
        let mut pages = PageTable::default();
        let first = pages.alloc_typed_page_id(PageKind::Data, vec![1u8]);
        assert!(!pages.recycle_released(first.page_no()));
        assert!(pages.retire_page(first.page_no()));
        assert!(!pages.recycle_released(first.page_no()));
        assert!(pages.release_retired(first.page_no()));
        assert!(!pages.recycle_released(0));
        assert!(pages.recycle_released(first.page_no()));
        assert!(!pages.recycle_released(first.page_no()));
        let second = pages.alloc_typed_page_id(PageKind::Data, vec![2u8]);
        assert_eq!(second.page_no(), first.page_no());
        assert_ne!(second.epoch(), first.epoch());
        assert!(pages.typed_by_id::<Vec<u8>>(first).is_none());
        assert_eq!(pages.typed_by_id::<Vec<u8>>(second), Some(&vec![2u8]));
        assert!(!pages.page_by_no(second.page_no()).unwrap().is_retired());

        let code = pages.install_bytecode(Rc::new(Compiler::compile_script("set x 1").unwrap()));
        assert!(pages.retire(code));
        assert!(pages.release_retired(code.page_no));
        assert!(!pages.recycle_released(code.page_no));
        let code2 = pages.install_bytecode(Rc::new(Compiler::compile_script("set x 2").unwrap()));
        assert_ne!(code2.page_no, code.page_no);
    }

    #[test]
    fn page_ids_reject_stale_generations() {
        let mut pages = PageTable::default();
        let a = pages.install_bytecode(Rc::new(Compiler::compile_script("set x 1").unwrap()));
        let id = pages.page_id(a.page_no).unwrap();
        assert_eq!(id.page_no(), a.page_no);
        assert!(pages.typed_by_id::<ByteCode>(id).is_none());
        assert!(pages.is_current(id));
        assert!(pages.replace_bytecode(a, Rc::new(Compiler::compile_script("set x 2").unwrap())));
        assert!(!pages.is_current(id));
        let fresh = pages.page_id(a.page_no).unwrap();
        assert_ne!(fresh.epoch(), id.epoch());
        assert!(pages.bytecode(CodeAddr::new(a.page_no, 0)).is_some());
        assert!(pages.page_by_id(id).is_none());
        assert!(pages.retire(a));
        assert!(!pages.is_current(fresh));
        assert!(pages.page_id(a.page_no).is_none());
        let typed = pages.alloc_typed_page_id(PageKind::Stack, vec![1u32, 2]);
        assert_eq!(pages.typed_by_id::<Vec<u32>>(typed), Some(&vec![1u32, 2]));
        assert!(pages.retire_page(typed.page_no()));
        assert!(!pages.is_current(typed));
        assert!(pages.release_retired(typed.page_no()));
        assert!(pages.typed_by_id::<Vec<u32>>(typed).is_none());
    }

    #[test]
    fn wasm_and_bytes_pages_share_the_table() {
        let mut pages = PageTable::default();
        let wasm = pages.install_wasm(Rc::from(&b"\0asm"[..]));
        assert_eq!(pages.wasm_bytes(wasm).unwrap().as_ref(), b"\0asm");
        assert!(pages.bytecode(wasm).is_none());
        assert!(pages.replace_wasm(wasm, Rc::from(&b"\0asm\x01"[..])));
        assert_eq!(pages.epoch(wasm), Some(2));
        assert!(pages.bytecode(wasm).is_none());

        let data_page = pages.alloc_bytes_page(PageKind::Resource);
        assert_eq!(pages.append_bytes(data_page, b"abc"), Some((0, 3)));
        assert_eq!(pages.append_bytes(data_page, b"de"), Some((3, 2)));
        assert_eq!(pages.page_bytes(data_page), Some(&b"abcde"[..]));
        assert_eq!(pages.page_kind(data_page), Some(PageKind::Resource));
        assert!(pages.append_bytes(data_page, &[]).is_some());
        assert!(pages.append_bytes(wasm.page_no, b"x").is_none());
        assert!(pages.append_bytes(0, b"x").is_none());
        let typed_page = pages.alloc_typed_page(PageKind::Data, vec![10u32, 20]);
        assert_eq!(pages.typed::<Vec<u32>>(typed_page), Some(&vec![10u32, 20]));
        pages.typed_mut::<Vec<u32>>(typed_page).unwrap().push(30);
        assert_eq!(pages.typed::<Vec<u32>>(typed_page).unwrap().len(), 3);
        assert!(pages.typed::<Vec<u8>>(typed_page).is_none());
        assert!(pages.retire_page(typed_page));
        assert!(!pages.retire_page(typed_page));
        assert!(pages.typed::<Vec<u32>>(typed_page).is_some());
    }
}
