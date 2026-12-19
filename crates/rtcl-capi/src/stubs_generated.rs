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
    s.slots[0] = crate::Tcl_PkgProvideEx as *const () as *const c_void;
    s.slots[1] = crate::Tcl_PkgRequireEx as *const () as *const c_void;
    s.slots[272] = crate::Tcl_PkgPresentEx as *const () as *const c_void;
    s.slots[82] = crate::Tcl_CommandComplete as *const () as *const c_void;
    s.slots[130] = crate::Tcl_EvalFile as *const () as *const c_void;
    s.slots[467] = crate::Tcl_FSEvalFile as *const () as *const c_void;
    s.slots[135] = crate::Tcl_ExprBoolean as *const () as *const c_void;
    s.slots[136] = crate::Tcl_ExprBooleanObj as *const () as *const c_void;
    s.slots[137] = crate::Tcl_ExprDouble as *const () as *const c_void;
    s.slots[138] = crate::Tcl_ExprDoubleObj as *const () as *const c_void;
    s.slots[139] = crate::Tcl_ExprLong as *const () as *const c_void;
    s.slots[140] = crate::Tcl_ExprLongObj as *const () as *const c_void;
    s.slots[141] = crate::Tcl_ExprObj as *const () as *const c_void;
    s.slots[142] = crate::Tcl_ExprString as *const () as *const c_void;
    s.slots[279] = crate::Tcl_GetVersion as *const () as *const c_void;
    s.slots[645] = crate::Tcl_GetIntForIndex as *const () as *const c_void;
    s.slots[663] = crate::Tcl_DictObjSize as *const () as *const c_void;
    s.slots[670] = crate::Tcl_GetCharLength as *const () as *const c_void;
    s.slots[672] = crate::Tcl_GetRange as *const () as *const c_void;
    s.slots[638] = crate::Tcl_FetchInternalRep as *const () as *const c_void;
    s.slots[639] = crate::Tcl_StoreInternalRep as *const () as *const c_void;
    s.slots[640] = crate::Tcl_HasStringRep as *const () as *const c_void;
    s.slots[15] = crate::Tcl_AppendStringsToObj as *const () as *const c_void;
    s.slots[70] = crate::Tcl_AppendResult as *const () as *const c_void;
    s.slots[91] = crate::Tcl_CreateCommand as *const () as *const c_void;
    s.slots[195] = crate::Tcl_ObjGetVar2 as *const () as *const c_void;
    s.slots[196] = crate::Tcl_ObjSetVar2 as *const () as *const c_void;
    s.slots[254] = crate::Tcl_UnsetVar2 as *const () as *const c_void;
    s.slots[286] = crate::Tcl_AppendObjToObj as *const () as *const c_void;
    s.slots[486] = crate::Tcl_DbNewWideIntObj as *const () as *const c_void;
    s.slots[489] = crate::Tcl_SetWideIntObj as *const () as *const c_void;
    s.slots[494] = crate::Tcl_DictObjPut as *const () as *const c_void;
    s.slots[495] = crate::Tcl_DictObjGet as *const () as *const c_void;
    s.slots[496] = crate::Tcl_DictObjRemove as *const () as *const c_void;
    s.slots[674] = crate::Tcl_GetBool as *const () as *const c_void;
    s.slots[675] = crate::Tcl_GetBoolFromObj as *const () as *const c_void;
    s.slots[117] = crate::Tcl_DStringAppend as *const () as *const c_void;
    s.slots[118] = crate::Tcl_DStringAppendElement as *const () as *const c_void;
    s.slots[120] = crate::Tcl_DStringFree as *const () as *const c_void;
    s.slots[121] = crate::Tcl_DStringGetResult as *const () as *const c_void;
    s.slots[122] = crate::Tcl_DStringInit as *const () as *const c_void;
    s.slots[123] = crate::Tcl_DStringResult as *const () as *const c_void;
    s.slots[124] = crate::Tcl_DStringSetLength as *const () as *const c_void;
    s.slots[192] = crate::Tcl_Merge as *const () as *const c_void;
    s.slots[304] = crate::Tcl_GetIndexFromObjStruct as *const () as *const c_void;
    s.slots[324] = crate::Tcl_UniCharToUtf as *const () as *const c_void;
    s.slots[371] = crate::Tcl_StringCaseMatch as *const () as *const c_void;
    s.slots[503] = crate::Tcl_NewDictObj as *const () as *const c_void;
    s.slots[646] = crate::Tcl_UtfToUniChar as *const () as *const c_void;
    s.slots[650] = crate::Tcl_GetBytesFromObj as *const () as *const c_void;
    s.slots[664] = crate::Tcl_SplitList as *const () as *const c_void;
    s.slots[669] = crate::Tcl_NumUtfChars as *const () as *const c_void;
    s.slots[671] = crate::Tcl_UtfAtIndex as *const () as *const c_void;
    s.slots[673] = crate::Tcl_GetUniChar as *const () as *const c_void;
    s.slots[690] = crate::Tcl_IsEmpty as *const () as *const c_void;
}
