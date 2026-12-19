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

typedef struct {
    int id;
    const char *name;
} SampleHashKey;

static int sample_hash_hash_calls = 0;
static int sample_hash_cmp_calls = 0;
static int sample_hash_alloc_calls = 0;
static int sample_hash_free_calls = 0;

static size_t sample_hash_fn(Tcl_HashTable *tablePtr, void *keyPtr) {
    (void)tablePtr;
    const SampleHashKey *k = (const SampleHashKey *)keyPtr;
    sample_hash_hash_calls++;
    return (size_t)(unsigned)k->id * 2654435761u;
}

static int sample_cmp_fn(void *keyPtr, Tcl_HashEntry *hPtr) {
    const SampleHashKey *a = (const SampleHashKey *)keyPtr;
    const SampleHashKey *b =
        (const SampleHashKey *)(const void *)hPtr->key.string;
    sample_hash_cmp_calls++;
    return a != NULL && b != NULL && a->id == b->id;
}

static Tcl_HashEntry *sample_alloc_fn(Tcl_HashTable *tablePtr, void *keyPtr) {
    sample_hash_alloc_calls++;
    Tcl_HashEntry *h = (Tcl_HashEntry *)Tcl_Alloc(
            sizeof(Tcl_HashEntry) + sizeof(SampleHashKey));
    h->nextPtr = NULL;
    h->tablePtr = tablePtr;
    h->hash = 0;
    h->clientData = NULL;
    memcpy(h->key.string, keyPtr, sizeof(SampleHashKey));
    return h;
}

static void sample_free_fn(Tcl_HashEntry *hPtr) {
    sample_hash_free_calls++;
    Tcl_Free((char *)hPtr);
}

static const Tcl_HashKeyType sample_hash_key_type = {
    TCL_HASH_KEY_TYPE_VERSION, 0,
    sample_hash_fn, sample_cmp_fn, sample_alloc_fn, sample_free_fn
};

static int tmp_delete_calls = 0;
static void *tmp_last_delete = NULL;

static void tmp_delete_proc(void *data) {
    tmp_delete_calls++;
    tmp_last_delete = data;
}

static int tmp_cmd(void *clientData, Tcl_Interp *interp, int objc,
        Tcl_Obj *const objv[]) {
    (void)clientData;
    (void)objc;
    (void)objv;
    Tcl_SetObjResult(interp, Tcl_NewStringObj("tmp", -1));
    return TCL_OK;
}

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
            Tcl_HashTable hm;
            Tcl_InitHashTable(&hm, 2);
            int isnew = -1;
            int k1[2] = {4, 5}, k2[2] = {4, 5}, k3[2] = {4, 6};
            Tcl_HashEntry *me = Tcl_CreateHashEntry(&hm, k1, &isnew);
            if (me == NULL || !isnew) {
                set_res(interp, "multi-int hash create mismatch");
                return TCL_ERROR;
            }
            int *stored = (int *)Tcl_GetHashKey(&hm, me);
            if (stored == NULL || stored[0] != 4 || stored[1] != 5) {
                set_res(interp, "multi-int hash key mismatch");
                return TCL_ERROR;
            }
            if (Tcl_CreateHashEntry(&hm, k2, &isnew) != me || isnew != 0) {
                set_res(interp, "multi-int hash lookup mismatch");
                return TCL_ERROR;
            }
            Tcl_HashEntry *me3 = Tcl_CreateHashEntry(&hm, k3, &isnew);
            if (me3 == NULL || me3 == me || !isnew || hm.numEntries != 2) {
                set_res(interp, "multi-int hash distinct mismatch");
                return TCL_ERROR;
            }
            Tcl_DeleteHashEntry(me);
            if (Tcl_FindHashEntry(&hm, k2) != NULL ||
                    Tcl_FindHashEntry(&hm, k3) != me3 || hm.numEntries != 1) {
                set_res(interp, "multi-int hash delete mismatch");
                return TCL_ERROR;
            }
            Tcl_DeleteHashTable(&hm);
        }
        {
            Tcl_HashTable hc;
            Tcl_InitCustomHashTable(&hc, TCL_CUSTOM_TYPE_KEYS,
                    &sample_hash_key_type);
            int alloc0 = sample_hash_alloc_calls;
            int free0 = sample_hash_free_calls;
            int hash0 = sample_hash_hash_calls;
            int cmp0 = sample_hash_cmp_calls;
            SampleHashKey ka = {42, "a"};
            SampleHashKey kb = {42, "b"};
            SampleHashKey kc = {43, "c"};
            int isnew = -1;
            Tcl_HashEntry *e1 = Tcl_CreateHashEntry(&hc, &ka, &isnew);
            SampleHashKey *stored =
                (SampleHashKey *)Tcl_GetHashKey(&hc, e1);
            if (e1 == NULL || !isnew ||
                    sample_hash_alloc_calls != alloc0 + 1 ||
                    stored == NULL || stored->id != 42 ||
                    strcmp(stored->name, "a") != 0) {
                set_res(interp, "custom hash create mismatch");
                return TCL_ERROR;
            }
            Tcl_SetHashValue(e1, (void *)(intptr_t)111);
            Tcl_HashEntry *e1b = Tcl_CreateHashEntry(&hc, &kb, &isnew);
            if (e1b != e1 || isnew != 0 ||
                    sample_hash_alloc_calls != alloc0 + 1 ||
                    Tcl_GetHashValue(e1b) != (void *)(intptr_t)111 ||
                    Tcl_FindHashEntry(&hc, &kb) != e1) {
                set_res(interp, "custom hash compare mismatch");
                return TCL_ERROR;
            }
            Tcl_HashEntry *e2 = Tcl_CreateHashEntry(&hc, &kc, &isnew);
            if (e2 == NULL || e2 == e1 || !isnew ||
                    sample_hash_alloc_calls != alloc0 + 2) {
                set_res(interp, "custom hash distinct mismatch");
                return TCL_ERROR;
            }
            Tcl_DeleteHashEntry(e2);
            if (sample_hash_free_calls != free0 + 1 ||
                    Tcl_FindHashEntry(&hc, &kc) != NULL ||
                    hc.numEntries != 1) {
                set_res(interp, "custom hash entry free mismatch");
                return TCL_ERROR;
            }
            Tcl_DeleteHashTable(&hc);
            if (sample_hash_free_calls != free0 + 2 || hc.numEntries != 0 ||
                    sample_hash_hash_calls == hash0 ||
                    sample_hash_cmp_calls == cmp0) {
                set_res(interp, "custom hash table free/callback mismatch");
                return TCL_ERROR;
            }
        }
        {
            Tcl_HashTable ht;
            Tcl_InitHashTable(&ht, TCL_STRING_KEYS);
            static const char *hkeys[] = {
                "h0", "h1", "h2", "h3", "h4", "h5",
                "h6", "h7", "h8", "h9", "h10", "h11"
            };
            for (int i = 0; i < 12; i++) {
                int isnew = -1;
                Tcl_HashEntry *e = Tcl_CreateHashEntry(&ht, hkeys[i], &isnew);
                if (e == NULL || !isnew ||
                        Tcl_FindHashEntry(&ht, hkeys[i]) != e) {
                    set_res(interp, "hash insert/find mismatch");
                    return TCL_ERROR;
                }
                Tcl_SetHashValue(e, (void *)(intptr_t)(i + 1));
            }
            char *stats = Tcl_HashStats(&ht);
            if (stats == NULL || strstr(stats, "12 entries") == NULL) {
                set_res(interp, "hash stats 12 mismatch");
                if (stats) Tcl_Free(stats);
                return TCL_ERROR;
            }
            Tcl_Free(stats);
            Tcl_HashSearch hs;
            int hseen = 0;
            for (Tcl_HashEntry *e = Tcl_FirstHashEntry(&ht, &hs);
                    e != NULL; ) {
                intptr_t v = (intptr_t)Tcl_GetHashValue(e);
                if (v < 1 || v > 12) {
                    set_res(interp, "hash iteration value mismatch");
                    return TCL_ERROR;
                }
                hseen++;
                Tcl_DeleteHashEntry(e);
                if (ht.numEntries != 12 - hseen) {
                    set_res(interp, "hash delete-during-iteration count");
                    return TCL_ERROR;
                }
                e = Tcl_NextHashEntry(&hs);
            }
            if (hseen != 12 || ht.numEntries != 0) {
                set_res(interp, "hash delete-during-iteration mismatch");
                return TCL_ERROR;
            }
            int isnew = 0;
            Tcl_HashEntry *re = Tcl_CreateHashEntry(&ht, "h5", &isnew);
            if (re == NULL || !isnew || Tcl_GetHashValue(re) != NULL ||
                    strcmp(Tcl_GetHashKey(&ht, re), "h5") != 0) {
                set_res(interp, "hash reinsert mismatch");
                return TCL_ERROR;
            }
            Tcl_HashEntry *dbe = Tcl_DbCreateHashEntry(&ht, "h5", &isnew,
                    "sample.c", 10);
            if (dbe != re || isnew != 0) {
                set_res(interp, "Tcl_DbCreateHashEntry mismatch");
                return TCL_ERROR;
            }
            Tcl_HashEntry *at1 = Tcl_AttemptCreateHashEntry(&ht, "h5",
                    &isnew);
            if (at1 != re || isnew != 0) {
                set_res(interp, "Tcl_AttemptCreateHashEntry existing");
                return TCL_ERROR;
            }
            Tcl_HashEntry *at2 = Tcl_AttemptCreateHashEntry(&ht, "h6",
                    &isnew);
            if (at2 == NULL || at2 == re || !isnew ||
                    strcmp(Tcl_GetHashKey(&ht, at2), "h6") != 0 ||
                    ht.numEntries != 2) {
                set_res(interp, "Tcl_AttemptCreateHashEntry new");
                return TCL_ERROR;
            }
            Tcl_DeleteHashTable(&ht);
        }
        {
            Tcl_HashTable ho;
            Tcl_InitObjHashTable(&ho);
            Tcl_Obj *o1 = Tcl_NewStringObj("shared", -1);
            Tcl_Obj *o2 = Tcl_NewStringObj("shared", -1);
            Tcl_IncrRefCount(o1);
            Tcl_IncrRefCount(o2);
            int isnew = -1;
            Tcl_HashEntry *oe = Tcl_CreateHashEntry(&ho, o1, &isnew);
            if (oe == NULL || !isnew || o1->refCount != 2 ||
                    Tcl_GetHashKey(&ho, oe) != o1) {
                set_res(interp, "obj hash create/refcount mismatch");
                return TCL_ERROR;
            }
            Tcl_SetHashValue(oe, (void *)(intptr_t)31);
            Tcl_HashEntry *oe2 = Tcl_CreateHashEntry(&ho, o2, &isnew);
            if (oe2 != oe || isnew != 0 || o2->refCount != 1 ||
                    Tcl_GetHashValue(oe) != (void *)(intptr_t)31) {
                set_res(interp, "obj hash equal-key mismatch");
                return TCL_ERROR;
            }
            Tcl_DeleteHashTable(&ho);
            if (o1->refCount != 1 || o2->refCount != 1) {
                set_res(interp, "obj hash table refcount release mismatch");
                return TCL_ERROR;
            }
            Tcl_InitObjHashTable(&ho);
            Tcl_Obj *o3 = Tcl_NewStringObj("solo", -1);
            Tcl_IncrRefCount(o3);
            Tcl_HashEntry *oe3 = Tcl_CreateHashEntry(&ho, o3, &isnew);
            if (oe3 == NULL || !isnew || o3->refCount != 2) {
                set_res(interp, "obj hash reinit mismatch");
                return TCL_ERROR;
            }
            Tcl_DeleteHashEntry(oe3);
            if (o3->refCount != 1 || ho.numEntries != 0) {
                set_res(interp, "obj hash entry delete refcount mismatch");
                return TCL_ERROR;
            }
            Tcl_DeleteHashTable(&ho);
            if (o3->refCount != 1) {
                set_res(interp, "obj hash delete refcount mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(o3);
            Tcl_DecrRefCount(o2);
            Tcl_DecrRefCount(o1);
        }
        {
            Tcl_Obj *d = Tcl_NewDictObj();
            Tcl_IncrRefCount(d);
            Tcl_Obj *k1 = Tcl_NewStringObj("alpha", -1);
            Tcl_Obj *v1 = Tcl_NewStringObj("1", -1);
            Tcl_Obj *k2 = Tcl_NewStringObj("beta", -1);
            Tcl_Obj *v2 = Tcl_NewStringObj("two words", -1);
            Tcl_Obj *k3 = Tcl_NewStringObj("gamma", -1);
            Tcl_Obj *v3 = Tcl_NewStringObj("", -1);
            Tcl_IncrRefCount(k1); Tcl_IncrRefCount(v1);
            Tcl_IncrRefCount(k2); Tcl_IncrRefCount(v2);
            Tcl_IncrRefCount(k3); Tcl_IncrRefCount(v3);
            if (Tcl_DictObjPut(interp, d, k1, v1) != TCL_OK ||
                    Tcl_DictObjPut(interp, d, k2, v2) != TCL_OK ||
                    Tcl_DictObjPut(interp, d, k3, v3) != TCL_OK) {
                set_res(interp, "dict put mismatch");
                return TCL_ERROR;
            }
            Tcl_DictSearch s;
            Tcl_Obj *key = NULL;
            Tcl_Obj *value = NULL;
            int done = 0;
            if (Tcl_DictObjFirst(interp, d, &s, &key, &value, &done) != TCL_OK ||
                    done || key == NULL || value == NULL) {
                set_res(interp, "Tcl_DictObjFirst mismatch");
                return TCL_ERROR;
            }
            int nseen = 0;
            while (!done) {
                Tcl_Size klen = 0, vlen = 0;
                const char *ks = Tcl_GetStringFromObj(key, &klen);
                const char *vs = Tcl_GetStringFromObj(value, &vlen);
                if (ks == NULL || vs == NULL) {
                    set_res(interp, "Tcl_DictObjNext null key/value");
                    return TCL_ERROR;
                }
                if ((klen == 5 && strcmp(ks, "alpha") == 0 && vlen == 1 &&
                        strcmp(vs, "1") == 0) ||
                        (klen == 4 && strcmp(ks, "beta") == 0 && vlen == 9 &&
                        strcmp(vs, "two words") == 0) ||
                        (klen == 5 && strcmp(ks, "gamma") == 0 && vlen == 0)) {
                    nseen++;
                } else {
                    set_res(interp, "Tcl_DictObjNext unexpected pair");
                    return TCL_ERROR;
                }
                Tcl_DictObjNext(&s, &key, &value, &done);
            }
            if (nseen != 3 || key != NULL || value != NULL) {
                set_res(interp, "dict iteration count mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjDone(&s);
            Tcl_DictObjDone(&s);

            if (Tcl_DictObjFirst(interp, d, &s, &key, &value, &done) != TCL_OK ||
                    done) {
                set_res(interp, "Tcl_DictObjFirst restart mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjDone(&s);
            done = -1;
            Tcl_DictObjNext(&s, &key, &value, &done);
            if (done != 1 || key != NULL || value != NULL) {
                set_res(interp, "Tcl_DictObjDone early-stop mismatch");
                return TCL_ERROR;
            }

            Tcl_Obj *empty = Tcl_NewDictObj();
            Tcl_IncrRefCount(empty);
            done = 0;
            if (Tcl_DictObjFirst(interp, empty, &s, &key, &value, &done) != TCL_OK ||
                    done != 1 || key != NULL || value != NULL) {
                set_res(interp, "empty dict iteration mismatch");
                return TCL_ERROR;
            }
            Tcl_Obj *bad = Tcl_NewStringObj("a b c", -1);
            Tcl_IncrRefCount(bad);
            if (Tcl_DictObjFirst(interp, bad, &s, &key, &value, &done) != TCL_ERROR) {
                set_res(interp, "odd dict should error");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(bad);

            Tcl_Obj *nd = Tcl_NewDictObj();
            Tcl_Obj *pa = Tcl_NewStringObj("a", -1);
            Tcl_Obj *pb = Tcl_NewStringObj("b", -1);
            Tcl_Obj *pc = Tcl_NewStringObj("c", -1);
            Tcl_Obj *pval = Tcl_NewStringObj("42", -1);
            Tcl_Obj *pval2 = Tcl_NewStringObj("99", -1);
            Tcl_IncrRefCount(nd);
            Tcl_IncrRefCount(pa); Tcl_IncrRefCount(pb);
            Tcl_IncrRefCount(pc); Tcl_IncrRefCount(pval);
            Tcl_IncrRefCount(pval2);
            Tcl_Obj *p2[2] = {pa, pb};
            Tcl_Obj *p3[3] = {pa, pb, pc};
            if (Tcl_DictObjPutKeyList(interp, nd, 2, p2, pval) != TCL_OK) {
                set_res(interp, "Tcl_DictObjPutKeyList mismatch");
                return TCL_ERROR;
            }
            Tcl_Obj *nested = NULL;
            Tcl_Obj *leaf = NULL;
            if (Tcl_DictObjGet(interp, nd, pa, &nested) != TCL_OK ||
                    nested == NULL ||
                    Tcl_DictObjGet(interp, nested, pb, &leaf) != TCL_OK ||
                    leaf == NULL ||
                    strcmp(Tcl_GetStringFromObj(leaf, NULL), "42") != 0) {
                set_res(interp, "nested dict put/miss mismatch");
                return TCL_ERROR;
            }
            if (Tcl_DictObjPutKeyList(interp, nd, 3, p3, pval) != TCL_ERROR) {
                set_res(interp, "scalar intermediate dict path should error");
                return TCL_ERROR;
            }
            Tcl_Obj *px = Tcl_NewStringObj("x", -1);
            Tcl_Obj *py = Tcl_NewStringObj("y", -1);
            Tcl_Obj *pz = Tcl_NewStringObj("z", -1);
            Tcl_IncrRefCount(px); Tcl_IncrRefCount(py);
            Tcl_IncrRefCount(pz);
            Tcl_Obj *pdeep[3] = {px, py, pz};
            if (Tcl_DictObjPutKeyList(interp, nd, 3, pdeep, pval) != TCL_OK ||
                    Tcl_DictObjGet(interp, nd, px, &nested) != TCL_OK ||
                    nested == NULL ||
                    Tcl_DictObjGet(interp, nested, py, &leaf) != TCL_OK ||
                    leaf == NULL) {
                set_res(interp, "deep dict put mismatch");
                return TCL_ERROR;
            }
            Tcl_Obj *leaf2 = NULL;
            if (Tcl_DictObjGet(interp, leaf, pz, &leaf2) != TCL_OK ||
                    leaf2 == NULL ||
                    strcmp(Tcl_GetStringFromObj(leaf2, NULL), "42") != 0) {
                set_res(interp, "deep dict leaf mismatch");
                return TCL_ERROR;
            }
            if (Tcl_DictObjPutKeyList(interp, nd, 3, pdeep, pval2) != TCL_OK ||
                    Tcl_DictObjGet(interp, nd, px, &nested) != TCL_OK ||
                    nested == NULL ||
                    Tcl_DictObjGet(interp, nested, py, &leaf) != TCL_OK ||
                    leaf == NULL ||
                    Tcl_DictObjGet(interp, leaf, pz, &leaf2) != TCL_OK ||
                    leaf2 == NULL ||
                    strcmp(Tcl_GetStringFromObj(leaf2, NULL), "99") != 0) {
                set_res(interp, "deep dict replace mismatch");
                return TCL_ERROR;
            }
            if (Tcl_DictObjRemoveKeyList(interp, nd, 3, pdeep) != TCL_OK ||
                    Tcl_DictObjGet(interp, nd, px, &nested) != TCL_OK ||
                    nested == NULL ||
                    Tcl_DictObjGet(interp, nested, py, &leaf) != TCL_OK ||
                    leaf == NULL) {
                set_res(interp, "Tcl_DictObjRemoveKeyList mismatch");
                return TCL_ERROR;
            }
            Tcl_Size nsz = -1;
            if (Tcl_DictObjSize(interp, leaf, &nsz) != TCL_OK || nsz != 0) {
                set_res(interp, "dict remove leaves empty nested dict");
                return TCL_ERROR;
            }
            Tcl_Obj *missing = Tcl_NewStringObj("zzz", -1);
            Tcl_IncrRefCount(missing);
            Tcl_Obj *mpath[2] = {missing, pb};
            if (Tcl_DictObjRemoveKeyList(interp, nd, 1, &missing) != TCL_OK ||
                    Tcl_DictObjRemoveKeyList(interp, nd, 2, mpath) != TCL_ERROR ||
                    Tcl_DictObjPutKeyList(interp, nd, 0, p2, pval) != TCL_ERROR ||
                    Tcl_DictObjRemoveKeyList(interp, nd, 0, p2) != TCL_ERROR) {
                set_res(interp, "nested dict error edge mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(missing);
            Tcl_DecrRefCount(pz);
            Tcl_DecrRefCount(py);
            Tcl_DecrRefCount(px);
            Tcl_DecrRefCount(empty);
            Tcl_DecrRefCount(pval2);
            Tcl_DecrRefCount(pval);
            Tcl_DecrRefCount(pc);
            Tcl_DecrRefCount(pb);
            Tcl_DecrRefCount(pa);
            Tcl_DecrRefCount(nd);
            Tcl_DecrRefCount(v3);
            Tcl_DecrRefCount(k3);
            Tcl_DecrRefCount(v2);
            Tcl_DecrRefCount(k2);
            Tcl_DecrRefCount(v1);
            Tcl_DecrRefCount(k1);
            Tcl_DecrRefCount(d);
        }
        {
            Tcl_Obj *one = Tcl_NewStringObj("only value", -1);
            Tcl_IncrRefCount(one);
            Tcl_DictSearch s;
            Tcl_Obj *k = NULL;
            Tcl_Obj *v = NULL;
            int done = -1;
            if (Tcl_DictObjFirst(interp, one, &s, &k, &v, &done) != TCL_OK ||
                    done != 0 || k == NULL || v == NULL ||
                    strcmp(Tcl_GetStringFromObj(k, NULL), "only") != 0 ||
                    strcmp(Tcl_GetStringFromObj(v, NULL), "value") != 0) {
                set_res(interp, "single dict first mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjNext(&s, &k, &v, &done);
            if (done != 1 || k != NULL || v != NULL || s.epoch != 0 ||
                    s.next != NULL) {
                set_res(interp, "single dict next end mismatch");
                return TCL_ERROR;
            }
            done = -1;
            Tcl_DictObjNext(&s, &k, &v, &done);
            if (done != 1 || k != NULL || v != NULL) {
                set_res(interp, "dict next after done mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjDone(&s);
            Tcl_DictObjDone(&s);

            Tcl_Obj *blank = Tcl_NewStringObj("   ", -1);
            Tcl_IncrRefCount(blank);
            k = (Tcl_Obj *)(intptr_t)1;
            v = (Tcl_Obj *)(intptr_t)1;
            done = 0;
            if (Tcl_DictObjFirst(interp, blank, &s, &k, &v, &done) != TCL_OK ||
                    done != 1 || k != NULL || v != NULL ||
                    s.next != NULL || s.epoch != 0) {
                set_res(interp, "blank dict should be empty");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(blank);

            Tcl_Obj *cplx = Tcl_NewStringObj(
                    "{a b} {x y} c {} {} {} {q\\k} v\\ w", -1);
            Tcl_IncrRefCount(cplx);
            done = 0;
            if (Tcl_DictObjFirst(interp, cplx, &s, &k, &v, &done) != TCL_OK ||
                    done != 0) {
                set_res(interp, "complex dict first mismatch");
                return TCL_ERROR;
            }
            int cseen = 0;
            while (!done) {
                const char *ks = Tcl_GetStringFromObj(k, NULL);
                const char *vs = Tcl_GetStringFromObj(v, NULL);
                if ((strcmp(ks, "a b") == 0 && strcmp(vs, "x y") == 0) ||
                        (strcmp(ks, "c") == 0 && strcmp(vs, "") == 0) ||
                        (strcmp(ks, "") == 0 && strcmp(vs, "") == 0) ||
                        (strcmp(ks, "q\\k") == 0 && strcmp(vs, "v w") == 0)) {
                    cseen++;
                } else {
                    set_res(interp, "complex dict unexpected pair");
                    return TCL_ERROR;
                }
                Tcl_DictObjNext(&s, &k, &v, &done);
            }
            if (cseen != 4) {
                set_res(interp, "complex dict count mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(cplx);

            Tcl_Obj *multi = Tcl_NewStringObj("a 1 b 2 c 3", -1);
            Tcl_IncrRefCount(multi);
            Tcl_DictSearch s1, s2;
            Tcl_Obj *k1 = NULL, *v1 = NULL, *k2 = NULL, *v2 = NULL;
            int d1 = 0, d2 = 0;
            if (Tcl_DictObjFirst(interp, multi, &s1, &k1, &v1, &d1) != TCL_OK ||
                    Tcl_DictObjFirst(interp, multi, &s2, &k2, &v2, &d2) != TCL_OK ||
                    strcmp(Tcl_GetStringFromObj(k1, NULL), "a") != 0 ||
                    strcmp(Tcl_GetStringFromObj(k2, NULL), "a") != 0) {
                set_res(interp, "concurrent dict first mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjNext(&s1, &k1, &v1, &d1);
            if (strcmp(Tcl_GetStringFromObj(k1, NULL), "b") != 0 ||
                    strcmp(Tcl_GetStringFromObj(v1, NULL), "2") != 0) {
                set_res(interp, "concurrent dict s1 next mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjNext(&s2, &k2, &v2, &d2);
            if (strcmp(Tcl_GetStringFromObj(k2, NULL), "b") != 0) {
                set_res(interp, "concurrent dict s2 next mismatch");
                return TCL_ERROR;
            }
            while (!d1) {
                Tcl_DictObjNext(&s1, &k1, &v1, &d1);
            }
            while (!d2) {
                Tcl_DictObjNext(&s2, &k2, &v2, &d2);
            }
            Tcl_DecrRefCount(multi);

            Tcl_Obj *bad = Tcl_NewStringObj("a b c", -1);
            Tcl_IncrRefCount(bad);
            memset(&s, 0xAA, sizeof(s));
            if (Tcl_DictObjFirst(interp, bad, &s, &k, &v, &done) != TCL_ERROR ||
                    s.next != NULL || s.epoch != 0 ||
                    s.dictionaryPtr != NULL) {
                set_res(interp, "failed dict first leaves search dirty");
                return TCL_ERROR;
            }
            done = -1;
            Tcl_DictObjNext(&s, &k, &v, &done);
            if (done != 1 || k != NULL || v != NULL) {
                set_res(interp, "dirty search next mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjDone(&s);

            Tcl_Obj *two = Tcl_NewStringObj("a 1 b 2", -1);
            Tcl_IncrRefCount(two);
            if (Tcl_DictObjFirst(interp, two, NULL, &k, &v, &done) != TCL_ERROR ||
                    Tcl_DictObjFirst(interp, two, &s, &k, &v, NULL) != TCL_ERROR) {
                set_res(interp, "dict first null search/done mismatch");
                return TCL_ERROR;
            }
            done = 0;
            if (Tcl_DictObjFirst(interp, two, &s, NULL, NULL, &done) != TCL_OK ||
                    done != 0) {
                set_res(interp, "dict first null outputs mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjNext(&s, NULL, NULL, NULL);
            Tcl_DictObjNext(&s, NULL, NULL, &done);
            if (done != 1) {
                set_res(interp, "dict next null outputs mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjDone(NULL);
            Tcl_DictObjNext(NULL, NULL, NULL, NULL);
            if (Tcl_DictObjFirst(NULL, bad, &s, &k, &v, &done) != TCL_ERROR) {
                set_res(interp, "dict first null interp mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(two);
            Tcl_DecrRefCount(bad);
            Tcl_DecrRefCount(one);
        }
        {
            Tcl_Obj *dup = Tcl_NewStringObj("a 1 b 2 a 3", -1);
            Tcl_IncrRefCount(dup);
            Tcl_Size dsz = -1;
            if (Tcl_DictObjSize(interp, dup, &dsz) != TCL_OK || dsz != 2) {
                set_res(interp, "duplicate dict size mismatch");
                return TCL_ERROR;
            }
            Tcl_Obj *ka = Tcl_NewStringObj("a", -1);
            Tcl_Obj *kb = Tcl_NewStringObj("b", -1);
            Tcl_Obj *kc = Tcl_NewStringObj("c", -1);
            Tcl_Obj *kz = Tcl_NewStringObj("z", -1);
            Tcl_Obj *val4 = Tcl_NewStringObj("4", -1);
            Tcl_IncrRefCount(ka); Tcl_IncrRefCount(kb);
            Tcl_IncrRefCount(kc); Tcl_IncrRefCount(kz);
            Tcl_IncrRefCount(val4);
            Tcl_Obj *out = NULL;
            if (Tcl_DictObjGet(interp, dup, ka, &out) != TCL_OK || out == NULL ||
                    strcmp(Tcl_GetStringFromObj(out, NULL), "3") != 0 ||
                    Tcl_DictObjGet(interp, dup, kb, &out) != TCL_OK ||
                    out == NULL ||
                    strcmp(Tcl_GetStringFromObj(out, NULL), "2") != 0) {
                set_res(interp, "duplicate dict get last-value mismatch");
                return TCL_ERROR;
            }
            Tcl_DictSearch s;
            Tcl_Obj *k = NULL;
            Tcl_Obj *v = NULL;
            int done = 0;
            if (Tcl_DictObjFirst(interp, dup, &s, &k, &v, &done) != TCL_OK ||
                    done != 0 ||
                    strcmp(Tcl_GetStringFromObj(k, NULL), "a") != 0 ||
                    strcmp(Tcl_GetStringFromObj(v, NULL), "3") != 0) {
                set_res(interp, "duplicate dict first pair mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjNext(&s, &k, &v, &done);
            if (done != 0 ||
                    strcmp(Tcl_GetStringFromObj(k, NULL), "b") != 0 ||
                    strcmp(Tcl_GetStringFromObj(v, NULL), "2") != 0) {
                set_res(interp, "duplicate dict second pair mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjNext(&s, &k, &v, &done);
            if (done != 1 || k != NULL || v != NULL) {
                set_res(interp, "duplicate dict unique count mismatch");
                return TCL_ERROR;
            }
            if (strcmp(Tcl_GetStringFromObj(dup, NULL), "a 1 b 2 a 3") != 0) {
                set_res(interp, "dict read mutated source string");
                return TCL_ERROR;
            }
            if (Tcl_DictObjPut(interp, dup, kc, val4) != TCL_OK ||
                    strcmp(Tcl_GetStringFromObj(dup, NULL),
                            "a 3 b 2 c 4") != 0) {
                set_res(interp, "duplicate dict put canonicalize mismatch");
                return TCL_ERROR;
            }
            Tcl_Obj *dup2 = Tcl_NewStringObj("a 1 a 2", -1);
            Tcl_IncrRefCount(dup2);
            if (Tcl_DictObjRemove(interp, dup2, kz) != TCL_OK ||
                    strcmp(Tcl_GetStringFromObj(dup2, NULL),
                            "a 1 a 2") != 0) {
                set_res(interp, "direct remove-missing mutated string rep");
                return TCL_ERROR;
            }
            Tcl_Obj *rmpath[1] = {kz};
            if (Tcl_DictObjRemoveKeyList(interp, dup2, 1, rmpath) != TCL_OK ||
                    strcmp(Tcl_GetStringFromObj(dup2, NULL), "a 2") != 0) {
                set_res(interp, "remove-keylist-missing canonicalize mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(dup2);
            Tcl_Obj *nested = Tcl_NewStringObj("x {k 1 k 2}", -1);
            Tcl_IncrRefCount(nested);
            Tcl_Obj *kx = Tcl_NewStringObj("x", -1);
            Tcl_Obj *kk = Tcl_NewStringObj("k", -1);
            Tcl_Obj *val9 = Tcl_NewStringObj("9", -1);
            Tcl_IncrRefCount(kx); Tcl_IncrRefCount(kk);
            Tcl_IncrRefCount(val9);
            Tcl_Obj *npath[2] = {kx, kk};
            if (Tcl_DictObjPutKeyList(interp, nested, 2, npath, val9) != TCL_OK ||
                    strcmp(Tcl_GetStringFromObj(nested, NULL), "x {k 9}") != 0) {
                set_res(interp, "nested duplicate put canonicalize mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(val9);
            Tcl_DecrRefCount(kk);
            Tcl_DecrRefCount(kx);
            Tcl_DecrRefCount(nested);
            Tcl_DecrRefCount(val4);
            Tcl_DecrRefCount(kz);
            Tcl_DecrRefCount(kc);
            Tcl_DecrRefCount(kb);
            Tcl_DecrRefCount(ka);
            Tcl_DecrRefCount(dup);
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
        {
            if (Tcl_SetVar2(interp, "vf", NULL, "a", 0) == NULL) {
                set_res(interp, "variable base set failed");
                return TCL_ERROR;
            }
            Tcl_Obj *ab = Tcl_NewStringObj("b", -1);
            Tcl_IncrRefCount(ab);
            Tcl_Obj *rr = Tcl_SetVar2Ex(interp, "vf", NULL, ab,
                    TCL_APPEND_VALUE);
            if (rr == NULL ||
                    strcmp(Tcl_GetStringFromObj(rr, NULL), "ab") != 0 ||
                    Tcl_GetVar2Ex(interp, "vf", NULL, 0) != rr) {
                set_res(interp, "variable append flag mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(ab);
            Tcl_Obj *el = Tcl_NewStringObj("c d", -1);
            Tcl_IncrRefCount(el);
            rr = Tcl_SetVar2Ex(interp, "vf", NULL, el, TCL_LIST_ELEMENT);
            if (rr == NULL ||
                    strcmp(Tcl_GetStringFromObj(rr, NULL), "ab {c d}") != 0) {
                set_res(interp, "variable list-element flag mismatch");
                return TCL_ERROR;
            }
            const char *s3 = Tcl_SetVar2(interp, "vf", NULL, "x",
                    TCL_LIST_ELEMENT | TCL_APPEND_VALUE);
            if (s3 == NULL || strcmp(s3, "ab {c d} x") != 0) {
                set_res(interp, "Tcl_SetVar2 list append mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(el);
            Tcl_ResetResult(interp);
            if (Tcl_GetVar2Ex(interp, "vf_missing", NULL, 0) != NULL ||
                    Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL)[0] != 0) {
                set_res(interp, "get-var missing without LEAVE_ERR_MSG mismatch");
                return TCL_ERROR;
            }
            if (Tcl_GetVar2Ex(interp, "vf_missing", NULL,
                    TCL_LEAVE_ERR_MSG) != NULL ||
                    Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL)[0] == 0) {
                set_res(interp, "get-var missing with LEAVE_ERR_MSG mismatch");
                return TCL_ERROR;
            }
            Tcl_ResetResult(interp);
            if (Tcl_UnsetVar2(interp, "vf_missing", NULL, 0) != TCL_ERROR ||
                    Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL)[0] != 0) {
                set_res(interp, "unset-var missing without LEAVE_ERR_MSG mismatch");
                return TCL_ERROR;
            }
            if (Tcl_UnsetVar2(interp, "vf_missing", NULL,
                    TCL_LEAVE_ERR_MSG) != TCL_ERROR ||
                    Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL)[0] == 0) {
                set_res(interp, "unset-var missing with LEAVE_ERR_MSG mismatch");
                return TCL_ERROR;
            }
        }
        {
            unsigned char raw[] = {0x41, 0xFF, 0xFE, 0x42, 0x80};
            Tcl_Obj *bo = Tcl_NewStringObj((const char *)raw, 4);
            Tcl_Size blen = 0;
            const char *bp = Tcl_GetStringFromObj(bo, &blen);
            if (blen != 4 || memcmp(bp, raw, 4) != 0) {
                set_res(interp, "raw string bytes mismatch");
                return TCL_ERROR;
            }
            Tcl_AppendToObj(bo, (const char *)&raw[4], 1);
            blen = 0;
            bp = Tcl_GetStringFromObj(bo, &blen);
            if (blen != 5 || memcmp(bp, raw, 5) != 0) {
                set_res(interp, "raw string append mismatch");
                return TCL_ERROR;
            }
            Tcl_Obj *bc = Tcl_DuplicateObj(bo);
            Tcl_Size clen = 0;
            const char *cp = Tcl_GetStringFromObj(bc, &clen);
            if (clen != 5 || memcmp(cp, raw, 5) != 0) {
                set_res(interp, "raw duplicate mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(bc);
            Tcl_IncrRefCount(bo);
            if (Tcl_SetVar2Ex(interp, "vbin", NULL, bo, 0) != bo ||
                    Tcl_GetVar2Ex(interp, "vbin", NULL, 0) != bo) {
                set_res(interp, "binary variable identity mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(bo);
            if (Tcl_EvalEx(interp, "set fromraw \"A\xff" "B\"", -1, 0) != TCL_OK) {
                set_res(interp, "binary script eval mismatch");
                return TCL_ERROR;
            }
            Tcl_Obj *fr = Tcl_GetVar2Ex(interp, "fromraw", NULL, 0);
            const unsigned char expect[] = {'A', 0xFF, 'B'};
            blen = 0;
            if (fr == NULL ||
                    (bp = Tcl_GetStringFromObj(fr, &blen)) == NULL ||
                    blen != 3 || memcmp(bp, expect, 3) != 0) {
                set_res(interp, "binary script literal mismatch");
                return TCL_ERROR;
            }
        }
        {
            Tcl_Obj *elem = Tcl_NewStringObj("elem", -1);
            Tcl_IncrRefCount(elem);
            Tcl_Obj *list = Tcl_NewListObj(0, NULL);
            Tcl_IncrRefCount(list);
            if (Tcl_ListObjAppendElement(interp, list, elem) != TCL_OK) {
                set_res(interp, "list identity append failed");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(elem);
            Tcl_Size n = 0;
            Tcl_Obj **els = NULL;
            if (Tcl_ListObjGetElements(interp, list, &n, &els) != TCL_OK ||
                    n != 1 || els[0] != elem) {
                set_res(interp, "list element identity mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(list);

            Tcl_Obj *dk = Tcl_NewStringObj("k", -1);
            Tcl_Obj *dv = Tcl_NewStringObj("v", -1);
            Tcl_IncrRefCount(dk);
            Tcl_IncrRefCount(dv);
            Tcl_Obj *dict = Tcl_NewDictObj();
            if (Tcl_HasStringRep(dict) != 0) {
                set_res(interp, "Tcl_NewDictObj has string rep");
                return TCL_ERROR;
            }
            Tcl_IncrRefCount(dict);
            if (Tcl_DictObjPut(interp, dict, dk, dv) != TCL_OK) {
                set_res(interp, "dict identity put failed");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(dk);
            Tcl_DecrRefCount(dv);
            Tcl_Obj *gk = Tcl_NewStringObj("k", -1);
            Tcl_Obj *out = NULL;
            Tcl_IncrRefCount(gk);
            if (Tcl_DictObjGet(interp, dict, gk, &out) != TCL_OK ||
                    out != dv) {
                Tcl_DecrRefCount(gk);
                set_res(interp, "dict value identity mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(gk);
            Tcl_Obj *varbin = Tcl_NewStringObj("scopeval", -1);
            Tcl_IncrRefCount(varbin);
            if (Tcl_SetVar2Ex(interp, "idvar", NULL, varbin, 0) != varbin ||
                    Tcl_GetVar2Ex(interp, "idvar", NULL, 0) != varbin) {
                set_res(interp, "variable identity mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(varbin);
            Tcl_DecrRefCount(dict);
        }
        {
            Tcl_Obj *sh = Tcl_NewDictObj();
            Tcl_IncrRefCount(sh);
            Tcl_Obj *sk = Tcl_NewStringObj("a", -1);
            Tcl_Obj *sv = Tcl_NewStringObj("1", -1);
            Tcl_IncrRefCount(sk);
            Tcl_IncrRefCount(sv);
            if (Tcl_DictObjPut(interp, sh, sk, sv) != TCL_OK) {
                set_res(interp, "dict shared setup put failed");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(sk);
            Tcl_DecrRefCount(sv);
            Tcl_IncrRefCount(sh);
            Tcl_Obj *sk2 = Tcl_NewStringObj("b", -1);
            Tcl_Obj *sv2 = Tcl_NewStringObj("2", -1);
            Tcl_IncrRefCount(sk2);
            Tcl_IncrRefCount(sv2);
            if (Tcl_DictObjPut(interp, sh, sk2, sv2) != TCL_ERROR ||
                    Tcl_DictObjRemove(interp, sh, sk2) != TCL_ERROR) {
                set_res(interp, "shared dict mutation should fail");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(sv2);
            Tcl_DecrRefCount(sk2);
            Tcl_DecrRefCount(sh);
            Tcl_DictSearch s;
            Tcl_Obj *k = NULL;
            Tcl_Obj *v = NULL;
            int done = 0;
            if (Tcl_DictObjFirst(interp, sh, &s, &k, &v, &done) != TCL_OK ||
                    done != 0) {
                set_res(interp, "dict epoch first failed");
                return TCL_ERROR;
            }
            Tcl_Obj *mk = Tcl_NewStringObj("x", -1);
            Tcl_Obj *mv = Tcl_NewStringObj("3", -1);
            Tcl_IncrRefCount(mk);
            Tcl_IncrRefCount(mv);
            if (Tcl_DictObjPut(interp, sh, mk, mv) != TCL_OK) {
                set_res(interp, "dict epoch mutation failed");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(mv);
            Tcl_DecrRefCount(mk);
            Tcl_DictObjNext(&s, &k, &v, &done);
            if (done != 1 || k != NULL || v != NULL) {
                set_res(interp, "dict epoch search termination mismatch");
                return TCL_ERROR;
            }
            Tcl_DictObjDone(&s);
            Tcl_DecrRefCount(sh);
        }
        {
            tmp_delete_calls = 0;
            tmp_last_delete = NULL;
            Tcl_Command tk = Tcl_CreateObjCommand(interp, "ctmp", tmp_cmd,
                    (void *)(intptr_t)0x1234, tmp_delete_proc);
            if (tk == NULL ||
                    strcmp(Tcl_GetCommandName(interp, tk), "ctmp") != 0 ||
                    Tcl_FindCommand(interp, "ctmp", NULL, 0) != tk ||
                    Tcl_GetCommandFromObj(interp,
                            Tcl_NewStringObj("ctmp", -1)) != tk) {
                set_res(interp, "command token identity mismatch");
                return TCL_ERROR;
            }
            Tcl_CmdInfo ci;
            memset(&ci, 0, sizeof(ci));
            if (Tcl_GetCommandInfoFromToken(tk, &ci) != 1 ||
                    ci.isNativeObjectProc != 1 || ci.objProc != tmp_cmd ||
                    ci.objClientData != (void *)(intptr_t)0x1234 ||
                    ci.deleteProc != tmp_delete_proc ||
                    ci.deleteData != (void *)(intptr_t)0x1234) {
                set_res(interp, "command info mismatch");
                return TCL_ERROR;
            }
            Tcl_Obj *fn = Tcl_NewStringObj("", -1);
            Tcl_GetCommandFullName(interp, tk, fn);
            if (strcmp(Tcl_GetStringFromObj(fn, NULL), "::ctmp") != 0) {
                set_res(interp, "command full name mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(fn);
            if (Tcl_DeleteCommandFromToken(interp, tk) != 0 ||
                    tmp_delete_calls != 1 ||
                    tmp_last_delete != (void *)(intptr_t)0x1234 ||
                    Tcl_GetCommandInfoFromToken(tk, &ci) != 0 ||
                    Tcl_FindCommand(interp, "ctmp", NULL, 0) != NULL) {
                set_res(interp, "command delete-from-token mismatch");
                return TCL_ERROR;
            }
            if (Tcl_EvalEx(interp, "proc ptmp {} {return ok}", -1, 0) != TCL_OK) {
                set_res(interp, "script proc creation failed");
                return TCL_ERROR;
            }
            Tcl_Command pt = Tcl_FindCommand(interp, "ptmp", NULL, 0);
            if (pt == NULL || Tcl_DeleteCommandFromToken(interp, pt) != 0 ||
                    Tcl_FindCommand(interp, "ptmp", NULL, 0) != NULL) {
                set_res(interp, "script command token delete mismatch");
                return TCL_ERROR;
            }
        }
        {
            Tcl_SetErrorLine(interp, 7);
            if (Tcl_GetErrorLine(interp) != 7) {
                set_res(interp, "Tcl_GetErrorLine mismatch");
                return TCL_ERROR;
            }
            Tcl_SetObjResult(interp, Tcl_NewStringObj("base", -1));
            Tcl_AppendObjToErrorInfo(interp, Tcl_NewStringObj("detail", -1));
            Tcl_SetObjErrorCode(interp, Tcl_NewStringObj("E C", -1));
            Tcl_Obj *opts = Tcl_GetReturnOptions(interp, TCL_ERROR);
            Tcl_IncrRefCount(opts);
            Tcl_Obj *ki = Tcl_NewStringObj("-errorinfo", -1);
            Tcl_Obj *kc = Tcl_NewStringObj("-errorcode", -1);
            Tcl_Obj *out = NULL;
            if (Tcl_DictObjGet(interp, opts, ki, &out) != TCL_OK ||
                    out == NULL ||
                    strcmp(Tcl_GetStringFromObj(out, NULL), "basedetail") != 0 ||
                    Tcl_DictObjGet(interp, opts, kc, &out) != TCL_OK ||
                    out == NULL ||
                    strcmp(Tcl_GetStringFromObj(out, NULL), "E C") != 0) {
                set_res(interp, "return options error state mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(opts);
            Tcl_Obj *ro = Tcl_NewDictObj();
            Tcl_IncrRefCount(ro);
            Tcl_Obj *rk = Tcl_NewStringObj("-code", -1);
            Tcl_Obj *rv = Tcl_NewStringObj("7", -1);
            Tcl_IncrRefCount(rk);
            Tcl_IncrRefCount(rv);
            Tcl_DictObjPut(interp, ro, rk, rv);
            Tcl_DecrRefCount(rv);
            Tcl_DecrRefCount(rk);
            Tcl_Obj *rlk = Tcl_NewStringObj("-level", -1);
            Tcl_Obj *rlv = Tcl_NewStringObj("0", -1);
            Tcl_IncrRefCount(rlk);
            Tcl_IncrRefCount(rlv);
            Tcl_DictObjPut(interp, ro, rlk, rlv);
            Tcl_DecrRefCount(rlv);
            Tcl_DecrRefCount(rlk);
            if (Tcl_SetReturnOptions(interp, ro) != 7) {
                set_res(interp, "Tcl_SetReturnOptions mismatch");
                return TCL_ERROR;
            }
            Tcl_DecrRefCount(ro);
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
