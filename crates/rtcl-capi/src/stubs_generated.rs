// Generated from Tcl 9.1 generic/tclDecls.h TclStubs field order.
use std::os::raw::{c_int, c_void};

#[repr(C)]
pub struct TclStubHooks {
    pub tcl_plat_stubs: *const c_void,
    pub tcl_int_stubs: *const c_void,
    pub tcl_int_plat_stubs: *const c_void,
}

#[repr(C)]
pub struct TclStubs {
    pub magic: c_int,
    pub hooks: *const TclStubHooks,
    pub slots: [*const c_void; 703],
}

pub const TCL_STUB_MAGIC: c_int = (0xFCA3BACBu32.wrapping_add(std::mem::size_of::<usize>() as u32)) as i32;

pub fn empty_stubs() -> TclStubs {
    TclStubs {
        magic: TCL_STUB_MAGIC,
        hooks: std::ptr::null(),
        slots: [std::ptr::null(); 703],
    }
}

pub fn fill_implemented(s: &mut TclStubs) {
    s.slots[3] = crate::Tcl_Alloc as *const () as *const c_void;
    s.slots[4] = crate::Tcl_Free as *const () as *const c_void;
    s.slots[5] = crate::Tcl_Realloc as *const () as *const c_void;
    s.slots[6] = crate::Tcl_DbCkalloc as *const () as *const c_void;
    s.slots[7] = crate::Tcl_DbCkfree as *const () as *const c_void;
    s.slots[8] = crate::Tcl_DbCkrealloc as *const () as *const c_void;
    s.slots[16] = crate::Tcl_AppendToObj as *const () as *const c_void;
    s.slots[17] = crate::Tcl_ConcatObj as *const () as *const c_void;
    s.slots[19] = crate::Tcl_DbDecrRefCount as *const () as *const c_void;
    s.slots[20] = crate::Tcl_DbIncrRefCount as *const () as *const c_void;
    s.slots[21] = crate::Tcl_DbIsShared as *const () as *const c_void;
    s.slots[24] = crate::Tcl_DbNewDoubleObj as *const () as *const c_void;
    s.slots[25] = crate::Tcl_DbNewListObj as *const () as *const c_void;
    s.slots[27] = crate::Tcl_DbNewObj as *const () as *const c_void;
    s.slots[28] = crate::Tcl_DbNewStringObj as *const () as *const c_void;
    s.slots[29] = crate::Tcl_DuplicateObj as *const () as *const c_void;
    s.slots[30] = crate::TclFreeObj as *const () as *const c_void;
    s.slots[34] = crate::Tcl_GetDouble as *const () as *const c_void;
    s.slots[35] = crate::Tcl_GetDoubleFromObj as *const () as *const c_void;
    s.slots[37] = crate::Tcl_GetInt as *const () as *const c_void;
    s.slots[38] = crate::Tcl_GetIntFromObj as *const () as *const c_void;
    s.slots[39] = crate::Tcl_GetLongFromObj as *const () as *const c_void;
    s.slots[40] = crate::Tcl_GetObjType as *const () as *const c_void;
    s.slots[41] = crate::legacy_get_string_from_obj as *const () as *const c_void;
    s.slots[42] = crate::Tcl_InvalidateStringRep as *const () as *const c_void;
    s.slots[43] = crate::Tcl_ListObjAppendList as *const () as *const c_void;
    s.slots[44] = crate::Tcl_ListObjAppendElement as *const () as *const c_void;
    s.slots[45] = crate::legacy_list_obj_get_elements as *const () as *const c_void;
    s.slots[46] = crate::Tcl_ListObjIndex as *const () as *const c_void;
    s.slots[47] = crate::legacy_list_obj_length as *const () as *const c_void;
    s.slots[48] = crate::Tcl_ListObjReplace as *const () as *const c_void;
    s.slots[51] = crate::Tcl_NewDoubleObj as *const () as *const c_void;
    s.slots[53] = crate::Tcl_NewListObj as *const () as *const c_void;
    s.slots[55] = crate::Tcl_NewObj as *const () as *const c_void;
    s.slots[56] = crate::Tcl_NewStringObj as *const () as *const c_void;
    s.slots[60] = crate::Tcl_SetDoubleObj as *const () as *const c_void;
    s.slots[62] = crate::Tcl_SetListObj as *const () as *const c_void;
    s.slots[64] = crate::Tcl_SetObjLength as *const () as *const c_void;
    s.slots[65] = crate::Tcl_SetStringObj as *const () as *const c_void;
    s.slots[94] = crate::Tcl_CreateInterp as *const () as *const c_void;
    s.slots[96] = crate::Tcl_CreateObjCommand as *const () as *const c_void;
    s.slots[103] = crate::Tcl_DeleteCommand as *const () as *const c_void;
    s.slots[110] = crate::Tcl_DeleteInterp as *const () as *const c_void;
    s.slots[166] = crate::Tcl_GetObjResult as *const () as *const c_void;
    s.slots[176] = crate::Tcl_GetVar2 as *const () as *const c_void;
    s.slots[211] = crate::Tcl_RegisterObjType as *const () as *const c_void;
    s.slots[217] = crate::Tcl_ResetResult as *const () as *const c_void;
    s.slots[235] = crate::Tcl_SetObjResult as *const () as *const c_void;
    s.slots[238] = crate::Tcl_SetVar2 as *const () as *const c_void;
    s.slots[291] = crate::Tcl_EvalEx as *const () as *const c_void;
    s.slots[292] = crate::Tcl_EvalObjv as *const () as *const c_void;
    s.slots[293] = crate::Tcl_EvalObjEx as *const () as *const c_void;
    s.slots[306] = crate::Tcl_GetVar2Ex as *const () as *const c_void;
    s.slots[317] = crate::Tcl_SetVar2Ex as *const () as *const c_void;
    s.slots[487] = crate::Tcl_GetWideIntFromObj as *const () as *const c_void;
    s.slots[488] = crate::Tcl_NewWideIntObj as *const () as *const c_void;
    s.slots[641] = crate::Tcl_IncrRefCount as *const () as *const c_void;
    s.slots[642] = crate::Tcl_DecrRefCount as *const () as *const c_void;
    s.slots[643] = crate::Tcl_IsShared as *const () as *const c_void;
    s.slots[651] = crate::Tcl_GetStringFromObj as *const () as *const c_void;
    s.slots[661] = crate::Tcl_ListObjGetElements as *const () as *const c_void;
    s.slots[662] = crate::Tcl_ListObjLength as *const () as *const c_void;
}
