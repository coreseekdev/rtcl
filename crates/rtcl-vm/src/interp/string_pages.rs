use perf_guard::SymId;
use std::cmp::max;

const DEFAULT_PAGE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    String,
}

#[derive(Debug)]
pub struct StringPage {
    kind: ResourceKind,
    bytes: Vec<u8>,
}

impl StringPage {
    #[inline]
    pub fn kind(&self) -> ResourceKind {
        self.kind
    }

    #[inline]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Debug, Clone, Copy)]
struct StrSpan {
    page: u32,
    off: u32,
    len: u32,
}

#[derive(Debug)]
pub struct StringPages {
    pages: Vec<StringPage>,
    spans: Vec<StrSpan>,
    buckets: Vec<u32>,
    page_bytes: usize,
}

impl Default for StringPages {
    fn default() -> Self {
        Self::new()
    }
}

impl StringPages {
    pub fn new() -> Self {
        Self::with_page_bytes(DEFAULT_PAGE_BYTES)
    }

    pub fn with_page_bytes(page_bytes: usize) -> Self {
        Self {
            pages: Vec::new(),
            spans: Vec::new(),
            buckets: Vec::new(),
            page_bytes: max(page_bytes, 1),
        }
    }

    #[inline]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    #[inline]
    pub fn page(&self, index: usize) -> Option<&StringPage> {
        self.pages.get(index)
    }

    pub fn intern(&mut self, s: &str) -> SymId {
        let hash = fx_hash_bytes(s.as_bytes());
        if !self.buckets.is_empty() {
            let mask = self.buckets.len() - 1;
            let mut slot = (hash as usize) & mask;
            loop {
                let entry = self.buckets[slot];
                if entry == 0 {
                    break;
                }
                let id = SymId::from_u32(entry).expect("non-zero bucket entry");
                if self.get(id) == s {
                    return id;
                }
                slot = (slot + 1) & mask;
            }
        }
        if self.buckets.is_empty() || (self.spans.len() + 1) * 10 >= self.buckets.len() * 7 {
            let new_cap = if self.buckets.is_empty() {
                32
            } else {
                self.buckets.len() * 2
            };
            self.rehash(new_cap);
        }
        let page_idx = self.allocate_span(s.len());
        let off = self.pages[page_idx].bytes.len();
        self.pages[page_idx].bytes.extend_from_slice(s.as_bytes());
        let off = off as u32;
        let len = s.len() as u32;
        let idx = self.spans.len();
        self.spans.push(StrSpan {
            page: page_idx as u32,
            off,
            len,
        });
        let id = SymId::from_u32((idx as u32) + 1).expect("StringPages symbol count overflowed");
        let mask = self.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        while self.buckets[slot] != 0 {
            slot = (slot + 1) & mask;
        }
        self.buckets[slot] = id.as_u32();
        id
    }

    pub fn lookup(&self, s: &str) -> Option<SymId> {
        if self.buckets.is_empty() {
            return None;
        }
        let mask = self.buckets.len() - 1;
        let mut slot = (fx_hash_bytes(s.as_bytes()) as usize) & mask;
        loop {
            let entry = self.buckets[slot];
            if entry == 0 {
                return None;
            }
            let id = SymId::from_u32(entry)?;
            if self.get(id) == s {
                return Some(id);
            }
            slot = (slot + 1) & mask;
        }
    }

    #[inline]
    pub fn get(&self, id: SymId) -> &str {
        let span = &self.spans[id.index()];
        let page = &self.pages[span.page as usize];
        let start = span.off as usize;
        let end = start + span.len as usize;
        std::str::from_utf8(&page.bytes[start..end]).expect("StringPages contains valid UTF-8")
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    #[inline]
    pub fn bytes_used(&self) -> usize {
        self.pages.iter().map(|p| p.bytes.len()).sum()
    }

    fn allocate_span(&mut self, len: usize) -> usize {
        let needed = if len > self.page_bytes {
            len
        } else {
            self.page_bytes
        };
        let fits = self
            .pages
            .last()
            .is_some_and(|page| page.bytes.len() + len <= self.page_bytes);
        if fits {
            return self.pages.len() - 1;
        }
        let idx = self.pages.len();
        self.pages.push(StringPage {
            kind: ResourceKind::String,
            bytes: Vec::with_capacity(needed),
        });
        idx
    }

    fn rehash(&mut self, new_cap: usize) {
        debug_assert!(new_cap.is_power_of_two());
        let mut new_buckets = vec![0u32; new_cap];
        let mask = new_cap - 1;
        for idx in 0..self.spans.len() {
            let span = self.spans[idx];
            let page = &self.pages[span.page as usize];
            let start = span.off as usize;
            let end = start + span.len as usize;
            let hash = fx_hash_bytes(&page.bytes[start..end]);
            let mut slot = (hash as usize) & mask;
            while new_buckets[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            new_buckets[slot] = (idx as u32) + 1;
        }
        self.buckets = new_buckets;
    }
}

#[inline]
fn fx_hash_bytes(mut bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut hash: u64 = 0;
    while bytes.len() >= 8 {
        let word = u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
        bytes = &bytes[8..];
    }
    if bytes.len() >= 4 {
        let word = u64::from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
        bytes = &bytes[4..];
    }
    for &b in bytes {
        hash = (hash.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_live_in_resource_pages() {
        let mut pages = StringPages::with_page_bytes(8);
        let a = pages.intern("::oo::class");
        let b = pages.intern("method");
        assert_ne!(a, b);
        assert_eq!(pages.lookup("method"), Some(b));
        assert_eq!(pages.lookup("missing"), None);
        assert_eq!(pages.get(a), "::oo::class");
        assert_eq!(pages.get(b), "method");
        assert_eq!(pages.intern("method"), b);
        assert_eq!(pages.len(), 2);
        assert!(pages.page_count() >= 2);
        for i in 0..pages.page_count() {
            assert_eq!(pages.page(i).unwrap().kind(), ResourceKind::String);
        }
    }
}
