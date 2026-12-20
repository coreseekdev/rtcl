#include "tcl.h"
#include <dlfcn.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <time.h>

typedef int (*InitFn)(Tcl_Interp *);

static int failures = 0;
static void expect_str(Tcl_Interp *interp, const char *script, const char *want) {
    int rc = Tcl_EvalEx(interp, script, -1, 0);
    const char *got = Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL);
    if (rc != TCL_OK || strcmp(got, want) != 0) {
        fprintf(stderr, "FAIL [%s]: rc=%d got=[%s] want=[%s]\n",
                script, rc, got ? got : "(null)", want);
        failures++;
    }
}

/* 自定义通道驱动（Tcl_CreateChannel 桥验证）。 */
typedef struct { char buf[256]; int len; int pos; int closed; } MemChan;
static int mem_read(void *inst, char *buf, int toRead, int *ec) {
    MemChan *m = (MemChan *)inst;
    int n = m->len - m->pos;
    if (n <= 0) { *ec = 0; return 0; }
    if (n > toRead) n = toRead;
    memcpy(buf, m->buf + m->pos, n);
    m->pos += n;
    return n;
}
static int mem_write(void *inst, const char *buf, int toWrite, int *ec) {
    MemChan *m = (MemChan *)inst;
    (void)ec;
    if (m->len + toWrite > (int)sizeof(m->buf)) toWrite = (int)sizeof(m->buf) - m->len;
    if (toWrite < 0) toWrite = 0;
    memcpy(m->buf + m->len, buf, toWrite);
    m->len += toWrite;
    return toWrite;
}
static int mem_close(void *inst, Tcl_Interp *interp, int flags) {
    (void)interp; (void)flags;
    ((MemChan *)inst)->closed = 1;
    return 0;
}
static int mem_flush(void *inst) { (void)inst; return 0; }
static long long mem_seek(void *inst, long long off, int mode, int *ec) {
    MemChan *m = (MemChan *)inst;
    long long p = mode == 0 ? off : (mode == 1 ? m->pos + off : m->len + off);
    if (p < 0) { *ec = 22; return -1; }
    m->pos = (int)p;
    return p;
}
static const Tcl_ChannelType mem_type = {
    "memchan", (Tcl_ChannelTypeVersion)5, NULL,
    mem_read, mem_write, NULL, NULL, NULL, NULL, NULL, mem_close,
    NULL, mem_flush, NULL, mem_seek, NULL, NULL
};

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s libsample_ext.so\n", argv[0]);
        return 2;
    }
    if (sizeof(Tcl_Obj) != 48 ||
        offsetof(Tcl_Obj, bytes) != 8 ||
        offsetof(Tcl_Obj, length) != 16 ||
        offsetof(Tcl_Obj, typePtr) != 24 ||
        offsetof(Tcl_Obj, internalRep) != 32) {
        fprintf(stderr, "Tcl_Obj layout mismatch: size=%zu\n", sizeof(Tcl_Obj));
        return 2;
    }
    if (sizeof(Tcl_ObjType) != 112) {
        fprintf(stderr, "Tcl_ObjType layout mismatch: size=%zu\n", sizeof(Tcl_ObjType));
        return 2;
    }

    Tcl_Interp *interp = Tcl_CreateInterp();
    if (!interp) {
        fprintf(stderr, "Tcl_CreateInterp failed\n");
        return 1;
    }

    /* 预编译扩展兼容：Tcl 9.1 tclStubLib.c 直接按固定偏移读取
       ((Interp *)interp)->stubTable（64 位 offset 24）。 */
    {
        const TclStubs *iptr_stubs =
                *(const TclStubs *const *)((const char *)interp + 24);
        if (!iptr_stubs || iptr_stubs->magic != TCL_STUB_MAGIC ||
            !iptr_stubs->tcl_NewStringObj) {
            fprintf(stderr, "interp->stubTable layout mismatch (offset 24)\n");
            return 1;
        }
    }

    /* Complete TclStubs table and Tcl 9.1 stub init handshake. */
    const char *stub_ver = Tcl_InitStubs(interp, "9.1", 0);
    if (!stub_ver || strcmp(stub_ver, "9.1") != 0 || !tclStubsPtr) {
        fprintf(stderr, "Tcl_InitStubs failed\n");
        return 1;
    }
    if (sizeof(TclStubs) != 5640 ||
        offsetof(TclStubs, magic) != 0 ||
        offsetof(TclStubs, hooks) != 8 ||
        offsetof(TclStubs, tcl_PkgProvideEx) != 16 ||
        offsetof(TclStubs, tcl_GetStringFromObj) != 16 + 651 * sizeof(void *) ||
        offsetof(TclStubs, tclUnusedStubEntry) != 16 + 702 * sizeof(void *)) {
        fprintf(stderr, "TclStubs layout mismatch: size=%zu\n", sizeof(TclStubs));
        return 2;
    }
    if (!tclStubsPtr->hooks ||
        tclStubsPtr->hooks->tclPlatStubs != tclPlatStubsPtr ||
        tclStubsPtr->hooks->tclIntStubs != tclIntStubsPtr ||
        tclStubsPtr->hooks->tclIntPlatStubs != tclIntPlatStubsPtr ||
        !tclPlatStubsPtr || !tclIntStubsPtr || !tclIntPlatStubsPtr ||
        tclPlatStubsPtr->magic != TCL_STUB_MAGIC ||
        tclIntStubsPtr->magic != TCL_STUB_MAGIC ||
        tclIntPlatStubsPtr->magic != TCL_STUB_MAGIC ||
        sizeof(TclPlatStubs) != 48 ||
        sizeof(TclIntStubs) != 16 + 262 * sizeof(void *) ||
        sizeof(TclIntPlatStubs) != 16 + 31 * sizeof(void *) ||
        offsetof(TclIntPlatStubs, tclpCloseFile) != 16 + 1 * sizeof(void *) ||
        offsetof(TclIntPlatStubs, tclpCreateProcess) != 16 + 15 * sizeof(void *) ||
        offsetof(TclIntPlatStubs, tclUnixOpenTemporaryFile) != 16 + 30 * sizeof(void *) ||
        !tclIntPlatStubsPtr->tclpCloseFile ||
        !tclIntPlatStubsPtr->tclpCreateCommandChannel ||
        !tclIntPlatStubsPtr->tclpCreatePipe ||
        !tclIntPlatStubsPtr->tclWinGetTclInstance ||
        !tclIntPlatStubsPtr->tclUnixWaitForFile ||
        !tclIntPlatStubsPtr->tclpMakeFile ||
        !tclIntPlatStubsPtr->tclpOpenFile ||
        !tclIntPlatStubsPtr->tclpGetPid ||
        !tclIntPlatStubsPtr->tclpCreateTempFile ||
        !tclIntPlatStubsPtr->tclGetAndDetachPids ||
        !tclIntPlatStubsPtr->tclpCreateProcess ||
        !tclIntPlatStubsPtr->tclpIsAtty ||
        !tclIntPlatStubsPtr->tclUnixCopyFile ||
        !tclIntPlatStubsPtr->tclWinAddProcess ||
        !tclIntPlatStubsPtr->tclWinNoBackslash ||
        !tclIntPlatStubsPtr->tclWinFlushDirtyChannels ||
        !tclIntPlatStubsPtr->tclWinCPUID ||
        !tclIntPlatStubsPtr->tclUnixOpenTemporaryFile ||
        offsetof(TclPlatStubs, tcl_MacOSXOpenVersionedBundleResources) != 24 ||
        offsetof(TclIntStubs, tclAllocateFreeObjects) != 16 + 3 * sizeof(void *) ||
        offsetof(TclIntStubs, tclFormatInt) != 16 + 24 * sizeof(void *) ||
        offsetof(TclIntStubs, tclUnusedStubEntry) != 16 + 261 * sizeof(void *) ||
        !tclPlatStubsPtr->tcl_MacOSXOpenVersionedBundleResources ||
        !tclPlatStubsPtr->tcl_MacOSXNotifierAddRunLoopMode ||
        !tclPlatStubsPtr->tcl_WinConvertError ||
        !tclIntStubsPtr->tclFormatInt ||
        !tclIntStubsPtr->tclGetExtension ||
        !tclIntStubsPtr->tclNeedSpace ||
        !tclIntStubsPtr->tclpAlloc ||
        !tclIntStubsPtr->tclpFree ||
        !tclIntStubsPtr->tclpRealloc ||
        !tclIntStubsPtr->tclpGetClicks ||
        !tclIntStubsPtr->tclpGetSeconds ||
        !tclIntStubsPtr->tclGetEnv ||
        !tclIntStubsPtr->tclpGetCwd ||
        !tclIntStubsPtr->tclHandleCreate ||
        !tclIntStubsPtr->tclUniCharMatch ||
        !tclIntStubsPtr->tclGetPlatform ||
        !tclIntStubsPtr->tclEvalObjEx ||
        !tclIntStubsPtr->tclMSB) {
        fprintf(stderr, "TclIntStubs/TclPlatStubs table mismatch\n");
        return 2;
    }
    {
        char ibuf[32];
        Tcl_Size ilen = tclIntStubsPtr->tclFormatInt(ibuf, -42);
        if (ilen != 3 || strcmp(ibuf, "-42") != 0 ||
            tclIntStubsPtr->tclMSB(8) != 3 ||
            tclIntStubsPtr->tclInExit() ||
            tclIntStubsPtr->tclGetPlatform() == NULL ||
            *tclIntStubsPtr->tclGetPlatform() != TCL_PLATFORM_UNIX) {
            fprintf(stderr, "TclIntStubs direct call mismatch\n");
            return 2;
        }
        const char *ext = tclIntStubsPtr->tclGetExtension("/a/b.tar.gz");
        if (!ext || strcmp(ext, ".gz") != 0) {
            fprintf(stderr, "TclGetExtension direct call mismatch\n");
            return 2;
        }
        if (tclIntPlatStubsPtr->tclpGetPid((Tcl_Pid)(intptr_t)777) != 777 ||
            tclIntPlatStubsPtr->tclpIsAtty(-1)) {
            fprintf(stderr, "TclIntPlatStubs direct call mismatch\n");
            return 2;
        }
        char sl[] = "x\\y";
        if (tclIntPlatStubsPtr->tclWinNoBackslash(sl) != sl ||
                strcmp(sl, "x/y") != 0) {
            fprintf(stderr, "TclWinNoBackslash direct call mismatch\n");
            return 2;
        }
        TclFile tf = tclIntPlatStubsPtr->tclpCreateTempFile("abc");
        if (!tf || tclIntPlatStubsPtr->tclpCloseFile(tf) != 0) {
            fprintf(stderr, "TclpCreateTempFile direct call mismatch\n");
            return 2;
        }
        Tcl_DString ds;
        const char *cwd = tclIntStubsPtr->tclpGetCwd(interp, &ds);
        if (!cwd || cwd[0] != '/') {
            fprintf(stderr, "TclpGetCwd direct call mismatch\n");
            return 2;
        }
        Tcl_DStringFree(&ds);
    }
    if (sizeof(Tcl_HashEntry) != 40 ||
        offsetof(Tcl_HashEntry, key) != 32 ||
        sizeof(Tcl_HashTable) != 104 ||
        offsetof(Tcl_HashTable, buckets) != 0 ||
        offsetof(Tcl_HashTable, staticBuckets) != 8 ||
        offsetof(Tcl_HashTable, numBuckets) != 40 ||
        offsetof(Tcl_HashTable, mask) != 64 ||
        offsetof(Tcl_HashTable, keyType) != 76 ||
        offsetof(Tcl_HashTable, findProc) != 80 ||
        offsetof(Tcl_HashTable, createProc) != 88 ||
        offsetof(Tcl_HashTable, typePtr) != 96 ||
        sizeof(Tcl_HashSearch) != 24 ||
        !tclStubsPtr->tcl_InitHashTable ||
        !tclStubsPtr->tcl_InitCustomHashTable ||
        !tclStubsPtr->tcl_InitObjHashTable ||
        !tclStubsPtr->tcl_CreateHashEntry ||
        !tclStubsPtr->tcl_DbCreateHashEntry ||
        !tclStubsPtr->tcl_DeleteHashEntry ||
        !tclStubsPtr->tcl_DeleteHashTable ||
        !tclStubsPtr->tcl_FirstHashEntry ||
        !tclStubsPtr->tcl_NextHashEntry ||
        !tclStubsPtr->tcl_HashStats) {
        fprintf(stderr, "hash table ABI/stubs mismatch\n");
        return 2;
    }
    if (sizeof(Tcl_DictSearch) != 24 ||
        offsetof(Tcl_DictSearch, next) != 0 ||
        offsetof(Tcl_DictSearch, epoch) != 8 ||
        offsetof(Tcl_DictSearch, dictionaryPtr) != 16 ||
        !tclStubsPtr->tcl_DictObjFirst ||
        !tclStubsPtr->tcl_DictObjNext ||
        !tclStubsPtr->tcl_DictObjDone ||
        !tclStubsPtr->tcl_DictObjPutKeyList ||
        !tclStubsPtr->tcl_DictObjRemoveKeyList) {
        fprintf(stderr, "dict search ABI/stubs mismatch\n");
        return 2;
    }
    if (sizeof(Tcl_CmdInfo) != 80 ||
        offsetof(Tcl_CmdInfo, isNativeObjectProc) != 0 ||
        offsetof(Tcl_CmdInfo, objProc) != 8 ||
        offsetof(Tcl_CmdInfo, objClientData) != 16 ||
        offsetof(Tcl_CmdInfo, proc) != 24 ||
        offsetof(Tcl_CmdInfo, clientData) != 32 ||
        offsetof(Tcl_CmdInfo, deleteProc) != 40 ||
        offsetof(Tcl_CmdInfo, deleteData) != 48 ||
        offsetof(Tcl_CmdInfo, namespacePtr) != 56 ||
        offsetof(Tcl_CmdInfo, objProc2) != 64 ||
        offsetof(Tcl_CmdInfo, objClientData2) != 72 ||
        !tclStubsPtr->tcl_DeleteCommandFromToken ||
        !tclStubsPtr->tcl_GetCommandInfo ||
        !tclStubsPtr->tcl_GetCommandName ||
        !tclStubsPtr->tcl_SetCommandInfo ||
        !tclStubsPtr->tcl_GetCommandInfoFromToken ||
        !tclStubsPtr->tcl_SetCommandInfoFromToken ||
        !tclStubsPtr->tcl_FindCommand ||
        !tclStubsPtr->tcl_GetCommandFromObj ||
        !tclStubsPtr->tcl_GetCommandFullName ||
        !tclStubsPtr->tcl_SetErrorCode ||
        !tclStubsPtr->tcl_SetObjErrorCode ||
        !tclStubsPtr->tcl_AppendObjToErrorInfo ||
        !tclStubsPtr->tcl_SetReturnOptions ||
        !tclStubsPtr->tcl_GetReturnOptions ||
        !tclStubsPtr->tcl_GetErrorLine ||
        !tclStubsPtr->tcl_SetErrorLine) {
        fprintf(stderr, "command info/error ABI/stubs mismatch\n");
        return 2;
    }
    if (sizeof(Tcl_Time) != 16 ||
        !tclStubsPtr->tcl_GetTime ||
        !tclStubsPtr->tcl_GetDayTime ||
        !tclStubsPtr->tcl_GetMonotonicTime ||
        !tclStubsPtr->tcl_Sleep ||
        !tclStubsPtr->tcl_SleepMicroSeconds ||
        !tclStubsPtr->tcl_NewByteArrayObj ||
        !tclStubsPtr->tcl_SetByteArrayLength ||
        !tclStubsPtr->tcl_SetByteArrayObj ||
        !tclStubsPtr->tcl_AppendElement ||
        !tclStubsPtr->tcl_Concat ||
        !tclStubsPtr->tcl_DStringStartSublist ||
        !tclStubsPtr->tcl_DStringEndSublist ||
        !tclStubsPtr->tcl_DStringToObj ||
        !tclStubsPtr->tcl_GetHostName ||
        !tclStubsPtr->tcl_GetNameOfExecutable ||
        !tclStubsPtr->tcl_PutEnv ||
        !tclStubsPtr->tcl_GetCwd ||
        !tclStubsPtr->tcl_Chdir ||
        !tclStubsPtr->tcl_Access ||
        !tclStubsPtr->tcl_UtfBackslash ||
        !tclStubsPtr->tcl_UtfFindFirst ||
        !tclStubsPtr->tcl_UtfFindLast ||
        !tclStubsPtr->tcl_UtfToLower ||
        !tclStubsPtr->tcl_UtfToTitle ||
        !tclStubsPtr->tcl_UtfToUpper ||
        !tclStubsPtr->tcl_UniCharIsAlnum ||
        !tclStubsPtr->tcl_UniCharIsAlpha ||
        !tclStubsPtr->tcl_UniCharIsDigit ||
        !tclStubsPtr->tcl_UniCharIsLower ||
        !tclStubsPtr->tcl_UniCharIsSpace ||
        !tclStubsPtr->tcl_UniCharIsUpper ||
        !tclStubsPtr->tcl_UniCharIsWordChar ||
        !tclStubsPtr->tcl_UniCharIsControl ||
        !tclStubsPtr->tcl_UniCharIsGraph ||
        !tclStubsPtr->tcl_UniCharIsPrint ||
        !tclStubsPtr->tcl_UniCharIsPunct ||
        !tclStubsPtr->tcl_UniCharToUtfDString ||
        !tclStubsPtr->tcl_UtfToUniCharDString ||
        !tclStubsPtr->tcl_UtfCharComplete ||
        !tclStubsPtr->tcl_UtfNext ||
        !tclStubsPtr->tcl_UtfPrev ||
        !tclStubsPtr->tcl_UniCharLen ||
        !tclStubsPtr->tcl_UtfNcmp ||
        !tclStubsPtr->tcl_UtfNcasecmp) {
        fprintf(stderr, "extra public stub entries missing\n");
        return 2;
    }
    {
        Tcl_Time tm;
        tclStubsPtr->tcl_GetTime(&tm);
        if (tm.sec <= 0) {
            fprintf(stderr, "Tcl_GetTime direct call mismatch\n");
            return 2;
        }
        char ubuf[] = "aBc";
        if (tclStubsPtr->tcl_UtfToUpper(ubuf) != 3 ||
                strcmp(ubuf, "ABC") != 0) {
            fprintf(stderr, "Tcl_UtfToUpper direct call mismatch\n");
            return 2;
        }
    }
    if (tclStubsPtr->magic != TCL_STUB_MAGIC ||
        !tclStubsPtr->tcl_Alloc ||
        !tclStubsPtr->tcl_NewStringObj ||
        !tclStubsPtr->tcl_EvalEx ||
        !tclStubsPtr->tcl_ListObjGetElements ||
        !tclStubsPtr->tcl_PkgProvideEx ||
        !tclStubsPtr->tcl_PkgRequireEx ||
        !tclStubsPtr->tcl_PkgPresentEx ||
        !tclStubsPtr->tcl_CommandComplete ||
        !tclStubsPtr->tcl_EvalFile ||
        !tclStubsPtr->tcl_FSEvalFile ||
        !tclStubsPtr->tcl_GetVersion ||
        !tclStubsPtr->tcl_ExprBoolean ||
        !tclStubsPtr->tcl_ExprBooleanObj ||
        !tclStubsPtr->tcl_ExprDouble ||
        !tclStubsPtr->tcl_ExprDoubleObj ||
        !tclStubsPtr->tcl_ExprLong ||
        !tclStubsPtr->tcl_ExprLongObj ||
        !tclStubsPtr->tcl_ExprObj ||
        !tclStubsPtr->tcl_ExprString ||
        !tclStubsPtr->tcl_GetIntForIndex ||
        !tclStubsPtr->tcl_DictObjSize ||
        !tclStubsPtr->tcl_GetCharLength ||
        !tclStubsPtr->tcl_GetRange ||
        !tclStubsPtr->tcl_FetchInternalRep ||
        !tclStubsPtr->tcl_StoreInternalRep ||
        !tclStubsPtr->tcl_HasStringRep ||
        !tclStubsPtr->tcl_GetBool ||
        !tclStubsPtr->tcl_GetBoolFromObj ||
        !tclStubsPtr->tcl_AppendResult ||
        !tclStubsPtr->tcl_AppendStringsToObj ||
        !tclStubsPtr->tcl_AppendObjToObj ||
        !tclStubsPtr->tcl_AppendToObj ||
        !tclStubsPtr->tcl_SetWideIntObj ||
        !tclStubsPtr->tcl_DbNewWideIntObj ||
        !tclStubsPtr->tcl_ObjGetVar2 ||
        !tclStubsPtr->tcl_ObjSetVar2 ||
        !tclStubsPtr->tcl_UnsetVar2 ||
        !tclStubsPtr->tcl_CreateCommand ||
        !tclStubsPtr->tcl_DictObjPut ||
        !tclStubsPtr->tcl_DictObjGet ||
        !tclStubsPtr->tcl_DictObjRemove ||
        !tclStubsPtr->tcl_DStringInit ||
        !tclStubsPtr->tcl_DStringAppend ||
        !tclStubsPtr->tcl_DStringAppendElement ||
        !tclStubsPtr->tcl_DStringFree ||
        !tclStubsPtr->tcl_DStringSetLength ||
        !tclStubsPtr->tcl_DStringResult ||
        !tclStubsPtr->tcl_DStringGetResult ||
        !tclStubsPtr->tcl_SplitList ||
        !tclStubsPtr->tcl_Merge ||
        !tclStubsPtr->tcl_StringCaseMatch ||
        !tclStubsPtr->tcl_GetIndexFromObjStruct ||
        !tclStubsPtr->tcl_NewDictObj ||
        !tclStubsPtr->tcl_IsEmpty ||
        !tclStubsPtr->tcl_GetBytesFromObj ||
        !tclStubsPtr->tcl_GetUniChar ||
        !tclStubsPtr->tcl_UtfToUniChar ||
        !tclStubsPtr->tcl_UniCharToUtf ||
        !tclStubsPtr->tcl_NumUtfChars ||
        !tclStubsPtr->tcl_UtfAtIndex) {
        fprintf(stderr, "TclStubs table entries missing\n");
        return 2;
    }
    {
        Tcl_Obj *so = tclStubsPtr->tcl_NewStringObj("stub-table", -1);
        Tcl_Size slen = 0;
        char *sp = tclStubsPtr->tcl_GetStringFromObj(so, &slen);
        if (!sp || slen != 10 || strcmp(sp, "stub-table") != 0) {
            fprintf(stderr, "TclStubs NewStringObj roundtrip failed\n");
            return 1;
        }
        int src = tclStubsPtr->tcl_EvalEx(interp, "expr {6 * 7}", -1, 0);
        const char *sr = tclStubsPtr->tcl_GetStringFromObj(
                tclStubsPtr->tcl_GetObjResult(interp), NULL);
        if (src != TCL_OK || !sr || strcmp(sr, "42") != 0) {
            fprintf(stderr, "TclStubs EvalEx failed: rc=%d result=%s\n", src, sr);
            return 1;
        }
    }

    /* 真实 dlopen 后端：Tcl `load`/`unload` 命令经 rtcl-vm 钩子进入
       rtcl-capi 的装载器（路径 + 显式 Init prefix）。 */
    {
        char script[1024];
        snprintf(script, sizeof(script), "load {%s} Sample", argv[1]);
        int lrc = Tcl_EvalEx(interp, script, -1, 0);
        if (lrc != TCL_OK) {
            fprintf(stderr, "FAIL load command: rc=%d msg=[%s]\n", lrc,
                    Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL));
            failures++;
        } else {
            expect_str(interp, "csample sum 1 2", "3");
            snprintf(script, sizeof(script), "unload {%s} Sample", argv[1]);
            if (Tcl_EvalEx(interp, script, -1, 0) != TCL_OK) {
                fprintf(stderr, "FAIL unload command: msg=[%s]\n",
                        Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL));
                failures++;
            }
            expect_str(interp, "llength [info commands csample]", "0");
            snprintf(script, sizeof(script), "load {%s} Sample", argv[1]);
            if (Tcl_EvalEx(interp, script, -1, 0) != TCL_OK) {
                fprintf(stderr, "FAIL reload command: msg=[%s]\n",
                        Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL));
                failures++;
            } else {
                expect_str(interp, "csample sum 2 3", "5");
            }
        }
    }

    void *ext = dlopen(argv[1], RTLD_NOW);
    if (!ext) {
        fprintf(stderr, "dlopen failed: %s\n", dlerror());
        return 1;
    }
    InitFn init = (InitFn)dlsym(ext, "Sample_Init");
    if (!init || init(interp) != TCL_OK) {
        fprintf(stderr, "Sample_Init failed\n");
        return 1;
    }

    expect_str(interp, "expr {40 + 2}", "42");
    expect_str(interp, "csample sum 20 22", "42");
    expect_str(interp, "csample list a {b c} d", "a {b c} d");
    expect_str(interp, "set v 41; csample getvar v", "41");
    expect_str(interp, "csample setvar w hello; set w", "hello");
    expect_str(interp, "set t [csample typed]; set t", "custom-ok");
    expect_str(interp, "string length [csample typed]", "9");
    expect_str(interp, "csample api", "api-ok");
    expect_str(interp, "cstrsum 20 22", "42");

    int rc = Tcl_EvalEx(interp, "csample nope", -1, 0);
    if (rc != TCL_ERROR || !strstr(Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL), "unknown csample")) {
        fprintf(stderr, "FAIL error propagation: rc=%d msg=[%s]\n",
                rc, Tcl_GetStringFromObj(Tcl_GetObjResult(interp), NULL));
        failures++;
    }


    /* Tcl_Channel 核心子集：open/write/seek/read/gets/tell/close。 */
    {
        const char *path = "/tmp/rtcl_capi_chan.txt";
        Tcl_Channel w = Tcl_OpenFileChannel(interp, path, "w+", 0644);
        if (!w || strcmp(Tcl_GetChannelName(w), "stdout") == 0) {
            fprintf(stderr, "FAIL Tcl_OpenFileChannel\n");
            failures++;
        } else {
            if (Tcl_Write(w, "hello\nworld", 11) != 11) {
                fprintf(stderr, "FAIL Tcl_Write\n");
                failures++;
            }
            if (Tcl_Flush(w) != TCL_OK) {
                fprintf(stderr, "FAIL Tcl_Flush\n");
                failures++;
            }
            if (Tcl_Seek(w, 0, 0) != 0) {
                fprintf(stderr, "FAIL Tcl_Seek pos (%lld)\n",
                        (long long)Tcl_Seek(w, 0, 0));
                failures++;
            }
            char buf[16] = {0};
            if (Tcl_Read(w, buf, 5) != 5 || memcmp(buf, "hello", 5) != 0) {
                fprintf(stderr, "FAIL Tcl_Read got=[%.*s]\n", 8, buf);
                failures++;
            }
            /* 行内剩余部分为空（换行紧跟 hello）。 */
            Tcl_DString ds;
            Tcl_DStringInit(&ds);
            (void)Tcl_Gets(w, &ds);
            if (strcmp(Tcl_DStringValue(&ds), "") != 0) {
                fprintf(stderr, "FAIL Tcl_Gets(line rest) got=[%s]\n",
                        Tcl_DStringValue(&ds));
                failures++;
            }
            Tcl_DStringFree(&ds);
            if (Tcl_Seek(w, 6, 0) != 6) {
                fprintf(stderr, "FAIL Tcl_Seek 6\n");
                failures++;
            }
            Tcl_DStringInit(&ds);
            (void)Tcl_Gets(w, &ds);
            if (strcmp(Tcl_DStringValue(&ds), "world") != 0) {
                fprintf(stderr, "FAIL Tcl_Gets got=[%s]\n", Tcl_DStringValue(&ds));
                failures++;
            }
            Tcl_DStringFree(&ds);
            if (Tcl_Tell(w) != 11) {
                fprintf(stderr, "FAIL Tcl_Tell (%lld)\n",
                        (long long)Tcl_Tell(w));
                failures++;
            }
            if (Tcl_Eof(w) != 1) {
                fprintf(stderr, "FAIL Tcl_Eof\n");
                failures++;
            }
            if (Tcl_Close(interp, w) != TCL_OK) {
                fprintf(stderr, "FAIL Tcl_Close\n");
                failures++;
            }
            remove(path);
        }
        int mode = 0;
        Tcl_Channel out = Tcl_GetChannel(interp, "stdout", &mode);
        if (!out || !(mode & TCL_WRITABLE) ||
            strcmp(Tcl_GetChannelName(out), "stdout") != 0 ||
            !(Tcl_GetChannelMode(out) & TCL_WRITABLE) ||
            !Tcl_GetStdChannel(TCL_STDERR)) {
            fprintf(stderr, "FAIL std channels (mode=%d)\n", mode);
            failures++;
        }
    }


    /* Tcl_DoOneEvent：after 0 定时器经单步事件泵派发。 */
    {
        if (Tcl_EvalEx(interp, "after 0 {set ::ev_fired 1}", -1, 0) != TCL_OK) {
            fprintf(stderr, "FAIL after scheduling\n");
            failures++;
        }
        int fired = 0;
        for (int i = 0; i < 50 && fired == 0; i++) {
            fired = Tcl_DoOneEvent(0);
            if (!fired) {
                struct timespec ts = {0, 1000000};
                nanosleep(&ts, NULL);
            }
        }
        expect_str(interp, "set ::ev_fired", "1");
        if (fired == 0) {
            fprintf(stderr, "FAIL Tcl_DoOneEvent fired=0\n");
            failures++;
        }
    }


    /* 自定义通道：Tcl_CreateChannel + 驱动回调。 */
    {
        MemChan *m = (MemChan *)calloc(1, sizeof(MemChan));
        Tcl_Channel mc = Tcl_CreateChannel(&mem_type, "mychan", m,
                TCL_READABLE | TCL_WRITABLE);
        if (!mc || Tcl_GetChannelType(mc) != &mem_type ||
            Tcl_GetChannelInstanceData(mc) != m ||
            strcmp(Tcl_ChannelName(Tcl_GetChannelType(mc)), "memchan") != 0) {
            fprintf(stderr, "FAIL Tcl_CreateChannel metadata\n");
            failures++;
        } else {
            if (Tcl_Write(mc, "abc", 3) != 3 || Tcl_Flush(mc) != TCL_OK ||
                Tcl_Seek(mc, 0, 0) != 0) {
                fprintf(stderr, "FAIL custom channel write/seek\n");
                failures++;
            } else {
                char b[8] = {0};
                if (Tcl_Read(mc, b, 3) != 3 || memcmp(b, "abc", 3) != 0) {
                    fprintf(stderr, "FAIL custom channel read [%.*s]\n", 4, b);
                    failures++;
                }
            }
            Tcl_Close(interp, mc);
            if (!m->closed) {
                fprintf(stderr, "FAIL custom channel closeProc\n");
                failures++;
            }
        }
        free(m);
    }

    Tcl_DeleteInterp(interp);
    dlclose(ext);
    if (failures) {
        fprintf(stderr, "C ABI smoke: %d failure(s)\n", failures);
        return 1;
    }
    printf("C ABI smoke: all passed (Tcl_Obj=%zu, Tcl_ObjType=%zu)\n",
            sizeof(Tcl_Obj), sizeof(Tcl_ObjType));
    return 0;
}
