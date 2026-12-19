#include "tcl.h"
#include <string.h>
#include <stddef.h>

static void set_res(Tcl_Interp *interp, const char *s) {
    Tcl_SetObjResult(interp, Tcl_NewStringObj(s, -1));
}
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
        set_res(interp, "wrong # args: should be \"csample sub ?arg ...?\"");
        return TCL_ERROR;
    }
    const char *sub = Tcl_GetStringFromObj(objv[1], NULL);
    if (strcmp(sub, "sum") == 0) {
        if (objc != 4) {
            set_res(interp, "wrong # args: should be \"csample sum a b\"");
            return TCL_ERROR;
        }
        int a = 0, b = 0;
        if (Tcl_GetIntFromObj(interp, objv[2], &a) != TCL_OK ||
            Tcl_GetIntFromObj(interp, objv[3], &b) != TCL_OK) {
            return TCL_ERROR;
        }
        Tcl_SetObjResult(interp, Tcl_NewWideIntObj(a + b));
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
        Tcl_Obj *v = Tcl_GetVar2Ex(interp, Tcl_GetStringFromObj(objv[2], NULL), NULL, 0);
        if (!v) {
            return TCL_ERROR;
        }
        Tcl_SetObjResult(interp, v);
        return TCL_OK;
    }
    if (strcmp(sub, "setvar") == 0 && objc == 4) {
        Tcl_SetVar2(interp, Tcl_GetStringFromObj(objv[2], NULL), NULL,
                Tcl_GetStringFromObj(objv[3], NULL), 0);
        return TCL_OK;
    }
    if (strcmp(sub, "api") == 0) {
        int major = 0, minor = 0, patch = 0, rel = 0;
        Tcl_GetVersion(&major, &minor, &patch, &rel);
        if (major != 9 || minor != 1 || patch != 0) {
            set_res(interp, "Tcl_GetVersion mismatch");
            return TCL_ERROR;
        }
        if (Tcl_CommandComplete("set x 1") != 1 ||
            Tcl_CommandComplete("set x {") != 0) {
            set_res(interp, "Tcl_CommandComplete mismatch");
            return TCL_ERROR;
        }
        long lv = 0;
        if (Tcl_ExprLong(interp, "6 * 7", &lv) != TCL_OK || lv != 42) {
            set_res(interp, "Tcl_ExprLong mismatch");
            return TCL_ERROR;
        }
        int bv = 1;
        if (Tcl_ExprBoolean(interp, "1 && 0", &bv) != TCL_OK || bv != 0) {
            set_res(interp, "Tcl_ExprBoolean mismatch");
            return TCL_ERROR;
        }
        Tcl_Obj *uni = Tcl_NewStringObj("\xce\xb1\xce\xb2\xce\xb3", -1);
        if (Tcl_GetCharLength(uni) != 3) {
            set_res(interp, "Tcl_GetCharLength mismatch");
            return TCL_ERROR;
        }
        Tcl_Obj *rng = Tcl_GetRange(uni, 1, 2);
        if (rng == NULL || strcmp(Tcl_GetStringFromObj(rng, NULL), "\xce\xb2\xce\xb3") != 0) {
            set_res(interp, "Tcl_GetRange mismatch");
            return TCL_ERROR;
        }
        Tcl_Obj *dict = Tcl_NewStringObj("a 1 b 2", -1);
        Tcl_Size dsize = 0;
        if (Tcl_DictObjSize(interp, dict, &dsize) != TCL_OK || dsize != 2) {
            set_res(interp, "Tcl_DictObjSize mismatch");
            return TCL_ERROR;
        }
        Tcl_Obj *endm = Tcl_NewStringObj("end-2", -1);
        Tcl_Size idx = 0;
        if (Tcl_GetIntForIndex(interp, endm, 9, &idx) != TCL_OK || idx != 7) {
            set_res(interp, "Tcl_GetIntForIndex mismatch");
            return TCL_ERROR;
        }
        Tcl_Obj *irObj = Tcl_NewObj();
        Tcl_IncrRefCount(irObj);
        if (Tcl_HasStringRep(irObj) != 0) {
            set_res(interp, "Tcl_HasStringRep expected 0");
            return TCL_ERROR;
        }
        Tcl_StoreInternalRep(irObj, &custom_type, NULL);
        if (Tcl_FetchInternalRep(irObj, &custom_type) == NULL) {
            set_res(interp, "Tcl_FetchInternalRep failed");
            return TCL_ERROR;
        }
        (void)Tcl_GetStringFromObj(irObj, NULL);
        if (Tcl_HasStringRep(irObj) != 1) {
            set_res(interp, "Tcl_HasStringRep expected 1");
            return TCL_ERROR;
        }
        Tcl_DecrRefCount(irObj);
        {
            int bi = 1;
            Tcl_Obj *no = Tcl_NewStringObj("no", -1);
            if (Tcl_GetBoolFromObj(interp, no, 4, (char *)&bi) != TCL_OK || bi != 0) {
                set_res(interp, "Tcl_GetBoolFromObj(int) mismatch");
                return TCL_ERROR;
            }
            bool bb = false;
            Tcl_Obj *yes = Tcl_NewStringObj("yes", -1);
            if (Tcl_GetBoolFromObj(interp, yes, 0, (char *)&bb) != TCL_OK || !bb) {
                set_res(interp, "Tcl_GetBoolFromObj(bool) mismatch");
                return TCL_ERROR;
            }
            char bc = 0;
            if (Tcl_GetBool(interp, "off", 0, &bc) != TCL_OK || bc != 0) {
                set_res(interp, "Tcl_GetBool mismatch");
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
                set_res(interp, "Tcl_DString mismatch");
                return TCL_ERROR;
            }
            Tcl_DStringFree(&ds);
            if (!Tcl_StringMatch("hello world", "h*o w?rld") ||
                Tcl_StringMatch("hello", "x*")) {
                set_res(interp, "Tcl_StringMatch mismatch");
                return TCL_ERROR;
            }
            static const char *const opts[] = {"alpha", "beta", "gamma", NULL};
            int oi = -1;
            Tcl_Obj *look = Tcl_NewStringObj("bet", -1);
            if (Tcl_GetIndexFromObj(interp, look, opts, "option", 0, &oi) != TCL_OK
                    || oi != 1) {
                set_res(interp, "Tcl_GetIndexFromObj mismatch");
                return TCL_ERROR;
            }
            char *merged = Tcl_Merge(3, (const char *const *)opts);
            Tcl_Size argc = 0;
            const char **argv = NULL;
            if (Tcl_SplitList(interp, merged, &argc, &argv) != TCL_OK ||
                    argc != 3 || strcmp(argv[1], "beta") != 0) {
                set_res(interp, "Tcl_SplitList mismatch");
                return TCL_ERROR;
            }
            Tcl_Free(merged);
            Tcl_Free(argv);
        }
        {
            if (TclpIsAtty(-1)) {
                set_res(interp, "TclpIsAtty mismatch");
                return TCL_ERROR;
            }
            if (TclpGetPid((Tcl_Pid)(intptr_t)4321) != 4321) {
                set_res(interp, "TclpGetPid mismatch");
                return TCL_ERROR;
            }
            char slashbuf[] = "a\\b\\c";
            if (TclWinNoBackslash(slashbuf) != slashbuf ||
                    strcmp(slashbuf, "a/b/c") != 0) {
                set_res(interp, "TclWinNoBackslash mismatch");
                return TCL_ERROR;
            }
            TclFile tf = TclpCreateTempFile("temp");
            if (tf == NULL || TclpCloseFile(tf) != 0) {
                set_res(interp, "TclpCreateTempFile/CloseFile mismatch");
                return TCL_ERROR;
            }
            TclFile nf = TclpOpenFile("/dev/null", 0);
            if (nf == NULL || TclpCloseFile(nf) != 0) {
                set_res(interp, "TclpOpenFile mismatch");
                return TCL_ERROR;
            }
            TclFile rp = NULL, wp = NULL;
            if (!TclpCreatePipe(&rp, &wp) ||
                    TclpCloseFile(rp) != 0 || TclpCloseFile(wp) != 0) {
                set_res(interp, "TclpCreatePipe mismatch");
                return TCL_ERROR;
            }
#if defined(__x86_64__) || defined(__i386__)
            int regs[4] = {0, 0, 0, 0};
            if (TclWinCPUID(0, regs) != TCL_OK) {
                set_res(interp, "TclWinCPUID mismatch");
                return TCL_ERROR;
            }
#endif
        }
        {
            Tcl_Time tmv;
            Tcl_GetTime(&tmv);
            Tcl_SleepMicroSeconds(100);
            if (tmv.sec <= 0 || Tcl_GetMonotonicTime() < 0) {
                set_res(interp, "Tcl_GetTime/Tcl_GetMonotonicTime mismatch");
                return TCL_ERROR;
            }
            char ubuf[] = "aBc";
            if (Tcl_UtfToUpper(ubuf) != 3 || strcmp(ubuf, "ABC") != 0) {
                set_res(interp, "Tcl_UtfToUpper mismatch");
                return TCL_ERROR;
            }
            char lbuf[] = "aBc";
            if (Tcl_UtfToLower(lbuf) != 3 || strcmp(lbuf, "abc") != 0) {
                set_res(interp, "Tcl_UtfToLower mismatch");
                return TCL_ERROR;
            }
            if (!Tcl_UniCharIsDigit('5') || Tcl_UniCharIsAlpha('5') ||
                    Tcl_UniCharToLower('A') != 'a' ||
                    Tcl_UniCharToUpper('a') != 'A') {
                set_res(interp, "Tcl_UniChar* mismatch");
                return TCL_ERROR;
            }
            Tcl_Obj *ba = Tcl_NewByteArrayObj((const unsigned char *)"xy", 2);
            Tcl_Size bn = 0;
            unsigned char *bp = Tcl_GetBytesFromObj(interp, ba, &bn);
            if (bp == NULL || bn != 2 || bp[0] != 'x' || bp[1] != 'y') {
                set_res(interp, "byte array API mismatch");
                return TCL_ERROR;
            }
            if (Tcl_GetHostName() == NULL || Tcl_GetHostName()[0] == 0) {
                set_res(interp, "Tcl_GetHostName mismatch");
                return TCL_ERROR;
            }
            Tcl_DString cds;
            Tcl_DStringInit(&cds);
            char *cwd = Tcl_GetCwd(interp, &cds);
            if (cwd == NULL || cwd[0] != '/') {
                set_res(interp, "Tcl_GetCwd mismatch");
                return TCL_ERROR;
            }
            Tcl_DStringFree(&cds);
        }
        {
            Tcl_HashTable ht;
            Tcl_InitHashTable(&ht, TCL_STRING_KEYS);
            int isnew = -1;
            Tcl_HashEntry *he = Tcl_CreateHashEntry(&ht, "alpha", &isnew);
            if (he == NULL || isnew != 1) {
                set_res(interp, "Tcl_CreateHashEntry new mismatch");
                return TCL_ERROR;
            }
            Tcl_SetHashValue(he, (void *)(intptr_t)77);
            Tcl_HashEntry *he2 = Tcl_FindHashEntry(&ht, "alpha");
            if (he2 != he || Tcl_GetHashValue(he2) != (void *)(intptr_t)77 ||
                    strcmp(Tcl_GetHashKey(&ht, he2), "alpha") != 0) {
                set_res(interp, "Tcl_FindHashEntry mismatch");
                return TCL_ERROR;
            }
            Tcl_HashEntry *he3 = Tcl_CreateHashEntry(&ht, "alpha", &isnew);
            if (he3 != he || isnew != 0) {
                set_res(interp, "Tcl_CreateHashEntry existing mismatch");
                return TCL_ERROR;
            }
            Tcl_HashSearch hs;
            int hcount = 0;
            for (Tcl_HashEntry *e = Tcl_FirstHashEntry(&ht, &hs); e != NULL;
                    e = Tcl_NextHashEntry(&hs)) {
                hcount++;
            }
            if (hcount != 1) {
                set_res(interp, "hash iteration mismatch");
                return TCL_ERROR;
            }
            char *stats = Tcl_HashStats(&ht);
            if (stats == NULL || strstr(stats, "1 entries") == NULL) {
                set_res(interp, "Tcl_HashStats mismatch");
                return TCL_ERROR;
            }
            Tcl_Free(stats);
            Tcl_DeleteHashEntry(he);
            if (Tcl_FindHashEntry(&ht, "alpha") != NULL ||
                    ht.numEntries != 0) {
                set_res(interp, "Tcl_DeleteHashEntry mismatch");
                return TCL_ERROR;
            }
            Tcl_DeleteHashTable(&ht);

            Tcl_HashTable hw;
            Tcl_InitHashTable(&hw, TCL_ONE_WORD_KEYS);
            int isnew2 = 0;
            void *wk = (void *)(intptr_t)0x1234;
            Tcl_HashEntry *we = Tcl_CreateHashEntry(&hw, wk, &isnew2);
            if (we == NULL || !isnew2 || Tcl_FindHashEntry(&hw, wk) != we ||
                    Tcl_GetHashKey(&hw, we) != wk) {
                set_res(interp, "one-word hash table mismatch");
                return TCL_ERROR;
            }
            Tcl_DeleteHashTable(&hw);
        }
        {
            char ibuf[32];
            if (TclFormatInt(ibuf, -1234567890LL) != 11 ||
                    strcmp(ibuf, "-1234567890") != 0) {
                set_res(interp, "TclFormatInt mismatch");
                return TCL_ERROR;
            }
            const char *ext = TclGetExtension("/tmp/foo.tar.gz");
            if (ext == NULL || strcmp(ext, ".gz") != 0 ||
                    TclGetExtension("/tmp/foo") != NULL) {
                set_res(interp, "TclGetExtension mismatch");
                return TCL_ERROR;
            }
            if (TclInExit() || TclMSB(1) != 0 || TclMSB(8) != 3 ||
                    TclMSB(1ULL << 63) != 63) {
                set_res(interp, "TclMSB/TclInExit mismatch");
                return TCL_ERROR;
            }
            TclPlatformType *pt = TclGetPlatform();
#if defined(_WIN32)
            if (pt == NULL || *pt != TCL_PLATFORM_WINDOWS) {
#else
            if (pt == NULL || *pt != TCL_PLATFORM_UNIX) {
#endif
                set_res(interp, "TclGetPlatform mismatch");
                return TCL_ERROR;
            }
            if (TclpUtfNcmp2("abc", "abc", 3) != 0 ||
                    TclpUtfNcmp2("a", "b", 1) >= 0) {
                set_res(interp, "TclpUtfNcmp2 mismatch");
                return TCL_ERROR;
            }
            Tcl_UniChar us[3] = {'a', 'b', 'c'};
            Tcl_UniChar up[3] = {'a', '*', 'c'};
            if (!TclUniCharMatch(us, 3, up, 3, 0) ||
                    TclUniCharMatch(us, 3, up, 3, 0) == false) {
                set_res(interp, "TclUniCharMatch mismatch");
                return TCL_ERROR;
            }
        }
        if (Tcl_PkgProvideEx(interp, "sample", "1.0", NULL) != TCL_OK) {
            set_res(interp, "Tcl_PkgProvideEx failed");
            return TCL_ERROR;
        }
        const char *rv = Tcl_PkgRequireEx(interp, "sample", "1.0", 1, NULL);
        if (rv == NULL || strcmp(rv, "1.0") != 0) {
            set_res(interp, "Tcl_PkgRequireEx mismatch");
            return TCL_ERROR;
        }
        Tcl_SetObjResult(interp, Tcl_NewStringObj("api-ok", -1));
        return TCL_OK;
    }
    if (strcmp(sub, "typed") == 0) {
        return sample_typed_cmd(cd, interp, objc, objv);
    }
    set_res(interp, "unknown csample subcommand");
    return TCL_ERROR;
}

static int legacy_sum_cmd(void *clientData, Tcl_Interp *interp, int argc,
        const char *argv[]) {
    (void)clientData;
    if (argc != 3) {
        set_res(interp, "wrong # args: should be \"cstrsum a b\"");
        return TCL_ERROR;
    }
    int a = 0, b = 0;
    if (Tcl_GetInt(interp, argv[1], &a) != TCL_OK) {
        return TCL_ERROR;
    }
    if (Tcl_GetInt(interp, argv[2], &b) != TCL_OK) {
        return TCL_ERROR;
    }
    Tcl_SetObjResult(interp, Tcl_NewWideIntObj(a + b));
    return TCL_OK;
}

int Sample_Init(Tcl_Interp *interp) {
    if (!Tcl_InitStubs(interp, "9.1", 0)) {
        return TCL_ERROR;
    }
    if (!tclStubsPtr || !tclStubsPtr->hooks ||
        !tclStubsPtr->hooks->tclPlatStubs ||
        !tclStubsPtr->hooks->tclIntStubs ||
        tclStubsPtr->hooks->tclPlatStubs != tclPlatStubsPtr ||
        tclStubsPtr->hooks->tclIntStubs != tclIntStubsPtr ||
        !tclStubsPtr->hooks->tclIntPlatStubs ||
        tclStubsPtr->hooks->tclIntPlatStubs != tclIntPlatStubsPtr ||
        !tclPlatStubsPtr || !tclIntStubsPtr || !tclIntPlatStubsPtr ||
        tclPlatStubsPtr->magic != TCL_STUB_MAGIC ||
        tclIntStubsPtr->magic != TCL_STUB_MAGIC ||
        tclIntPlatStubsPtr->magic != TCL_STUB_MAGIC) {
        set_res(interp, "stub hooks mismatch");
        return TCL_ERROR;
    }
    Tcl_RegisterObjType(&custom_type);
    Tcl_CreateObjCommand(interp, "csample", sample_cmd, NULL, NULL);
    Tcl_CreateCommand(interp, "cstrsum", legacy_sum_cmd, NULL, NULL);
    return TCL_OK;
}

int Sample_UpdateCount(void) { return custom_update_count; }
int Sample_FreeCount(void) { return custom_free_count; }
