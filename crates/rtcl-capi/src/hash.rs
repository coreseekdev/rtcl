//! Tcl 9.1 public hash table API (Tcl_HashTable / Tcl_HashEntry).

use std::ffi::CStr;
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
    let idx = (hash & mask).min(num_buckets.saturating_sub(1));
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
    if (*table).num_entries >= (*table).rebuild_size {
        rebuild_table(table);
    }
    entry
}

unsafe fn rebuild_table(table: *mut TclHashTable) {
    let old_size = (*table).num_buckets.max(0) as usize;
    if old_size == 0 {
        return;
    }
    if old_size > (u32::MAX as usize) / (4 * std::mem::size_of::<*mut TclHashEntry>()) {
        (*table).rebuild_size = c_int::MAX as TclSize;
        return;
    }
    let old_buckets = (*table).buckets;
    let new_size = old_size * 4;
    let new_buckets =
        alloc_bytes(new_size * std::mem::size_of::<*mut TclHashEntry>()) as *mut *mut TclHashEntry;
    if new_buckets.is_null() {
        return;
    }
    ptr::write_bytes(new_buckets, 0, new_size);
    (*table).buckets = new_buckets;
    (*table).num_buckets = new_size as TclSize;
    (*table).rebuild_size = (*table).rebuild_size.saturating_mul(4);
    if (*table).down_shift > 1 {
        (*table).down_shift -= 2;
    }
    (*table).mask = ((*table).mask << 2) + 3;
    let mask = (*table).mask as usize;
    for i in 0..old_size {
        let mut h = *old_buckets.add(i);
        while !h.is_null() {
            let next = (*h).next_ptr;
            let idx = (*h).hash & mask;
            (*h).next_ptr = *new_buckets.add(idx);
            *new_buckets.add(idx) = h;
            h = next;
        }
    }
    if !old_buckets.is_null() && old_buckets != (*table).static_buckets.as_mut_ptr() {
        free_bytes(old_buckets as *mut c_void);
    }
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
    t.rebuild_size = 12;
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
    const NUM_COUNTERS: usize = 10;
    let mut count = [0usize; NUM_COUNTERS];
    let mut overflow = 0usize;
    let mut average = 0.0f64;
    let (entries, buckets) = if table.is_null() {
        (0, 0)
    } else {
        let entries = (*table).num_entries.max(0);
        let buckets = (*table).num_buckets.max(0);
        let bucket_ptr = (*table).buckets;
        if !bucket_ptr.is_null() {
            for i in 0..buckets as usize {
                let mut j = 0usize;
                let mut h = *bucket_ptr.add(i);
                while !h.is_null() {
                    j += 1;
                    h = (*h).next_ptr;
                }
                if j < NUM_COUNTERS {
                    count[j] += 1;
                } else {
                    overflow += 1;
                }
                let tmp = j as f64;
                if entries != 0 {
                    average += (tmp + 1.0) * (tmp / entries as f64) / 2.0;
                }
            }
        }
        (entries, buckets)
    };
    let mut text = format!(
        "{entries} entries in table, {buckets} buckets\n"
    );
    for (i, c) in count.iter().enumerate() {
        text.push_str(&format!(
            "number of buckets with {i} entries: {c}\n"
        ));
    }
    text.push_str(&format!(
        "number of buckets with {NUM_COUNTERS} or more entries: {overflow}\n"
    ));
    text.push_str(&format!("average search distance for entry: {average:.1}"));
    let bytes = text.as_bytes();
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CUSTOM_HASH_CALLS: AtomicUsize = AtomicUsize::new(0);
    static CUSTOM_CMP_CALLS: AtomicUsize = AtomicUsize::new(0);
    static CUSTOM_ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
    static CUSTOM_FREE_CALLS: AtomicUsize = AtomicUsize::new(0);

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CustomKey {
        id: i32,
    }

    unsafe extern "C" fn custom_hash(_table: *mut TclHashTable, key: *mut c_void) -> usize {
        CUSTOM_HASH_CALLS.fetch_add(1, Ordering::SeqCst);
        let k = &*(key as *const CustomKey);
        (k.id as usize).wrapping_mul(2654435761)
    }

    unsafe extern "C" fn custom_compare(
        key: *mut c_void,
        entry: *mut TclHashEntry,
    ) -> c_int {
        CUSTOM_CMP_CALLS.fetch_add(1, Ordering::SeqCst);
        if key.is_null() || entry.is_null() {
            return 0;
        }
        let stored = *(entry_key_bytes(entry) as *const CustomKey);
        let incoming = *(key as *const CustomKey);
        c_int::from(stored.id == incoming.id)
    }

    unsafe extern "C" fn custom_alloc(
        table: *mut TclHashTable,
        key: *mut c_void,
    ) -> *mut TclHashEntry {
        CUSTOM_ALLOC_CALLS.fetch_add(1, Ordering::SeqCst);
        let raw = alloc_bytes(ENTRY_MIN_SIZE + std::mem::size_of::<CustomKey>()) as *mut u8;
        if raw.is_null() {
            return ptr::null_mut();
        }
        let e = raw as *mut TclHashEntry;
        (*e).next_ptr = ptr::null_mut();
        (*e).table_ptr = table;
        (*e).hash = 0;
        (*e).client_data = ptr::null_mut();
        ptr::copy_nonoverlapping(
            key as *const u8,
            entry_key_bytes(e),
            std::mem::size_of::<CustomKey>(),
        );
        e
    }

    unsafe extern "C" fn custom_free(entry: *mut TclHashEntry) {
        CUSTOM_FREE_CALLS.fetch_add(1, Ordering::SeqCst);
        free_bytes(entry as *mut c_void);
    }

    static CUSTOM_KEY_TYPE: TclHashKeyType = TclHashKeyType {
        version: 1,
        flags: 0,
        hash_key_proc: Some(custom_hash),
        compare_keys_proc: Some(custom_compare),
        alloc_entry_proc: Some(custom_alloc),
        free_entry_proc: Some(custom_free),
    };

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

    #[test]
    fn hash_delete_during_iteration_and_reinsert() {
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(!Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC,
            )
            .is_null());

            let mut table: TclHashTable = std::mem::zeroed();
            Tcl_InitHashTable(&mut table, TCL_STRING_KEYS);
            let mut keys: Vec<CString> = Vec::new();
            let mut entries: Vec<*mut TclHashEntry> = Vec::new();
            let mut is_new = -1;
            for i in 0..24 {
                let key = CString::new(format!("key-{i}")).unwrap();
                let e = Tcl_CreateHashEntry(
                    &mut table,
                    key.as_ptr() as *const c_void,
                    &mut is_new,
                );
                assert!(!e.is_null());
                assert_eq!(is_new, 1);
                (*e).client_data = i as usize as *mut c_void;
                keys.push(key);
                entries.push(e);
            }
            assert_eq!(table.num_entries, 24);
            let find = table.create_proc.unwrap();
            for (i, key) in keys.iter().enumerate() {
                let found = find(
                    &mut table,
                    key.as_ptr() as *const c_char,
                    (-1isize) as *mut c_int,
                );
                assert_eq!(found, entries[i]);
                assert_eq!((*found).client_data, i as usize as *mut c_void);
                let existing = Tcl_CreateHashEntry(
                    &mut table,
                    key.as_ptr() as *const c_void,
                    &mut is_new,
                );
                assert_eq!(existing, entries[i]);
                assert_eq!(is_new, 0);
            }

            // Deleting the entry just returned by First/Next is permitted.
            let mut search: TclHashSearch = std::mem::zeroed();
            let mut seen = 0usize;
            let mut e = Tcl_FirstHashEntry(&mut table, &mut search);
            while !e.is_null() {
                let client = (*e).client_data as usize;
                let found = find(
                    &mut table,
                    keys[client].as_ptr() as *const c_char,
                    (-1isize) as *mut c_int,
                );
                assert_eq!(found, e);
                seen += 1;
                Tcl_DeleteHashEntry(e);
                assert_eq!(table.num_entries, (24 - seen) as isize);
                e = Tcl_NextHashEntry(&mut search);
            }
            assert_eq!(seen, 24);
            assert_eq!(table.num_entries, 0);

            // Re-inserting a deleted key reports it as new.
            let again = Tcl_CreateHashEntry(
                &mut table,
                keys[5].as_ptr() as *const c_void,
                &mut is_new,
            );
            assert!(!again.is_null());
            assert_eq!(is_new, 1);
            assert_eq!(table.num_entries, 1);
            assert_eq!(
                find(
                    &mut table,
                    keys[5].as_ptr() as *const c_char,
                    (-1isize) as *mut c_int
                ),
                again
            );

            Tcl_DeleteHashTable(&mut table);
            assert_eq!(table.num_entries, 0);
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn hash_custom_key_type_and_custom_ptr_keys() {
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(!Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC,
            )
            .is_null());

            CUSTOM_HASH_CALLS.store(0, Ordering::SeqCst);
            CUSTOM_CMP_CALLS.store(0, Ordering::SeqCst);
            CUSTOM_ALLOC_CALLS.store(0, Ordering::SeqCst);
            CUSTOM_FREE_CALLS.store(0, Ordering::SeqCst);

            let mut table: TclHashTable = std::mem::zeroed();
            Tcl_InitCustomHashTable(&mut table, TCL_CUSTOM_TYPE_KEYS, &CUSTOM_KEY_TYPE);
            let k1 = CustomKey { id: 7 };
            let k2 = CustomKey { id: 7 };
            let k3 = CustomKey { id: 8 };
            let mut is_new = -1;
            let e1 = Tcl_CreateHashEntry(
                &mut table,
                &k1 as *const CustomKey as *const c_void,
                &mut is_new,
            );
            assert!(!e1.is_null());
            assert_eq!(is_new, 1);
            assert_eq!(CUSTOM_ALLOC_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(
                (*(entry_key_bytes(e1) as *const CustomKey)).id,
                7
            );
            (*e1).client_data = 55usize as *mut c_void;

            let e1b = Tcl_CreateHashEntry(
                &mut table,
                &k2 as *const CustomKey as *const c_void,
                &mut is_new,
            );
            assert_eq!(e1b, e1);
            assert_eq!(is_new, 0);
            assert_eq!((*e1b).client_data, 55usize as *mut c_void);
            assert_eq!(CUSTOM_ALLOC_CALLS.load(Ordering::SeqCst), 1);

            let e2 = Tcl_CreateHashEntry(
                &mut table,
                &k3 as *const CustomKey as *const c_void,
                &mut is_new,
            );
            assert!(!e2.is_null());
            assert_ne!(e2, e1);
            assert_eq!(is_new, 1);
            assert_eq!(CUSTOM_ALLOC_CALLS.load(Ordering::SeqCst), 2);

            // createProc with sentinel -1 is a pure lookup.
            let find = table.create_proc.unwrap();
            assert_eq!(
                find(
                    &mut table,
                    &k2 as *const CustomKey as *const c_char,
                    (-1isize) as *mut c_int,
                ),
                e1
            );
            let missing = CustomKey { id: 9 };
            assert!(find(
                &mut table,
                &missing as *const CustomKey as *const c_char,
                (-1isize) as *mut c_int,
            )
            .is_null());
            assert_eq!(CUSTOM_ALLOC_CALLS.load(Ordering::SeqCst), 2);
            assert!(CUSTOM_HASH_CALLS.load(Ordering::SeqCst) > 0);
            assert!(CUSTOM_CMP_CALLS.load(Ordering::SeqCst) > 0);

            Tcl_DeleteHashEntry(e2);
            assert_eq!(CUSTOM_FREE_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(table.num_entries, 1);
            assert!(find(
                &mut table,
                &k3 as *const CustomKey as *const c_char,
                (-1isize) as *mut c_int,
            )
            .is_null());
            Tcl_DeleteHashTable(&mut table);
            assert_eq!(CUSTOM_FREE_CALLS.load(Ordering::SeqCst), 2);
            assert_eq!(table.num_entries, 0);

            // TCL_CUSTOM_PTR_KEYS without callbacks still uses pointer identity.
            let mut ptrs: TclHashTable = std::mem::zeroed();
            Tcl_InitHashTable(&mut ptrs, TCL_CUSTOM_PTR_KEYS);
            let p1 = 0x1111usize as *mut c_void;
            let p2 = 0x2222usize as *mut c_void;
            let pe1 = Tcl_CreateHashEntry(&mut ptrs, p1, &mut is_new);
            assert!(!pe1.is_null());
            assert_eq!(is_new, 1);
            assert_eq!(
                *(entry_key_bytes(pe1) as *const *mut c_void),
                p1
            );
            assert_eq!(
                Tcl_CreateHashEntry(&mut ptrs, p1, &mut is_new),
                pe1
            );
            assert_eq!(is_new, 0);
            let pe2 = Tcl_CreateHashEntry(&mut ptrs, p2, &mut is_new);
            assert_ne!(pe2, pe1);
            assert_eq!(is_new, 1);
            Tcl_DeleteHashTable(&mut ptrs);

            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn hash_obj_table_key_refcount_lifecycle() {
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(!Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC,
            )
            .is_null());

            let o1 = Tcl_NewStringObj(b"shared\0".as_ptr() as *const c_char, -1);
            let o2 = Tcl_NewStringObj(b"shared\0".as_ptr() as *const c_char, -1);
            let o3 = Tcl_NewStringObj(b"shared\0".as_ptr() as *const c_char, -1);
            Tcl_IncrRefCount(o1);
            Tcl_IncrRefCount(o2);
            Tcl_IncrRefCount(o3);
            assert_eq!((*o1).ref_count, 1);

            let mut table: TclHashTable = std::mem::zeroed();
            Tcl_InitObjHashTable(&mut table);
            let mut is_new = -1;
            let e = Tcl_CreateHashEntry(&mut table, o1 as *const c_void, &mut is_new);
            assert!(!e.is_null());
            assert_eq!(is_new, 1);
            assert_eq!((*o1).ref_count, 2);
            assert_eq!(*(entry_key_bytes(e) as *const *mut TclObj), o1);
            (*e).client_data = 21usize as *mut c_void;

            // Equal-valued object finds the existing entry and is not retained.
            let e2 = Tcl_CreateHashEntry(&mut table, o2 as *const c_void, &mut is_new);
            assert_eq!(e2, e);
            assert_eq!(is_new, 0);
            assert_eq!((*o2).ref_count, 1);
            assert_eq!((*e).client_data, 21usize as *mut c_void);

            let find = table.create_proc.unwrap();
            assert_eq!(
                find(
                    &mut table,
                    o3 as *const TclObj as *const c_char,
                    (-1isize) as *mut c_int,
                ),
                e
            );
            assert_eq!((*o3).ref_count, 1);

            // Destroying the table releases the one stored key reference.
            Tcl_DeleteHashTable(&mut table);
            assert_eq!((*o1).ref_count, 1);
            assert_eq!((*o2).ref_count, 1);
            assert_eq!((*o3).ref_count, 1);

            // Deleting an entry individually also releases the stored key.
            Tcl_InitObjHashTable(&mut table);
            let e4 = Tcl_CreateHashEntry(&mut table, o1 as *const c_void, &mut is_new);
            assert_eq!(is_new, 1);
            assert_eq!((*o1).ref_count, 2);
            Tcl_DeleteHashEntry(e4);
            assert_eq!((*o1).ref_count, 1);
            assert_eq!(table.num_entries, 0);
            Tcl_DeleteHashTable(&mut table);
            assert_eq!((*o1).ref_count, 1);

            Tcl_DecrRefCount(o1);
            Tcl_DecrRefCount(o2);
            Tcl_DecrRefCount(o3);
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn hash_multikey_edges_and_stats() {
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(!Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC,
            )
            .is_null());

            // Three-int keys: stored key bytes and lookup by value.
            let mut ints: TclHashTable = std::mem::zeroed();
            Tcl_InitHashTable(&mut ints, 3);
            let mut is_new = -1;
            let k1 = [1 as c_int, -2, 3];
            let k2 = [1 as c_int, -2, 3];
            let k3 = [1 as c_int, -2, 4];
            let e = Tcl_CreateHashEntry(&mut ints, k1.as_ptr() as *const c_void, &mut is_new);
            assert!(!e.is_null());
            assert_eq!(is_new, 1);
            let stored = std::slice::from_raw_parts(entry_key_bytes(e) as *const c_int, 3);
            assert_eq!(stored, &k1[..]);
            assert_eq!(
                Tcl_CreateHashEntry(&mut ints, k2.as_ptr() as *const c_void, &mut is_new),
                e
            );
            assert_eq!(is_new, 0);
            assert!(
                Tcl_CreateHashEntry(&mut ints, k3.as_ptr() as *const c_void, &mut is_new) != e
            );
            assert_eq!(is_new, 1);
            assert_eq!(ints.num_entries, 2);

            let stats = Tcl_HashStats(&mut ints);
            assert!(!stats.is_null());
            let text = CStr::from_ptr(stats).to_str().unwrap().to_string();
            assert!(text.contains("2 entries"), "{text}");
            Tcl_Free(stats as *mut c_void);

            Tcl_DeleteHashTable(&mut ints);
            let empty_stats = Tcl_HashStats(&mut ints);
            assert!(!empty_stats.is_null());
            let empty_text = CStr::from_ptr(empty_stats).to_str().unwrap().to_string();
            assert!(empty_text.contains("0 entries"), "{empty_text}");
            Tcl_Free(empty_stats as *mut c_void);

            // One-word keys include a NULL (zero) key.
            let mut words: TclHashTable = std::mem::zeroed();
            Tcl_InitHashTable(&mut words, TCL_ONE_WORD_KEYS);
            let zero = Tcl_CreateHashEntry(&mut words, ptr::null(), &mut is_new);
            assert!(!zero.is_null());
            assert_eq!(is_new, 1);
            assert_eq!(
                Tcl_CreateHashEntry(&mut words, ptr::null(), &mut is_new),
                zero
            );
            assert_eq!(is_new, 0);
            let other = Tcl_CreateHashEntry(
                &mut words,
                0x1000usize as *const c_void,
                &mut is_new,
            );
            assert!(!other.is_null());
            assert_ne!(other, zero);
            Tcl_DeleteHashEntry(zero);
            let new_zero = Tcl_CreateHashEntry(&mut words, ptr::null(), &mut is_new);
            assert!(!new_zero.is_null());
            assert_eq!(is_new, 1);
            let find = words.create_proc.unwrap();
            assert_eq!(
                find(
                    &mut words,
                    ptr::null::<c_char>(),
                    (-1isize) as *mut c_int,
                ),
                new_zero
            );
            assert_eq!(
                Tcl_CreateHashEntry(&mut words, 0x1000usize as *const c_void, &mut is_new),
                other
            );
            assert_eq!(is_new, 0);
            Tcl_DeleteHashTable(&mut words);

            // Debug create wrapper behaves identically; NULL cleanup is safe.
            let mut db: TclHashTable = std::mem::zeroed();
            Tcl_InitHashTable(&mut db, TCL_STRING_KEYS);
            let de = Tcl_DbCreateHashEntry(
                &mut db,
                b"gamma\0".as_ptr() as *const c_void,
                &mut is_new,
                b"file.c\0".as_ptr() as *const c_char,
                42,
            );
            assert!(!de.is_null());
            assert_eq!(is_new, 1);
            assert_eq!(
                Tcl_DbCreateHashEntry(
                    &mut db,
                    b"gamma\0".as_ptr() as *const c_void,
                    &mut is_new,
                    b"file.c\0".as_ptr() as *const c_char,
                    42,
                ),
                de
            );
            assert_eq!(is_new, 0);
            Tcl_DeleteHashTable(&mut db);

            Tcl_DeleteHashEntry(ptr::null_mut());
            Tcl_DeleteHashTable(ptr::null_mut());
            assert!(Tcl_CreateHashEntry(ptr::null_mut(), ptr::null(), &mut is_new).is_null());

            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn hash_growth_and_stats_histogram() {
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(!Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC,
            )
            .is_null());
            let mut table: TclHashTable = std::mem::zeroed();
            Tcl_InitHashTable(&mut table, TCL_STRING_KEYS);
            let mut keys: Vec<CString> = Vec::new();
            let mut entries = Vec::new();
            for i in 0..60 {
                let key = CString::new(format!("grow-{i}")).unwrap();
                let mut is_new = -1;
                let e = Tcl_CreateHashEntry(
                    &mut table,
                    key.as_ptr() as *const c_void,
                    &mut is_new,
                );
                assert!(!e.is_null());
                assert_eq!(is_new, 1);
                (*e).client_data = i as usize as *mut c_void;
                keys.push(key);
                entries.push(e);
            }
            assert_eq!(table.num_entries, 60);
            assert_eq!(table.num_buckets, 64);
            assert_eq!(table.mask, 63);
            assert_eq!(table.rebuild_size, 192);
            let find = table.create_proc.unwrap();
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(
                    find(
                        &mut table,
                        key.as_ptr() as *const c_char,
                        (-1isize) as *mut c_int
                    ),
                    entries[i]
                );
                let mut is_new = 1;
                assert_eq!(
                    Tcl_CreateHashEntry(
                        &mut table,
                        key.as_ptr() as *const c_void,
                        &mut is_new
                    ),
                    entries[i]
                );
                assert_eq!(is_new, 0);
            }
            let mut search: TclHashSearch = std::mem::zeroed();
            let mut count = 0usize;
            let mut e = Tcl_FirstHashEntry(&mut table, &mut search);
            while !e.is_null() {
                count += 1;
                Tcl_DeleteHashEntry(e);
                e = Tcl_NextHashEntry(&mut search);
            }
            assert_eq!(count, 60);
            assert_eq!(table.num_entries, 0);

            for i in 0..60 {
                let mut is_new = 0;
                let _ = Tcl_CreateHashEntry(
                    &mut table,
                    keys[i].as_ptr() as *const c_void,
                    &mut is_new,
                );
            }
            let stats = Tcl_HashStats(&mut table);
            let text = CStr::from_ptr(stats).to_str().unwrap().to_string();
            Tcl_Free(stats as *mut c_void);
            assert!(text.starts_with("60 entries in table, 64 buckets\n"), "{text}");
            assert!(text.contains("number of buckets with 0 entries:"), "{text}");
            assert!(text.contains("number of buckets with 10 or more entries:"), "{text}");
            assert!(text.contains("average search distance for entry:"), "{text}");
            Tcl_DeleteHashTable(&mut table);
            Tcl_DeleteInterp(interp);
        }
    }
}
