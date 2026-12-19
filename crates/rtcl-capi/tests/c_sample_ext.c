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
    if (strcmp(sub, "api") == 0) {
        int major = 0, minor = 0, patch = 0, rel = 0;
        Tcl_GetVersion(&major, &minor, &patch, &rel);
        if (major != 9 || minor != 1 || patch != 0) {
            Tcl_SetResult(interp, "Tcl_GetVersion mismatch", TCL_STATIC);
            return TCL_ERROR;
        }
        if (Tcl_CommandComplete("set x 1") != 1 ||
            Tcl_CommandComplete("set x {") != 0) {
            Tcl_SetResult(interp, "Tcl_CommandComplete mismatch", TCL_STATIC);
            return TCL_ERROR;
        }
        long lv = 0;
        if (Tcl_ExprLong(interp, "6 * 7", &lv) != TCL_OK || lv != 42) {
            Tcl_SetResult(interp, "Tcl_ExprLong mismatch", TCL_STATIC);
            return TCL_ERROR;
        }
        int bv = 1;
        if (Tcl_ExprBoolean(interp, "1 && 0", &bv) != TCL_OK || bv != 0) {
            Tcl_SetResult(interp, "Tcl_ExprBoolean mismatch", TCL_STATIC);
            return TCL_ERROR;
        }
        Tcl_Obj *uni = Tcl_NewStringObj("\xce\xb1\xce\xb2\xce\xb3", -1);
        if (Tcl_GetCharLength(uni) != 3) {
            Tcl_SetResult(interp, "Tcl_GetCharLength mismatch", TCL_STATIC);
            return TCL_ERROR;
        }
        Tcl_Obj *rng = Tcl_GetRange(uni, 1, 2);
        if (rng == NULL || strcmp(Tcl_GetString(rng), "\xce\xb2\xce\xb3") != 0) {
            Tcl_SetResult(interp, "Tcl_GetRange mismatch", TCL_STATIC);
            return TCL_ERROR;
        }
        Tcl_Obj *dict = Tcl_NewStringObj("a 1 b 2", -1);
        Tcl_Size dsize = 0;
        if (Tcl_DictObjSize(interp, dict, &dsize) != TCL_OK || dsize != 2) {
            Tcl_SetResult(interp, "Tcl_DictObjSize mismatch", TCL_STATIC);
            return TCL_ERROR;
        }
        Tcl_Obj *endm = Tcl_NewStringObj("end-2", -1);
        Tcl_Size idx = 0;
        if (Tcl_GetIntForIndex(interp, endm, 9, &idx) != TCL_OK || idx != 7) {
            Tcl_SetResult(interp, "Tcl_GetIntForIndex mismatch", TCL_STATIC);
            return TCL_ERROR;
        }
        Tcl_Obj *irObj = Tcl_NewObj();
        Tcl_IncrRefCount(irObj);
        if (Tcl_HasStringRep(irObj) != 0) {
            Tcl_SetResult(interp, "Tcl_HasStringRep expected 0", TCL_STATIC);
            return TCL_ERROR;
        }
        Tcl_StoreInternalRep(irObj, &custom_type, NULL);
        if (Tcl_FetchInternalRep(irObj, &custom_type) == NULL) {
            Tcl_SetResult(interp, "Tcl_FetchInternalRep failed", TCL_STATIC);
            return TCL_ERROR;
        }
        (void)Tcl_GetString(irObj);
        if (Tcl_HasStringRep(irObj) != 1) {
            Tcl_SetResult(interp, "Tcl_HasStringRep expected 1", TCL_STATIC);
            return TCL_ERROR;
        }
        Tcl_DecrRefCount(irObj);
        {
            int bi = 1;
            Tcl_Obj *no = Tcl_NewStringObj("no", -1);
            if (Tcl_GetBooleanFromObj(interp, no, &bi) != TCL_OK || bi != 0) {
                Tcl_SetResult(interp, "Tcl_GetBooleanFromObj(int) mismatch", TCL_STATIC);
                return TCL_ERROR;
            }
            bool bb = false;
            Tcl_Obj *yes = Tcl_NewStringObj("yes", -1);
            if (Tcl_GetBooleanFromObj(interp, yes, &bb) != TCL_OK || !bb) {
                Tcl_SetResult(interp, "Tcl_GetBooleanFromObj(bool) mismatch", TCL_STATIC);
                return TCL_ERROR;
            }
            char bc = 0;
            if (Tcl_GetBool(interp, "off", 0, &bc) != TCL_OK || bc != 0) {
                Tcl_SetResult(interp, "Tcl_GetBool mismatch", TCL_STATIC);
                return TCL_ERROR;
            }
        }
        Tcl_AppendStringsToObj(irObj, "x", "y", NULL);
        {
            Tcl_DString ds;
            Tcl_DStringInit(&ds);
            Tcl_DStringAppend(&ds, "ab", -1);
            Tcl_DStringAppendElement(&ds, "c d");
            if (strcmp(Tcl_DStringValue(&ds), "ab {c d}") != 0 ||
                Tcl_DStringLength(&ds) != 8) {
                Tcl_SetResult(interp, "Tcl_DString mismatch", TCL_STATIC);
                return TCL_ERROR;
            }
            Tcl_DStringFree(&ds);
            if (!Tcl_StringMatch("hello world", "h*o w?rld") ||
                Tcl_StringMatch("hello", "x*")) {
                Tcl_SetResult(interp, "Tcl_StringMatch mismatch", TCL_STATIC);
                return TCL_ERROR;
            }
            static const char *const opts[] = {"alpha", "beta", "gamma", NULL};
            int oi = -1;
            Tcl_Obj *look = Tcl_NewStringObj("bet", -1);
            if (Tcl_GetIndexFromObj(interp, look, opts, "option", 0, &oi) != TCL_OK
                    || oi != 1) {
                Tcl_SetResult(interp, "Tcl_GetIndexFromObj mismatch", TCL_STATIC);
                return TCL_ERROR;
            }
            char *merged = Tcl_Merge(3, (const char *const *)opts);
            Tcl_Size argc = 0;
            const char **argv = NULL;
            if (Tcl_SplitList(interp, merged, &argc, &argv) != TCL_OK ||
                    argc != 3 || strcmp(argv[1], "beta") != 0) {
                Tcl_SetResult(interp, "Tcl_SplitList mismatch", TCL_STATIC);
                return TCL_ERROR;
            }
            Tcl_Free(merged);
            Tcl_Free(argv);
        }
        if (Tcl_PkgProvideEx(interp, "sample", "1.0", NULL) != TCL_OK) {
            Tcl_SetResult(interp, "Tcl_PkgProvideEx failed", TCL_STATIC);
            return TCL_ERROR;
        }
        const char *rv = Tcl_PkgRequireEx(interp, "sample", "1.0", 1, NULL);
        if (rv == NULL || strcmp(rv, "1.0") != 0) {
            Tcl_SetResult(interp, "Tcl_PkgRequireEx mismatch", TCL_STATIC);
            return TCL_ERROR;
        }
        Tcl_SetObjResult(interp, Tcl_NewStringObj("api-ok", -1));
        return TCL_OK;
    }
    if (strcmp(sub, "typed") == 0) {
        return sample_typed_cmd(cd, interp, objc, objv);
    }
    Tcl_SetResult(interp, "unknown csample subcommand", TCL_STATIC);
    return TCL_ERROR;
}

static int legacy_sum_cmd(void *clientData, Tcl_Interp *interp, int argc,
        const char *argv[]) {
    (void)clientData;
    if (argc != 3) {
        Tcl_SetResult(interp, "wrong # args: should be \"cstrsum a b\"",
                TCL_STATIC);
        return TCL_ERROR;
    }
    int a = 0, b = 0;
    if (Tcl_GetInt(interp, argv[1], &a) != TCL_OK) {
        return TCL_ERROR;
    }
    if (Tcl_GetInt(interp, argv[2], &b) != TCL_OK) {
        return TCL_ERROR;
    }
    Tcl_SetObjResult(interp, Tcl_NewIntObj(a + b));
    return TCL_OK;
}

int Sample_Init(Tcl_Interp *interp) {
    if (!Tcl_InitStubs(interp, "9.1", 0)) {
        return TCL_ERROR;
    }
    Tcl_RegisterObjType(&custom_type);
    Tcl_CreateObjCommand(interp, "csample", sample_cmd, NULL, NULL);
    Tcl_CreateCommand(interp, "cstrsum", legacy_sum_cmd, NULL, NULL);
    return TCL_OK;
}

int Sample_UpdateCount(void) { return custom_update_count; }
int Sample_FreeCount(void) { return custom_free_count; }
