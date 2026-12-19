#include "tcl.h"
#include <string.h>
#include <stddef.h>

static int custom_update_count = 0;
static int custom_free_count = 0;

static void custom_update(Tcl_Obj *obj) {
    const char *s = "custom-ok";
    char *buf = (char *)Tcl_Alloc(10);
    memcpy(buf, s, 10);
    obj->bytes = buf;
    obj->length = 9;
    custom_update_count++;
}

static void custom_free(Tcl_Obj *obj) {
    (void)obj;
    custom_free_count++;
}

static const Tcl_ObjType custom_type = {
    "rtcl-custom",
    custom_free,
    NULL,
    custom_update,
    NULL,
    0,
    NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL
};

static int sample_typed_cmd(void *cd, Tcl_Interp *interp, int objc,
        Tcl_Obj *const objv[]) {
    (void)cd; (void)objc; (void)objv;
    Tcl_Obj *o = Tcl_NewObj();
    o->typePtr = &custom_type;
    o->internalRep.ptrAndLongRep.value = 0x12345678UL;
    Tcl_SetObjResult(interp, o);
    return TCL_OK;
}

static int sample_cmd(void *cd, Tcl_Interp *interp, int objc,
        Tcl_Obj *const objv[]) {
    (void)cd;
    if (objc < 2) {
        Tcl_SetResult(interp, "wrong # args: should be \"csample sub ?arg ...?\"",
                TCL_STATIC);
        return TCL_ERROR;
    }
    const char *sub = Tcl_GetString(objv[1]);
    if (strcmp(sub, "sum") == 0) {
        if (objc != 4) {
            Tcl_SetResult(interp, "wrong # args: should be \"csample sum a b\"",
                    TCL_STATIC);
            return TCL_ERROR;
        }
        int a = 0, b = 0;
        if (Tcl_GetIntFromObj(interp, objv[2], &a) != TCL_OK ||
            Tcl_GetIntFromObj(interp, objv[3], &b) != TCL_OK) {
            return TCL_ERROR;
        }
        Tcl_SetObjResult(interp, Tcl_NewIntObj(a + b));
        return TCL_OK;
    }
    if (strcmp(sub, "list") == 0) {
        Tcl_Obj *list = Tcl_NewObj();
        Tcl_IncrRefCount(list);
        for (int i = 2; i < objc; i++) {
            Tcl_ListObjAppendElement(interp, list, objv[i]);
        }
        Tcl_SetObjResult(interp, list);
        Tcl_DecrRefCount(list);
        return TCL_OK;
    }
    if (strcmp(sub, "getvar") == 0 && objc == 3) {
        Tcl_Obj *v = Tcl_GetVar2Ex(interp, Tcl_GetString(objv[2]), NULL, 0);
        if (!v) {
            return TCL_ERROR;
        }
        Tcl_SetObjResult(interp, v);
        return TCL_OK;
    }
    if (strcmp(sub, "setvar") == 0 && objc == 4) {
        Tcl_SetVar2(interp, Tcl_GetString(objv[2]), NULL,
                Tcl_GetString(objv[3]), 0);
        return TCL_OK;
    }
    if (strcmp(sub, "typed") == 0) {
        return sample_typed_cmd(cd, interp, objc, objv);
    }
    Tcl_SetResult(interp, "unknown csample subcommand", TCL_STATIC);
    return TCL_ERROR;
}

int Sample_Init(Tcl_Interp *interp) {
    Tcl_RegisterObjType(&custom_type);
    Tcl_CreateObjCommand(interp, "csample", sample_cmd, NULL, NULL);
    return TCL_OK;
}

int Sample_UpdateCount(void) { return custom_update_count; }
int Sample_FreeCount(void) { return custom_free_count; }
