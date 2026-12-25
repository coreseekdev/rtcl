use super::StringPages;
use perf_guard::SymId;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct SymStore {
    inner: Rc<RefCell<StringPages>>,
}

impl Default for SymStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SymStore {
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(StringPages::new())),
        }
    }

    #[inline]
    pub fn lookup(&self, name: &str) -> Option<SymId> {
        self.with_pages(|pages| pages.lookup(name))
    }

    #[inline]
    pub fn intern(&self, name: &str) -> SymId {
        self.with_pages_mut(|pages| pages.intern(name))
    }

    #[inline]
    pub fn get_owned(&self, id: SymId) -> String {
        self.with_pages(|pages| pages.get(id).to_string())
    }

    #[inline]
    pub fn eq(&self, id: SymId, name: &str) -> bool {
        self.with_pages(|pages| pages.get(id) == name)
    }

    #[inline]
    pub fn starts_with(&self, id: SymId, prefix: &str) -> bool {
        self.with_pages(|pages| pages.get(id).starts_with(prefix))
    }

    #[inline]
    pub(crate) fn with_pages<R>(&self, f: impl FnOnce(&StringPages) -> R) -> R {
        f(&self.inner.borrow())
    }

    #[inline]
    pub(crate) fn with_pages_mut<R>(&self, f: impl FnOnce(&mut StringPages) -> R) -> R {
        f(&mut self.inner.borrow_mut())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_the_same_symbol_table() {
        let a = SymStore::new();
        let b = a.clone();
        let root = a.intern("::");
        assert_eq!(b.lookup("::"), Some(root));
        assert_eq!(b.get_owned(root), "::");
        assert!(b.eq(root, "::"));
        assert!(b.starts_with(root, ":"));
        assert!(!b.eq(root, "::x"));
        let other = b.intern("::x");
        assert_ne!(other, root);
        assert_eq!(a.lookup("::x"), Some(other));
        assert_eq!(a.get_owned(other), "::x");
    }
}
