#include "tcl.h"
#include <dlfcn.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>

typedef int (*InitFn)(Tcl_Interp *);

static int failures = 0;
static void expect_str(Tcl_Interp *interp, const char *script, const char *want) {
    int rc = Tcl_Eval(interp, script);
    const char *got = Tcl_GetStringResult(interp);
    if (rc != TCL_OK || strcmp(got, want) != 0) {
        fprintf(stderr, "FAIL [%s]: rc=%d got=[%s] want=[%s]\n",
                script, rc, got ? got : "(null)", want);
        failures++;
    }
}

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

    int rc = Tcl_Eval(interp, "csample nope");
    if (rc != TCL_ERROR || !strstr(Tcl_GetStringResult(interp), "unknown csample")) {
        fprintf(stderr, "FAIL error propagation: rc=%d msg=[%s]\n",
                rc, Tcl_GetStringResult(interp));
        failures++;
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
