//! Tcl 9.1 public hash table API (Tcl_HashTable / Tcl_HashEntry).

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

use super::*;
use crate::stubs_generated::TclStubs;

pub const TCL_STRING_KEYS: c_int = 0;
pub const TCL_ONE_WORD_KEYS: c_int = 1;
pub const TCL_CUSTOM_PTR_KEYS: c_int = -1;
pub const TCL_CUSTOM_TYPE_KEYS: c_int = -2;

const ENTRY_KEY_OFF: usize = 32;
const ENTRY_MIN_SIZE: usize = 40;

pub type TclHashKeyProc =
    Option<unsafe extern "C" fn(*mut TclHashTable, *mut c_void) -> usize>;
pub type TclCompareHashKeysProc =
    Option<unsafe extern "C" fn(*mut c_void, *mut TclHashEntry) -> c_int>;
pub type TclAllocHashEntryProc =
    Option<unsafe extern "C" fn(*mut TclHashTable, *mut c_void) -> *mut TclHashEntry>;
pub type TclFreeHashEntryProc = Option<unsafe extern "C" fn(*mut TclHashEntry)>;

#[repr(C)]
pub struct TclHashKeyType {
    pub version: c_int,
    pub flags: c_int,
    pub hash_key_proc: TclHashKeyProc,
    pub compare_keys_proc: TclCompareHashKeysProc,
    pub alloc_entry_proc: TclAllocHashEntryProc,
    pub free_entry_proc: TclFreeHashEntryProc,
}

// Rust view of the fixed prefix of Tcl_HashEntry (clientData at 24, key at 32).
#[repr(C)]
pub struct TclHashEntry {
    pub next_ptr: *mut TclHashEntry,
    pub table_ptr: *mut TclHashTable,
    pub hash: usize,
    pub client_data: *mut c_void,
}

#[repr(C)]
pub struct TclHashTable {
    pub buckets: *mut *mut TclHashEntry,
    pub static_buckets: [*mut TclHashEntry; 4],
    pub num_buckets: TclSize,
    pub num_entries: TclSize,
    pub rebuild_size: TclSize,
    pub mask: usize,
    pub down_shift: c_int,
    pub key_type: c_int,
    pub find_proc: Option<unsafe extern "C" fn(*mut TclHashTable, *const c_char) -> *mut TclHashEntry>,
    pub create_proc: Option<
        unsafe extern "C" fn(*mut TclHashTable, *const c_char, *mut c_int) -> *mut TclHashEntry,
    >,
    pub type_ptr: *const TclHashKeyType,
}

#[repr(C)]
pub struct TclHashSearch {
    pub table_ptr: *mut TclHashTable,
    pub next_index: TclSize,
    pub next_entry_ptr: *mut TclHashEntry,
}

fn fnv1a(bytes: &[u8]) -> usize {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    (h ^ (h >> 32)) as usize
}

unsafe fn entry_key_bytes(e: *mut TclHashEntry) -> *mut u8 {
    (e as *mut u8).add(ENTRY_KEY_OFF)
}

unsafe fn entry_string(e: *mut TclHashEntry) -> &'static [u8] {
    CStr::from_ptr(entry_key_bytes(e) as *const c_char).to_bytes()
}

unsafe fn compute_hash(table: *mut TclHashTable, key: *const c_void) -> usize {
    let t = &*table;
    if let Some(tp) = t.type_ptr.as_ref() {
        if let Some(hash_fn) = tp.hash_key_proc {
            return hash_fn(table, key as *mut c_void);
        }
    }
    match t.key_type {
        TCL_STRING_KEYS => {
            if key.is_null() {
                0
            } else {
                fnv1a(CStr::from_ptr(key as *const c_char).to_bytes())
            }
        }
        TCL_ONE_WORD_KEYS | TCL_CUSTOM_PTR_KEYS => key as usize,
        k if k > 1 => {
            if key.is_null() {
                0
            } else {
                fnv1a(std::slice::from_raw_parts(
                    key as *const u8,
                    k as usize * std::mem::size_of::<c_int>(),
                ))
            }
        }
        _ => key as usize,
    }
}

unsafe fn key_matches(
    table: *mut TclHashTable,
    key: *const c_void,
    entry: *mut TclHashEntry,
) -> bool {
    let t = &*table;
    if let Some(tp) = t.type_ptr.as_ref() {
        if let Some(cmp) = tp.compare_keys_proc {
            return cmp(key as *mut c_void, entry) != 0;
        }
    }
    match t.key_type {
        TCL_STRING_KEYS => {
            let kb = CStr::from_ptr(key as *const c_char).to_bytes();
            kb == entry_string(entry)
        }
        TCL_ONE_WORD_KEYS | TCL_CUSTOM_PTR_KEYS => {
            let stored = *(entry_key_bytes(entry) as *const *mut c_void);
            stored == key as *mut c_void
        }
        k if k > 1 => {
            let n = k as usize * std::mem::size_of::<c_int>();
            let a = std::slice::from_raw_parts(key as *const u8, n);
            let b = std::slice::from_raw_parts(entry_key_bytes(entry) as *const u8, n);
            a == b
        }
        _ => {
            let stored = *(entry_key_bytes(entry) as *const usize);
            stored == key as usize
        }
    }
}

unsafe fn alloc_entry_for(
    table: *mut TclHashTable,
    key: *const c_void,
    hash: usize,
) -> *mut TclHashEntry {
    let t = &*table;
    if let Some(tp) = t.type_ptr.as_ref() {
        if let Some(alloc_fn) = tp.alloc_entry_proc {
            let e = alloc_fn(table, key as *mut c_void);
            if !e.is_null() {
                (*e).next_ptr = ptr::null_mut();
                (*e).table_ptr = table;
                (*e).hash = hash;
            }
            return e;
        }
    }
    let raw = match t.key_type {
        TCL_STRING_KEYS => {
            let bytes = if key.is_null() {
                &[][..]
            } else {
                CStr::from_ptr(key as *const c_char).to_bytes()
            };
            let total = (ENTRY_KEY_OFF + bytes.len() + 1).max(ENTRY_MIN_SIZE);
            let p = alloc_bytes(total) as *mut u8;
            if p.is_null() {
                return ptr::null_mut();
            }
            if !bytes.is_empty() {
                ptr::copy_nonoverlapping(bytes.as_ptr(), p.add(ENTRY_KEY_OFF), bytes.len());
            }
            *p.add(ENTRY_KEY_OFF + bytes.len()) = 0;
            p
        }
        TCL_ONE_WORD_KEYS | TCL_CUSTOM_PTR_KEYS => {
            let p = alloc_bytes(ENTRY_MIN_SIZE) as *mut u8;
            if p.is_null() {
                return ptr::null_mut();
            }
            *(p.add(ENTRY_KEY_OFF) as *mut *mut c_void) = key as *mut c_void;
            p
        }
        k if k > 1 => {
            let n = k as usize * std::mem::size_of::<c_int>();
            let total = (ENTRY_KEY_OFF + n).max(ENTRY_MIN_SIZE);
            let p = alloc_bytes(total) as *mut u8;
            if p.is_null() {
                return ptr::null_mut();
            }
            if !key.is_null() {
                ptr::copy_nonoverlapping(key as *const u8, p.add(ENTRY_KEY_OFF), n);
            } else {
                ptr::write_bytes(p.add(ENTRY_KEY_OFF), 0, n);
            }
            p
        }
        _ => {
            let p = alloc_bytes(ENTRY_MIN_SIZE) as *mut u8;
            if p.is_null() {
                return ptr::null_mut();
            }
            ptr::write_bytes(p.add(ENTRY_KEY_OFF), 0, 8);
            p
        }
    };
    let e = raw as *mut TclHashEntry;
    (*e).next_ptr = ptr::null_mut();
    (*e).table_ptr = table;
    (*e).hash = hash;
    (*e).client_data = ptr::null_mut();
    e
}

unsafe fn free_entry(table: *mut TclHashTable, entry: *mut TclHashEntry) {
    if entry.is_null() {
        return;
    }
    if let Some(tp) = (*table).type_ptr.as_ref() {
        if let Some(free_fn) = tp.free_entry_proc {
            free_fn(entry);
            return;
        }
    }
    free_bytes(entry as *mut c_void);
}

unsafe fn find_or_create(
    table: *mut TclHashTable,
    key: *const c_void,
    new_ptr: *mut c_int,
    allow_create: bool,
) -> *mut TclHashEntry {
    if table.is_null() {
        return ptr::null_mut();
    }
    let hash = compute_hash(table, key);
    let mask = (*table).mask as usize;
    let num_buckets = (*table).num_buckets.max(1) as usize;
    let idx = hash & mask.min(num_buckets.saturating_sub(1));
    let buckets = (*table).buckets;
    if buckets.is_null() {
        return ptr::null_mut();
    }
    let mut cur = *buckets.add(idx);
    while !cur.is_null() {
        if key_matches(table, key, cur) {
            if !new_ptr.is_null() && (new_ptr as isize) != -1 {
                *new_ptr = 0;
            }
            return cur;
        }
        cur = (*cur).next_ptr;
    }
    if !allow_create {
        return ptr::null_mut();
    }
    let entry = alloc_entry_for(table, key, hash);
    if entry.is_null() {
        if !new_ptr.is_null() && (new_ptr as isize) != -1 {
            *new_ptr = 0;
        }
        return ptr::null_mut();
    }
    (*entry).next_ptr = *buckets.add(idx);
    *buckets.add(idx) = entry;
    (*table).num_entries += 1;
    if !new_ptr.is_null() && (new_ptr as isize) != -1 {
        *new_ptr = 1;
    }
    entry
}

unsafe extern "C" fn hash_create_proc(
    table: *mut TclHashTable,
    key: *const c_char,
    new_ptr: *mut c_int,
) -> *mut TclHashEntry {
    let find_only = (new_ptr as isize) == -1;
    find_or_create(table, key as *const c_void, new_ptr, !find_only)
}

unsafe extern "C" fn hash_find_proc(
    table: *mut TclHashTable,
    key: *const c_char,
) -> *mut TclHashEntry {
    find_or_create(table, key as *const c_void, (-1isize) as *mut c_int, false)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_InitHashTable(table: *mut TclHashTable, key_type: c_int) {
    Tcl_InitCustomHashTable(table, key_type, ptr::null());
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_InitCustomHashTable(
    table: *mut TclHashTable,
    key_type: c_int,
    type_ptr: *const TclHashKeyType,
) {
    if table.is_null() {
        return;
    }
    let t = &mut *table;
    t.static_buckets = [ptr::null_mut(); 4];
    t.buckets = t.static_buckets.as_mut_ptr();
    t.num_buckets = 4;
    t.num_entries = 0;
    t.rebuild_size = 8;
    t.down_shift = 28;
    t.mask = 3;
    t.key_type = key_type;
    t.find_proc = Some(hash_find_proc);
    t.create_proc = Some(hash_create_proc);
    t.type_ptr = if type_ptr as isize == -1 {
        ptr::null()
    } else {
        type_ptr
    };
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_CreateHashEntry(
    table: *mut TclHashTable,
    key: *const c_void,
    new_ptr: *mut c_int,
) -> *mut TclHashEntry {
    find_or_create(table, key, new_ptr, true)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbCreateHashEntry(
    table: *mut TclHashTable,
    key: *const c_void,
    new_ptr: *mut c_int,
    _file: *const c_char,
    _line: c_int,
) -> *mut TclHashEntry {
    Tcl_CreateHashEntry(table, key, new_ptr)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DeleteHashEntry(entry: *mut TclHashEntry) {
    if entry.is_null() {
        return;
    }
    let table = (*entry).table_ptr;
    if table.is_null() {
        return;
    }
    let buckets = (*table).buckets;
    if !buckets.is_null() {
        let num_buckets = (*table).num_buckets.max(1) as usize;
        let idx = (*entry).hash & (*table).mask as usize;
        let idx = idx.min(num_buckets.saturating_sub(1));
        let mut link: *mut *mut TclHashEntry = buckets.add(idx);
        while !(*link).is_null() {
            if *link == entry {
                *link = (*entry).next_ptr;
                (*table).num_entries -= 1;
                break;
            }
            link = &mut (**link).next_ptr;
        }
    }
    free_entry(table, entry);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DeleteHashTable(table: *mut TclHashTable) {
    if table.is_null() {
        return;
    }
    let t = &mut *table;
    let buckets = t.buckets;
    if !buckets.is_null() {
        for i in 0..t.num_buckets.max(0) as usize {
            let mut cur = *buckets.add(i);
            *buckets.add(i) = ptr::null_mut();
            while !cur.is_null() {
                let next = (*cur).next_ptr;
                free_entry(table, cur);
                cur = next;
            }
        }
    }
    if buckets != t.static_buckets.as_mut_ptr() && !buckets.is_null() {
        free_bytes(buckets as *mut c_void);
    }
    t.buckets = t.static_buckets.as_mut_ptr();
    t.static_buckets = [ptr::null_mut(); 4];
    t.num_buckets = 4;
    t.num_entries = 0;
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_FirstHashEntry(
    table: *mut TclHashTable,
    search: *mut TclHashSearch,
) -> *mut TclHashEntry {
    if search.is_null() {
        return ptr::null_mut();
    }
    (*search).table_ptr = table;
    (*search).next_index = 0;
    (*search).next_entry_ptr = ptr::null_mut();
    Tcl_NextHashEntry(search)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NextHashEntry(search: *mut TclHashSearch) -> *mut TclHashEntry {
    if search.is_null() {
        return ptr::null_mut();
    }
    if !(*search).next_entry_ptr.is_null() {
        let e = (*search).next_entry_ptr;
        (*search).next_entry_ptr = (*e).next_ptr;
        return e;
    }
    let table = (*search).table_ptr;
    if table.is_null() {
        return ptr::null_mut();
    }
    let buckets = (*table).buckets;
    if buckets.is_null() {
        return ptr::null_mut();
    }
    let num_buckets = (*table).num_buckets.max(0) as usize;
    while ((*search).next_index as usize) < num_buckets {
        let idx = (*search).next_index as usize;
        (*search).next_index += 1;
        let e = *buckets.add(idx);
        if !e.is_null() {
            (*search).next_entry_ptr = (*e).next_ptr;
            return e;
        }
    }
    ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_HashStats(table: *mut TclHashTable) -> *mut c_char {
    let (entries, buckets) = if table.is_null() {
        (0, 0)
    } else {
        ((*table).num_entries.max(0), (*table).num_buckets.max(0))
    };
    let text = format!("{entries} entries in table, {buckets} buckets");
    let c = CString::new(text).unwrap_or_default();
    let bytes = c.as_bytes();
    let out = alloc_bytes(bytes.len() + 1) as *mut c_char;
    if !out.is_null() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, bytes.len());
        *out.add(bytes.len()) = 0;
    }
    out
}

// Tcl_InitObjHashTable key type (uses Tcl_Obj string value as key).
unsafe extern "C" fn obj_hash_proc(_table: *mut TclHashTable, key_ptr: *mut c_void) -> usize {
    if key_ptr.is_null() {
        return 0;
    }
    fnv1a(obj_string(key_ptr as *mut TclObj).as_bytes())
}

unsafe extern "C" fn obj_compare_proc(
    key_ptr: *mut c_void,
    h_ptr: *mut TclHashEntry,
) -> c_int {
    if key_ptr.is_null() || h_ptr.is_null() {
        return 0;
    }
    let stored = *(entry_key_bytes(h_ptr) as *const *mut TclObj);
    if stored.is_null() {
        return 0;
    }
    c_int::from(obj_string(key_ptr as *mut TclObj) == obj_string(stored))
}

unsafe extern "C" fn obj_alloc_proc(
    table: *mut TclHashTable,
    key_ptr: *mut c_void,
) -> *mut TclHashEntry {
    let raw = alloc_bytes(ENTRY_MIN_SIZE) as *mut u8;
    if raw.is_null() {
        return ptr::null_mut();
    }
    let e = raw as *mut TclHashEntry;
    (*e).next_ptr = ptr::null_mut();
    (*e).table_ptr = table;
    (*e).hash = 0;
    (*e).client_data = ptr::null_mut();
    *(entry_key_bytes(e) as *mut *mut c_void) = key_ptr;
    if !key_ptr.is_null() {
        Tcl_IncrRefCount(key_ptr as *mut TclObj);
    }
    e
}

unsafe extern "C" fn obj_free_proc(h_ptr: *mut TclHashEntry) {
    if h_ptr.is_null() {
        return;
    }
    let stored = *(entry_key_bytes(h_ptr) as *const *mut TclObj);
    if !stored.is_null() {
        Tcl_DecrRefCount(stored);
    }
    free_bytes(h_ptr as *mut c_void);
}

static OBJ_KEY_TYPE: TclHashKeyType = TclHashKeyType {
    version: 1,
    flags: 0,
    hash_key_proc: Some(obj_hash_proc),
    compare_keys_proc: Some(obj_compare_proc),
    alloc_entry_proc: Some(obj_alloc_proc),
    free_entry_proc: Some(obj_free_proc),
};

#[no_mangle]
pub unsafe extern "C" fn Tcl_InitObjHashTable(table: *mut TclHashTable) {
    Tcl_InitCustomHashTable(table, TCL_CUSTOM_PTR_KEYS, &OBJ_KEY_TYPE);
}

pub fn fill_hash(s: &mut TclStubs) {
    let slots: &[(usize, *const c_void)] = &[
        (108, Tcl_DeleteHashEntry as *const () as *const c_void),
        (109, Tcl_DeleteHashTable as *const () as *const c_void),
        (145, Tcl_FirstHashEntry as *const () as *const c_void),
        (181, Tcl_InitHashTable as *const () as *const c_void),
        (193, Tcl_NextHashEntry as *const () as *const c_void),
        (269, Tcl_HashStats as *const () as *const c_void),
        (421, Tcl_DbCreateHashEntry as *const () as *const c_void),
        (422, Tcl_CreateHashEntry as *const () as *const c_void),
        (423, Tcl_InitCustomHashTable as *const () as *const c_void),
        (424, Tcl_InitObjHashTable as *const () as *const c_void),
    ];
    for &(idx, fp) in slots {
        s.slots[idx] = fp;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    #[test]
    fn hash_table_api_works() {
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(!Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC,
            )
            .is_null());

            // String keys.
            let mut table: TclHashTable = std::mem::zeroed();
            Tcl_InitHashTable(&mut table, TCL_STRING_KEYS);
            let mut is_new: c_int = -1;
            let e1 = Tcl_CreateHashEntry(
                &mut table,
                b"alpha\0".as_ptr() as *const c_void,
                &mut is_new,
            );
            assert!(!e1.is_null());
            assert_eq!(is_new, 1);
            (*e1).client_data = 77usize as *mut c_void;
            let e2 = Tcl_CreateHashEntry(
                &mut table,
                b"alpha\0".as_ptr() as *const c_void,
                &mut is_new,
            );
            assert_eq!(e2, e1);
            assert_eq!(is_new, 0);
            assert_eq!((*e2).client_data, 77usize as *mut c_void);

            // Macro path: createProc with sentinel -1 is find-only.
            let find_proc = table.create_proc.unwrap();
            let found = find_proc(
                &mut table,
                b"alpha\0".as_ptr() as *const c_char,
                (-1isize) as *mut c_int,
            );
            assert_eq!(found, e1);
            assert!(find_proc(
                &mut table,
                b"beta\0".as_ptr() as *const c_char,
                (-1isize) as *mut c_int
            )
            .is_null());
            let beta = Tcl_CreateHashEntry(
                &mut table,
                b"beta\0".as_ptr() as *const c_void,
                &mut is_new,
            );
            assert!(!beta.is_null());
            assert_eq!(is_new, 1);

            let mut search: TclHashSearch = std::mem::zeroed();
            let mut count = 0;
            let mut e = Tcl_FirstHashEntry(&mut table, &mut search);
            while !e.is_null() {
                count += 1;
                e = Tcl_NextHashEntry(&mut search);
            }
            assert_eq!(count, 2);
            let stats = Tcl_HashStats(&mut table);
            let st = CStr::from_ptr(stats).to_str().unwrap();
            assert!(st.contains("2 entries"));
            Tcl_Free(stats as *mut c_void);

            Tcl_DeleteHashEntry(e1);
            assert!(find_proc(
                &mut table,
                b"alpha\0".as_ptr() as *const c_char,
                (-1isize) as *mut c_int
            )
            .is_null());
            assert_eq!(table.num_entries, 1);
            Tcl_DeleteHashTable(&mut table);
            assert_eq!(table.num_entries, 0);

            // One-word keys.
            let mut words: TclHashTable = std::mem::zeroed();
            Tcl_InitHashTable(&mut words, TCL_ONE_WORD_KEYS);
            let key = 0x1234usize as *mut c_void;
            let we = Tcl_CreateHashEntry(&mut words, key, &mut is_new);
            assert!(!we.is_null());
            assert_eq!(is_new, 1);
            let wf = Tcl_CreateHashEntry(&mut words, key, &mut is_new);
            assert_eq!(wf, we);
            assert_eq!(is_new, 0);
            assert!(Tcl_CreateHashEntry(
                &mut words,
                key.wrapping_add(1),
                &mut is_new
            ) != we);
            Tcl_DeleteHashTable(&mut words);

            // Multi-word integer keys (keyType = 2).
            let mut ints: TclHashTable = std::mem::zeroed();
            Tcl_InitHashTable(&mut ints, 2);
            let k1 = [7 as c_int, 8 as c_int];
            let k2 = [7 as c_int, 8 as c_int];
            let k3 = [7 as c_int, 9 as c_int];
            let ie = Tcl_CreateHashEntry(&mut ints, k1.as_ptr() as *const c_void, &mut is_new);
            assert_eq!(is_new, 1);
            assert_eq!(
                Tcl_CreateHashEntry(&mut ints, k2.as_ptr() as *const c_void, &mut is_new),
                ie
            );
            assert_eq!(is_new, 0);
            assert!(
                Tcl_CreateHashEntry(&mut ints, k3.as_ptr() as *const c_void, &mut is_new) != ie
            );
            Tcl_DeleteHashTable(&mut ints);

            // Object key hash table (string-valued Tcl_Obj keys).
            let mut objt: TclHashTable = std::mem::zeroed();
            Tcl_InitObjHashTable(&mut objt);
            let o1 = Tcl_NewStringObj(b"foo\0".as_ptr() as *const c_char, -1);
            let o2 = Tcl_NewStringObj(b"foo\0".as_ptr() as *const c_char, -1);
            let oe = Tcl_CreateHashEntry(&mut objt, o1 as *const c_void, &mut is_new);
            assert!(!oe.is_null());
            assert_eq!(is_new, 1);
            let oe2 = Tcl_CreateHashEntry(&mut objt, o2 as *const c_void, &mut is_new);
            assert_eq!(oe2, oe);
            assert_eq!(is_new, 0);
            Tcl_DeleteHashTable(&mut objt);

            Tcl_DeleteInterp(interp);
        }
    }
}
