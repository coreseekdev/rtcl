//! Tcl 9.1 dictionary iteration and nested key-path APIs.

use std::os::raw::{c_int, c_void};
use std::ptr;

use super::*;
use crate::stubs_generated::TclStubs;

#[repr(C)]
pub struct TclDictSearch {
    pub next: *mut c_void,
    pub epoch: usize,
    pub dictionary_ptr: *mut TclDict,
}

const DICT_SEARCH_EPOCH: usize = 0x4449_4354_5345_4152; // "DICTSEAR"

struct DictIterState {
    entries: Vec<TclDictEntryCache>,
    pos: usize,
    dict_obj: *mut TclObj,
    epoch: usize,
    #[allow(dead_code)]
    interp: *mut TclInterp,
}

unsafe fn dict_search_finish(search: *mut TclDictSearch) {
    if search.is_null() {
        return;
    }
    let s = &mut *search;
    if s.epoch == DICT_SEARCH_EPOCH && !s.next.is_null() {
        let state = Box::from_raw(s.next as *mut DictIterState);
        for e in &state.entries {
            if !e.value.is_null() {
                Tcl_DecrRefCount(e.value);
            }
            if !e.key.is_null() {
                Tcl_DecrRefCount(e.key);
            }
        }
        drop(state);
    }
    s.next = ptr::null_mut();
    s.epoch = 0;
    s.dictionary_ptr = ptr::null_mut();
}

unsafe fn dict_iter_step(
    search: *mut TclDictSearch,
    key_ptr: *mut *mut TclObj,
    value_ptr: *mut *mut TclObj,
    done_ptr: *mut c_int,
) {
    if !key_ptr.is_null() {
        *key_ptr = ptr::null_mut();
    }
    if !value_ptr.is_null() {
        *value_ptr = ptr::null_mut();
    }
    if search.is_null() {
        if !done_ptr.is_null() {
            *done_ptr = 1;
        }
        return;
    }
    let s = &mut *search;
    if s.epoch != DICT_SEARCH_EPOCH || s.next.is_null() {
        if !done_ptr.is_null() {
            *done_ptr = 1;
        }
        return;
    }
    let state_ptr = s.next as *mut DictIterState;
    let state = &mut *state_ptr;
    if !state.dict_obj.is_null()
        && obj_box(state.dict_obj).dict_epoch != state.epoch
    {
        dict_search_finish(search);
        if !done_ptr.is_null() {
            *done_ptr = 1;
        }
        return;
    }
    if state.pos >= state.entries.len() {
        dict_search_finish(search);
        if !done_ptr.is_null() {
            *done_ptr = 1;
        }
        return;
    }
    let pos = state.pos;
    let entry = state.entries[pos];
    state.pos = pos + 1;
    if !key_ptr.is_null() {
        *key_ptr = entry.key;
    }
    if !value_ptr.is_null() {
        *value_ptr = entry.value;
    }
    if !done_ptr.is_null() {
        *done_ptr = 0;
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DictObjFirst(
    interp: *mut TclInterp,
    dict_ptr: *mut TclObj,
    search_ptr: *mut TclDictSearch,
    key_ptr: *mut *mut TclObj,
    value_ptr: *mut *mut TclObj,
    done_ptr: *mut c_int,
) -> c_int {
    if !key_ptr.is_null() {
        *key_ptr = ptr::null_mut();
    }
    if !value_ptr.is_null() {
        *value_ptr = ptr::null_mut();
    }
    if !done_ptr.is_null() {
        *done_ptr = 0;
    }
    if !search_ptr.is_null() {
        // Keep Failed First + Done/Next safe even if the caller's struct was
        // uninitialized stack storage.
        *search_ptr = TclDictSearch {
            next: ptr::null_mut(),
            epoch: 0,
            dictionary_ptr: ptr::null_mut(),
        };
    }
    if dict_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjFirst: null dictionary");
    }
    if search_ptr.is_null() || done_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjFirst: null search/done pointer");
    }
    if let Err(msg) = dict_cache_ensure(dict_ptr) {
        return set_error(
            interp,
            if msg == "missing value to go with key" {
                msg
            } else {
                "expected dictionary for Tcl_DictObjFirst"
            },
        );
    }
    let entries = dict_cache_snapshot(dict_ptr).unwrap_or_default();
    if entries.is_empty() {
        *done_ptr = 1;
        return TCL_OK;
    }
    for e in &entries {
        if !e.key.is_null() {
            Tcl_IncrRefCount(e.key);
        }
        if !e.value.is_null() {
            Tcl_IncrRefCount(e.value);
        }
    }
    let state = Box::new(DictIterState {
        entries,
        pos: 0,
        dict_obj: dict_ptr,
        epoch: obj_box(dict_ptr).dict_epoch,
        interp,
    });
    *search_ptr = TclDictSearch {
        next: Box::into_raw(state) as *mut c_void,
        epoch: DICT_SEARCH_EPOCH,
        dictionary_ptr: dict_ptr as *mut TclDict,
    };
    let mut done = 0;
    dict_iter_step(search_ptr, key_ptr, value_ptr, &mut done);
    *done_ptr = done;
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DictObjNext(
    search_ptr: *mut TclDictSearch,
    key_ptr: *mut *mut TclObj,
    value_ptr: *mut *mut TclObj,
    done_ptr: *mut c_int,
) {
    dict_iter_step(search_ptr, key_ptr, value_ptr, done_ptr);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DictObjDone(search_ptr: *mut TclDictSearch) {
    dict_search_finish(search_ptr);
}

unsafe fn collect_key_objs(
    interp: *mut TclInterp,
    fn_name: &str,
    keyc: TclSize,
    keyv: *const *mut TclObj,
) -> Result<Vec<*mut TclObj>, c_int> {
    if keyc < 1 {
        return Err(set_error(interp, &format!("{fn_name}: empty key list")));
    }
    if keyv.is_null() {
        return Err(set_error(interp, &format!("{fn_name}: null key array")));
    }
    let mut keys = Vec::with_capacity(keyc as usize);
    for i in 0..keyc as usize {
        let key_obj = *keyv.add(i);
        if key_obj.is_null() {
            return Err(set_error(interp, &format!("{fn_name}: null key")));
        }
        keys.push(key_obj);
    }
    Ok(keys)
}

unsafe fn dict_put_path_objs(
    interp: *mut TclInterp,
    dict_obj: *mut TclObj,
    keys: &[*mut TclObj],
    value_obj: *mut TclObj,
) -> Result<(), String> {
    if keys.is_empty() {
        return Err("empty key list".to_string());
    }
    let key = keys[0];
    let key_bytes = obj_bytes(key).to_vec();
    if keys.len() == 1 {
        if let Some(idx) = dict_find_index(dict_obj, &key_bytes) {
            Tcl_IncrRefCount(value_obj);
            let old = {
                let entries = obj_box(dict_obj).dict_entries.as_mut().unwrap();
                let old = entries[idx].value;
                entries[idx].value = value_obj;
                old
            };
            if !old.is_null() {
                Tcl_DecrRefCount(old);
            }
        } else {
            Tcl_IncrRefCount(key);
            Tcl_IncrRefCount(value_obj);
            obj_box(dict_obj)
                .dict_entries
                .as_mut()
                .unwrap()
                .push(TclDictEntryCache {
                    key,
                    value: value_obj,
                });
        }
        sync_dict_string(dict_obj);
        return Ok(());
    }
    if let Some(idx) = dict_find_index(dict_obj, &key_bytes) {
        let child = obj_box(dict_obj).dict_entries.as_ref().unwrap()[idx].value;
        if child.is_null() {
            return Err("expected dictionary".to_string());
        }
        dict_cache_ensure(child)
            .map_err(|e| e.to_string())?;
        dict_put_path_objs(interp, child, &keys[1..], value_obj)?;
        sync_dict_string(dict_obj);
    } else {
        let child = Tcl_NewDictObj();
        if let Err(err) = dict_put_path_objs(interp, child, &keys[1..], value_obj) {
            Tcl_DecrRefCount(child);
            return Err(err);
        }
        Tcl_IncrRefCount(key);
        Tcl_IncrRefCount(child);
        obj_box(dict_obj)
            .dict_entries
            .as_mut()
            .unwrap()
            .push(TclDictEntryCache {
                key,
                value: child,
            });
        sync_dict_string(dict_obj);
    }
    Ok(())
}

unsafe fn dict_remove_path_objs(
    interp: *mut TclInterp,
    dict_obj: *mut TclObj,
    keys: &[*mut TclObj],
) -> Result<(), String> {
    if keys.is_empty() {
        return Err("empty key list".to_string());
    }
    let key = keys[0];
    let key_bytes = obj_bytes(key).to_vec();
    if keys.len() == 1 {
        if let Some(idx) = dict_find_index(dict_obj, &key_bytes) {
            let removed = {
                let entries = obj_box(dict_obj).dict_entries.as_mut().unwrap();
                entries.remove(idx)
            };
            if !removed.key.is_null() {
                Tcl_DecrRefCount(removed.key);
            }
            if !removed.value.is_null() {
                Tcl_DecrRefCount(removed.value);
            }
        }
        sync_dict_string(dict_obj);
        return Ok(());
    }
    let Some(idx) = dict_find_index(dict_obj, &key_bytes) else {
        return Err(format!(
            "key \"{}\" not known in dictionary",
            obj_string(key)
        ));
    };
    let child = obj_box(dict_obj).dict_entries.as_ref().unwrap()[idx].value;
    if child.is_null() {
        return Err("expected dictionary".to_string());
    }
    dict_cache_ensure(child)
        .map_err(|e| e.to_string())?;
    dict_remove_path_objs(interp, child, &keys[1..])?;
    sync_dict_string(dict_obj);
    Ok(())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DictObjPutKeyList(
    interp: *mut TclInterp,
    dict_ptr: *mut TclObj,
    keyc: TclSize,
    keyv: *const *mut TclObj,
    value_ptr: *mut TclObj,
) -> c_int {
    if dict_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjPutKeyList: null dictionary");
    }
    if value_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjPutKeyList: null value");
    }
    if (*dict_ptr).ref_count > 1 {
        return set_error(interp, "Tcl_DictObjPutKeyList called with shared object");
    }
    let keys = match collect_key_objs(interp, "Tcl_DictObjPutKeyList", keyc, keyv) {
        Ok(k) => k,
        Err(rc) => return rc,
    };
    if let Err(msg) = dict_cache_ensure(dict_ptr) {
        return set_error(
            interp,
            if msg == "missing value to go with key" {
                msg
            } else {
                "expected dictionary for Tcl_DictObjPutKeyList"
            },
        );
    }
    if let Err(msg) = dict_put_path_objs(interp, dict_ptr, &keys, value_ptr) {
        return set_error(interp, &msg);
    }
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DictObjRemoveKeyList(
    interp: *mut TclInterp,
    dict_ptr: *mut TclObj,
    keyc: TclSize,
    keyv: *const *mut TclObj,
) -> c_int {
    if dict_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjRemoveKeyList: null dictionary");
    }
    if (*dict_ptr).ref_count > 1 {
        return set_error(interp, "Tcl_DictObjRemoveKeyList called with shared object");
    }
    let keys = match collect_key_objs(interp, "Tcl_DictObjRemoveKeyList", keyc, keyv) {
        Ok(k) => k,
        Err(rc) => return rc,
    };
    if let Err(msg) = dict_cache_ensure(dict_ptr) {
        return set_error(
            interp,
            if msg == "missing value to go with key" {
                msg
            } else {
                "expected dictionary for Tcl_DictObjRemoveKeyList"
            },
        );
    }
    if let Err(msg) = dict_remove_path_objs(interp, dict_ptr, &keys) {
        return set_error(interp, &msg);
    }
    TCL_OK
}

pub fn fill_dict(s: &mut TclStubs) {
    let slots: &[(usize, *const c_void)] = &[
        (498, Tcl_DictObjFirst as *const () as *const c_void),
        (499, Tcl_DictObjNext as *const () as *const c_void),
        (500, Tcl_DictObjDone as *const () as *const c_void),
        (501, Tcl_DictObjPutKeyList as *const () as *const c_void),
        (502, Tcl_DictObjRemoveKeyList as *const () as *const c_void),
    ];
    for &(idx, fp) in slots {
        s.slots[idx] = fp;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::raw::c_char;

    unsafe fn init_interp() -> *mut TclInterp {
        let interp = Tcl_CreateInterp();
        assert!(!Tcl_InitStubs(
            interp,
            b"9.1\0".as_ptr() as *const c_char,
            0,
            crate::stubs_generated::TCL_STUB_MAGIC,
        )
        .is_null());
        interp
    }

    unsafe fn dict_set(dict: *mut TclObj, key: &str, value: &str) {
        let k = new_obj_from_str(key);
        let v = new_obj_from_str(value);
        Tcl_IncrRefCount(k);
        Tcl_IncrRefCount(v);
        let rc = crate::Tcl_DictObjPut(ptr::null_mut(), dict, k, v);
        assert_eq!(rc, TCL_OK);
        Tcl_DecrRefCount(v);
        Tcl_DecrRefCount(k);
    }

    unsafe fn dict_get(interp: *mut TclInterp, dict: *mut TclObj, key: &str) -> Option<String> {
        let k = new_obj_from_str(key);
        Tcl_IncrRefCount(k);
        let mut out: *mut TclObj = ptr::null_mut();
        let rc = crate::Tcl_DictObjGet(interp, dict, k, &mut out);
        Tcl_DecrRefCount(k);
        assert_eq!(rc, TCL_OK);
        if out.is_null() {
            None
        } else {
            Some(obj_string(out))
        }
    }

    #[test]
    fn dict_search_abi_layout() {
        assert_eq!(std::mem::size_of::<TclDictSearch>(), 24);
        assert_eq!(std::mem::offset_of!(TclDictSearch, next), 0);
        assert_eq!(std::mem::offset_of!(TclDictSearch, epoch), 8);
        assert_eq!(std::mem::offset_of!(TclDictSearch, dictionary_ptr), 16);
    }

    #[test]
    fn dict_iteration_full_and_early_done() {
        unsafe {
            let interp = init_interp();
            let dict = Tcl_NewDictObj();
            Tcl_IncrRefCount(dict);
            dict_set(dict, "alpha", "1");
            dict_set(dict, "beta", "two words");
            dict_set(dict, "gamma", "");

            let mut search: TclDictSearch = std::mem::zeroed();
            let mut key: *mut TclObj = ptr::null_mut();
            let mut value: *mut TclObj = ptr::null_mut();
            let mut done: c_int = 0;
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    dict,
                    &mut search,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_OK
            );
            let mut seen = Vec::new();
            while done == 0 {
                assert!(!key.is_null());
                assert!(!value.is_null());
                seen.push((obj_string(key), obj_string(value)));
                Tcl_DictObjNext(&mut search, &mut key, &mut value, &mut done);
            }
            assert!(key.is_null());
            assert!(value.is_null());
            assert_eq!(search.epoch, 0);
            assert!(search.next.is_null());
            seen.sort();
            assert_eq!(
                seen,
                vec![
                    ("alpha".to_string(), "1".to_string()),
                    ("beta".to_string(), "two words".to_string()),
                    ("gamma".to_string(), String::new()),
                ]
            );
            Tcl_DictObjDone(&mut search);

            // Early termination releases the search state and Next stays safe.
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    dict,
                    &mut search,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_OK
            );
            assert_eq!(done, 0);
            assert!(!key.is_null());
            Tcl_DictObjDone(&mut search);
            assert_eq!(search.epoch, 0);
            Tcl_DictObjNext(&mut search, &mut key, &mut value, &mut done);
            assert_eq!(done, 1);
            assert!(key.is_null() && value.is_null());

            // Empty dict completes immediately.
            let empty = Tcl_NewDictObj();
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    empty,
                    &mut search,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_OK
            );
            assert_eq!(done, 1);
            assert!(search.next.is_null());

            // Odd list is not a dictionary.
            let bad = new_obj_from_str("a b c");
            Tcl_IncrRefCount(bad);
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    bad,
                    &mut search,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_ERROR
            );
            Tcl_DecrRefCount(bad);

            Tcl_DecrRefCount(dict);
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn dict_nested_key_lists_and_errors() {
        unsafe {
            let interp = init_interp();
            let dict = Tcl_NewDictObj();
            Tcl_IncrRefCount(dict);

            let k1 = new_obj_from_str("a");
            let k2 = new_obj_from_str("b");
            let k3 = new_obj_from_str("c");
            Tcl_IncrRefCount(k1);
            Tcl_IncrRefCount(k2);
            Tcl_IncrRefCount(k3);
            let val = new_obj_from_str("42");
            Tcl_IncrRefCount(val);

            let keys2 = [k1, k2];
            assert_eq!(
                Tcl_DictObjPutKeyList(interp, dict, 2, keys2.as_ptr(), val),
                TCL_OK
            );
            let nested = dict_get(interp, dict, "a").expect("nested dict");
            let nested_obj = new_obj_from_str(&nested);
            Tcl_IncrRefCount(nested_obj);
            assert_eq!(
                dict_get(interp, nested_obj, "b").as_deref(),
                Some("42")
            );

            // Deep path creates missing intermediate dicts.
            let kx = new_obj_from_str("x");
            let ky = new_obj_from_str("y");
            let kz = new_obj_from_str("z");
            Tcl_IncrRefCount(kx);
            Tcl_IncrRefCount(ky);
            Tcl_IncrRefCount(kz);
            let deep = [kx, ky, kz];
            assert_eq!(
                Tcl_DictObjPutKeyList(interp, dict, 3, deep.as_ptr(), val),
                TCL_OK
            );
            let xstr = dict_get(interp, dict, "x").unwrap();
            let x_obj = new_obj_from_str(&xstr);
            Tcl_IncrRefCount(x_obj);
            let ystr = dict_get(interp, x_obj, "y").unwrap();
            let y_obj = new_obj_from_str(&ystr);
            Tcl_IncrRefCount(y_obj);
            assert_eq!(dict_get(interp, y_obj, "z").as_deref(), Some("42"));

            // Replace existing deep leaf.
            let val2 = new_obj_from_str("99");
            Tcl_IncrRefCount(val2);
            assert_eq!(
                Tcl_DictObjPutKeyList(interp, dict, 3, deep.as_ptr(), val2),
                TCL_OK
            );
            let xstr = dict_get(interp, dict, "x").unwrap();
            let x_obj2 = new_obj_from_str(&xstr);
            Tcl_IncrRefCount(x_obj2);
            let ystr = dict_get(interp, x_obj2, "y").unwrap();
            let y_obj2 = new_obj_from_str(&ystr);
            Tcl_IncrRefCount(y_obj2);
            assert_eq!(dict_get(interp, y_obj2, "z").as_deref(), Some("99"));

            // Removing a deep leaf keeps the now-empty intermediate dict.
            assert_eq!(
                Tcl_DictObjRemoveKeyList(interp, dict, 3, deep.as_ptr()),
                TCL_OK
            );
            let xstr = dict_get(interp, dict, "x").unwrap();
            let x_obj3 = new_obj_from_str(&xstr);
            Tcl_IncrRefCount(x_obj3);
            let ystr = dict_get(interp, x_obj3, "y").unwrap();
            let y_obj3 = new_obj_from_str(&ystr);
            Tcl_IncrRefCount(y_obj3);
            let mut ysize: TclSize = -1;
            assert_eq!(
                crate::Tcl_DictObjSize(ptr::null_mut(), y_obj3, &mut ysize),
                TCL_OK
            );
            assert_eq!(ysize, 0);

            // Removing a missing leaf is not an error.
            let missing = new_obj_from_str("zzz");
            Tcl_IncrRefCount(missing);
            assert_eq!(
                Tcl_DictObjRemoveKeyList(interp, dict, 1, [missing].as_ptr()),
                TCL_OK
            );
            // Missing intermediate path and scalar intermediate are errors.
            assert_eq!(
                Tcl_DictObjRemoveKeyList(
                    interp,
                    dict,
                    2,
                    [missing, k2].as_ptr()
                ),
                TCL_ERROR
            );
            assert_eq!(
                Tcl_DictObjPutKeyList(interp, dict, 3, [k1, k2, k3].as_ptr(), val),
                TCL_ERROR
            );
            // Empty key path and null args are errors, not panics.
            assert_eq!(
                Tcl_DictObjPutKeyList(interp, dict, 0, keys2.as_ptr(), val),
                TCL_ERROR
            );
            assert_eq!(
                Tcl_DictObjPutKeyList(interp, ptr::null_mut(), 1, keys2.as_ptr(), val),
                TCL_ERROR
            );
            assert_eq!(
                Tcl_DictObjRemoveKeyList(interp, dict, 0, keys2.as_ptr()),
                TCL_ERROR
            );

            Tcl_DecrRefCount(kz);
            Tcl_DecrRefCount(ky);
            Tcl_DecrRefCount(kx);
            Tcl_DecrRefCount(y_obj3);
            Tcl_DecrRefCount(x_obj3);
            Tcl_DecrRefCount(y_obj2);
            Tcl_DecrRefCount(x_obj2);
            Tcl_DecrRefCount(y_obj);
            Tcl_DecrRefCount(x_obj);
            Tcl_DecrRefCount(val2);
            Tcl_DecrRefCount(missing);
            Tcl_DecrRefCount(val);
            Tcl_DecrRefCount(k3);
            Tcl_DecrRefCount(k2);
            Tcl_DecrRefCount(k1);
            Tcl_DecrRefCount(dict);
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn dict_search_boundary_edges() {
        unsafe {
            let interp = init_interp();

            // Single-pair dict parsed from string.
            let single = new_obj_from_str("only value");
            Tcl_IncrRefCount(single);
            let mut search: TclDictSearch = std::mem::zeroed();
            let mut key: *mut TclObj = ptr::null_mut();
            let mut value: *mut TclObj = ptr::null_mut();
            let mut done = -1;
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    single,
                    &mut search,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_OK
            );
            assert_eq!(done, 0);
            assert_eq!(search.epoch, DICT_SEARCH_EPOCH);
            assert_eq!(obj_string(key), "only");
            assert_eq!(obj_string(value), "value");
            Tcl_DictObjNext(&mut search, &mut key, &mut value, &mut done);
            assert_eq!(done, 1);
            assert!(key.is_null() && value.is_null());
            assert_eq!(search.epoch, 0);
            assert!(search.next.is_null());
            done = -1;
            Tcl_DictObjNext(&mut search, &mut key, &mut value, &mut done);
            assert_eq!(done, 1);
            Tcl_DictObjDone(&mut search);
            Tcl_DictObjDone(&mut search);

            // Empty and whitespace-only strings are empty dictionaries.
            for text in ["", "   ", "\n\t"] {
                let empty = new_obj_from_str(text);
                Tcl_IncrRefCount(empty);
                done = 0;
                key = 1usize as *mut TclObj;
                value = 1usize as *mut TclObj;
                assert_eq!(
                    Tcl_DictObjFirst(
                        interp,
                        empty,
                        &mut search,
                        &mut key,
                        &mut value,
                        &mut done
                    ),
                    TCL_OK
                );
                assert_eq!(done, 1);
                assert!(key.is_null() && value.is_null());
                assert!(search.next.is_null() && search.epoch == 0);
                Tcl_DictObjDone(&mut search);
                Tcl_DecrRefCount(empty);
            }

            // Braced/quoted keys, empty key/value, and mixed ordering.
            let complex = new_obj_from_str(
                "{a b} {x y} c {} {} {} {q\\k} v\\ w",
            );
            Tcl_IncrRefCount(complex);
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    complex,
                    &mut search,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_OK
            );
            let mut seen = Vec::new();
            while done == 0 {
                seen.push((obj_string(key), obj_string(value)));
                Tcl_DictObjNext(&mut search, &mut key, &mut value, &mut done);
            }
            seen.sort();
            assert_eq!(
                seen,
                vec![
                    (String::new(), String::new()),
                    ("a b".to_string(), "x y".to_string()),
                    ("c".to_string(), String::new()),
                    ("q\\k".to_string(), "v w".to_string()),
                ]
            );

            // Two concurrent searches on the same dictionary are independent.
            let multi = new_obj_from_str("a 1 b 2 c 3");
            Tcl_IncrRefCount(multi);
            let mut s1: TclDictSearch = std::mem::zeroed();
            let mut s2: TclDictSearch = std::mem::zeroed();
            let (mut k1, mut v1) = (ptr::null_mut(), ptr::null_mut());
            let (mut k2, mut v2) = (ptr::null_mut(), ptr::null_mut());
            let (mut d1, mut d2) = (0, 0);
            assert_eq!(
                Tcl_DictObjFirst(interp, multi, &mut s1, &mut k1, &mut v1, &mut d1),
                TCL_OK
            );
            assert_eq!(
                Tcl_DictObjFirst(interp, multi, &mut s2, &mut k2, &mut v2, &mut d2),
                TCL_OK
            );
            assert_eq!((obj_string(k1), obj_string(v1)), ("a".into(), "1".into()));
            assert_eq!((obj_string(k2), obj_string(v2)), ("a".into(), "1".into()));
            Tcl_DictObjNext(&mut s1, &mut k1, &mut v1, &mut d1);
            assert_eq!((obj_string(k1), obj_string(v1)), ("b".into(), "2".into()));
            Tcl_DictObjNext(&mut s2, &mut k2, &mut v2, &mut d2);
            assert_eq!((obj_string(k2), obj_string(v2)), ("b".into(), "2".into()));
            Tcl_DictObjNext(&mut s1, &mut k1, &mut v1, &mut d1);
            Tcl_DictObjNext(&mut s2, &mut k2, &mut v2, &mut d2);
            assert_eq!((d1, d2), (0, 0));
            Tcl_DictObjNext(&mut s1, &mut k1, &mut v1, &mut d1);
            Tcl_DictObjNext(&mut s2, &mut k2, &mut v2, &mut d2);
            assert_eq!((d1, d2), (1, 1));

            // NULL search/done/output pointers stay safe.
            let two = new_obj_from_str("a 1 b 2");
            Tcl_IncrRefCount(two);
            done = 0;
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    two,
                    ptr::null_mut(),
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_ERROR
            );
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    two,
                    &mut search,
                    &mut key,
                    &mut value,
                    ptr::null_mut()
                ),
                TCL_ERROR
            );
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    two,
                    &mut search,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut done
                ),
                TCL_OK
            );
            assert_eq!(done, 0);
            Tcl_DictObjNext(
                &mut search,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            Tcl_DictObjNext(
                &mut search,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut done,
            );
            assert_eq!(done, 1);
            Tcl_DictObjNext(
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            Tcl_DictObjDone(ptr::null_mut());

            // Error in First clears a dirty search struct; Done/Next are safe.
            let bad = new_obj_from_str("a b c");
            Tcl_IncrRefCount(bad);
            let mut dirty = TclDictSearch {
                next: 1usize as *mut c_void,
                epoch: 0xdead_beef,
                dictionary_ptr: ptr::null_mut(),
            };
            done = 0;
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    bad,
                    &mut dirty,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_ERROR
            );
            assert!(dirty.next.is_null());
            assert_eq!(dirty.epoch, 0);
            assert!(dirty.dictionary_ptr.is_null());
            Tcl_DictObjNext(&mut dirty, &mut key, &mut value, &mut done);
            assert_eq!(done, 1);
            Tcl_DictObjDone(&mut dirty);
            assert_eq!(
                Tcl_DictObjFirst(
                    ptr::null_mut(),
                    bad,
                    &mut search,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_ERROR
            );
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    ptr::null_mut(),
                    &mut search,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_ERROR
            );

            let mut sz: TclSize = -1;
            assert_eq!(
                crate::Tcl_DictObjSize(interp, ptr::null_mut(), &mut sz),
                TCL_ERROR
            );
            assert_eq!(
                crate::Tcl_DictObjSize(interp, two, ptr::null_mut()),
                TCL_ERROR
            );
            value = 1usize as *mut TclObj;
            assert_eq!(
                crate::Tcl_DictObjGet(interp, ptr::null_mut(), key, &mut value),
                TCL_ERROR
            );
            assert!(value.is_null());
            assert_eq!(
                crate::Tcl_DictObjGet(interp, two, ptr::null_mut(), &mut value),
                TCL_ERROR
            );
            assert_eq!(
                crate::Tcl_DictObjRemove(interp, ptr::null_mut(), key),
                TCL_ERROR
            );
            assert_eq!(
                crate::Tcl_DictObjRemove(interp, two, ptr::null_mut()),
                TCL_ERROR
            );

            Tcl_DecrRefCount(bad);
            Tcl_DecrRefCount(two);
            Tcl_DecrRefCount(multi);
            Tcl_DecrRefCount(complex);
            Tcl_DecrRefCount(single);
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn dict_duplicate_keys_follow_tcl_semantics() {
        unsafe {
            let interp = init_interp();

            // Raw duplicate keys: unique key count, last value, first position.
            let dict = new_obj_from_str("a 1 b 2 a 3");
            Tcl_IncrRefCount(dict);
            let mut size: TclSize = -1;
            assert_eq!(
                crate::Tcl_DictObjSize(interp, dict, &mut size),
                TCL_OK
            );
            assert_eq!(size, 2);
            assert_eq!(dict_get(interp, dict, "a").as_deref(), Some("3"));
            assert_eq!(dict_get(interp, dict, "b").as_deref(), Some("2"));
            assert_eq!(dict_get(interp, dict, "missing"), None);

            let mut search: TclDictSearch = std::mem::zeroed();
            let mut key: *mut TclObj = ptr::null_mut();
            let mut value: *mut TclObj = ptr::null_mut();
            let mut done = 0;
            assert_eq!(
                Tcl_DictObjFirst(
                    interp,
                    dict,
                    &mut search,
                    &mut key,
                    &mut value,
                    &mut done
                ),
                TCL_OK
            );
            let mut order = Vec::new();
            while done == 0 {
                order.push((obj_string(key), obj_string(value)));
                Tcl_DictObjNext(&mut search, &mut key, &mut value, &mut done);
            }
            assert_eq!(
                order,
                vec![
                    ("a".to_string(), "3".to_string()),
                    ("b".to_string(), "2".to_string()),
                ]
            );
            // Read-only operations do not rewrite the source string rep.
            assert_eq!(obj_string(dict), "a 1 b 2 a 3");

            // Mutation canonicalizes with first-occurrence key order.
            let key_c = new_obj_from_str("c");
            let val_4 = new_obj_from_str("4");
            Tcl_IncrRefCount(key_c);
            Tcl_IncrRefCount(val_4);
            assert_eq!(
                crate::Tcl_DictObjPut(interp, dict, key_c, val_4),
                TCL_OK
            );
            assert_eq!(obj_string(dict), "a 3 b 2 c 4");
            Tcl_DecrRefCount(val_4);
            Tcl_DecrRefCount(key_c);

            // Updating an existing key keeps its original position.
            let key_b = new_obj_from_str("b");
            let val_9 = new_obj_from_str("9");
            Tcl_IncrRefCount(key_b);
            Tcl_IncrRefCount(val_9);
            assert_eq!(
                crate::Tcl_DictObjPut(interp, dict, key_b, val_9),
                TCL_OK
            );
            assert_eq!(obj_string(dict), "a 3 b 9 c 4");
            Tcl_DecrRefCount(val_9);
            Tcl_DecrRefCount(key_b);

            // Direct Remove with a missing key leaves the string rep alone
            // (Tcl 9.1 Tcl_DictObjRemove only invalidates on deletion), while
            // RemoveKeyList canonicalizes even for a missing leaf.
            let dup = new_obj_from_str("a 1 a 2");
            Tcl_IncrRefCount(dup);
            let missing = new_obj_from_str("z");
            Tcl_IncrRefCount(missing);
            assert_eq!(
                crate::Tcl_DictObjRemove(interp, dup, missing),
                TCL_OK
            );
            assert_eq!(obj_string(dup), "a 1 a 2");
            assert_eq!(dict_get(interp, dup, "a").as_deref(), Some("2"));
            let path_missing = [missing];
            assert_eq!(
                Tcl_DictObjRemoveKeyList(interp, dup, 1, path_missing.as_ptr()),
                TCL_OK
            );
            assert_eq!(obj_string(dup), "a 2");

            // Removing a duplicated key removes all occurrences.
            let val = new_obj_from_str("x");
            Tcl_IncrRefCount(val);
            assert_eq!(
                crate::Tcl_DictObjPut(interp, dup, missing, val),
                TCL_OK
            );
            assert_eq!(obj_string(dup), "a 2 z x");
            let key_a = new_obj_from_str("a");
            Tcl_IncrRefCount(key_a);
            assert_eq!(
                crate::Tcl_DictObjRemove(interp, dup, key_a),
                TCL_OK
            );
            assert_eq!(obj_string(dup), "z x");
            assert_eq!(
                crate::Tcl_DictObjSize(interp, dup, &mut size),
                TCL_OK
            );
            assert_eq!(size, 1);

            // Nested duplicate keys canonicalize on path mutation too.
            let nested = new_obj_from_str("x {k 1 k 2}");
            Tcl_IncrRefCount(nested);
            let key_x = new_obj_from_str("x");
            let path_k = new_obj_from_str("k");
            let val_9 = new_obj_from_str("9");
            Tcl_IncrRefCount(key_x);
            Tcl_IncrRefCount(path_k);
            Tcl_IncrRefCount(val_9);
            let path = [key_x, path_k];
            assert_eq!(
                Tcl_DictObjPutKeyList(interp, nested, 2, path.as_ptr(), val_9),
                TCL_OK
            );
            assert_eq!(obj_string(nested), "x {k 9}");
            assert_eq!(
                dict_get(interp, nested, "x").as_deref(),
                Some("k 9")
            );
            Tcl_DecrRefCount(val_9);
            Tcl_DecrRefCount(path_k);

            let nested2 = new_obj_from_str("x {k 1 k 2}");
            Tcl_IncrRefCount(nested2);
            let path_missing = [key_x, missing];
            assert_eq!(
                Tcl_DictObjRemoveKeyList(interp, nested2, 2, path_missing.as_ptr()),
                TCL_OK
            );
            assert_eq!(obj_string(nested2), "x {k 2}");
            assert_eq!(
                dict_get(interp, nested2, "x").as_deref(),
                Some("k 2")
            );

            Tcl_DecrRefCount(nested2);
            Tcl_DecrRefCount(key_x);
            Tcl_DecrRefCount(nested);
            Tcl_DecrRefCount(key_a);
            Tcl_DecrRefCount(val);
            Tcl_DecrRefCount(missing);
            Tcl_DecrRefCount(dup);
            Tcl_DecrRefCount(dict);
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn dict_shared_guard_and_search_epoch() {
        unsafe {
            let interp = init_interp();
            let d = Tcl_NewDictObj();
            Tcl_IncrRefCount(d);
            let k = new_obj_from_str("a");
            let v = new_obj_from_str("1");
            Tcl_IncrRefCount(k);
            Tcl_IncrRefCount(v);
            assert_eq!(crate::Tcl_DictObjPut(interp, d, k, v), TCL_OK);
            Tcl_DecrRefCount(v);
            Tcl_DecrRefCount(k);

            // Shared object mutation fails safely (Tcl panics, prototype errors).
            Tcl_IncrRefCount(d);
            let k2 = new_obj_from_str("b");
            let v2 = new_obj_from_str("2");
            Tcl_IncrRefCount(k2);
            Tcl_IncrRefCount(v2);
            assert_eq!(crate::Tcl_DictObjPut(interp, d, k2, v2), TCL_ERROR);
            assert_eq!(crate::Tcl_DictObjRemove(interp, d, k2), TCL_ERROR);
            let path = [k2];
            assert_eq!(
                Tcl_DictObjPutKeyList(interp, d, 1, path.as_ptr(), v2),
                TCL_ERROR
            );
            assert_eq!(
                Tcl_DictObjRemoveKeyList(interp, d, 1, path.as_ptr()),
                TCL_ERROR
            );
            assert_eq!(obj_string(d), "a 1");
            Tcl_DecrRefCount(v2);
            Tcl_DecrRefCount(k2);
            Tcl_DecrRefCount(d);

            let k3 = new_obj_from_str("b");
            let v3 = new_obj_from_str("2");
            Tcl_IncrRefCount(k3);
            Tcl_IncrRefCount(v3);
            assert_eq!(crate::Tcl_DictObjPut(interp, d, k3, v3), TCL_OK);
            Tcl_DecrRefCount(v3);
            Tcl_DecrRefCount(k3);
            assert_eq!(obj_string(d), "a 1 b 2");

            // Mutating during a search terminates it instead of stale snapshot
            // or a process panic (documented safe deviation from Tcl panic).
            let mut search: TclDictSearch = std::mem::zeroed();
            let mut key: *mut TclObj = ptr::null_mut();
            let mut value: *mut TclObj = ptr::null_mut();
            let mut done = 0;
            assert_eq!(
                Tcl_DictObjFirst(interp, d, &mut search, &mut key, &mut value, &mut done),
                TCL_OK
            );
            assert_eq!(done, 0);
            let kx = new_obj_from_str("x");
            let vx = new_obj_from_str("3");
            Tcl_IncrRefCount(kx);
            Tcl_IncrRefCount(vx);
            assert_eq!(crate::Tcl_DictObjPut(interp, d, kx, vx), TCL_OK);
            Tcl_DecrRefCount(vx);
            Tcl_DecrRefCount(kx);
            Tcl_DictObjNext(&mut search, &mut key, &mut value, &mut done);
            assert_eq!(done, 1);
            assert!(key.is_null() && value.is_null());
            Tcl_DictObjDone(&mut search);
            assert_eq!(obj_string(d), "a 1 b 2 x 3");
            Tcl_DecrRefCount(d);
            Tcl_DeleteInterp(interp);
        }
    }
}
