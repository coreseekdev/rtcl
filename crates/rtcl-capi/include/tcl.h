/*
 * tcl.h - prototype Tcl 9.1 compatible C API surface for rtcl-capi.
 *
 * This is a prototype subset: the Tcl_Obj / Tcl_ObjInternalRep / Tcl_ObjType
 * layouts follow Tcl 9.1 (generic/tcl.h), and the exported functions below
 * are implemented by rtcl-capi over the Rust interpreter.
 */
#ifndef RTCL_CAPI_TCL_H
#define RTCL_CAPI_TCL_H

#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef ptrdiff_t Tcl_Size;
typedef int64_t Tcl_WideInt;
typedef struct Tcl_Interp Tcl_Interp;
typedef struct Tcl_Obj Tcl_Obj;
typedef struct Tcl_ObjType Tcl_ObjType;
typedef void *Tcl_Command;

#define TCL_OK 0
#define TCL_ERROR 1
#define TCL_RETURN 2
#define TCL_BREAK 3
#define TCL_CONTINUE 4

#define TCL_MAJOR_VERSION 9
#define TCL_MINOR_VERSION 1
#define TCL_PATCH_LEVEL "9.1.0"

#define TCL_GLOBAL_ONLY 1
#define TCL_NAMESPACE_ONLY 2
#define TCL_APPEND_VALUE 4
#define TCL_LIST_ELEMENT 8
#define TCL_TRACE_READS 16
#define TCL_TRACE_WRITES 32
#define TCL_TRACE_UNSETS 64
#define TCL_LEAVE_ERR_MSG 512

#define TCL_STATIC ((Tcl_FreeProc *) 0)
#define TCL_VOLATILE ((Tcl_FreeProc *) 1)
#define TCL_DYNAMIC ((Tcl_FreeProc *) 3)

typedef void (Tcl_FreeInternalRepProc) (Tcl_Obj *objPtr);
typedef void (Tcl_DupInternalRepProc) (Tcl_Obj *srcPtr, Tcl_Obj *dupPtr);
typedef void (Tcl_UpdateStringProc) (Tcl_Obj *objPtr);
typedef int (Tcl_SetFromAnyProc) (Tcl_Interp *interp, Tcl_Obj *objPtr);
typedef void (Tcl_FreeProc) (void *blockPtr);
typedef int (Tcl_ObjCmdProc) (void *clientData, Tcl_Interp *interp,
        int objc, Tcl_Obj *const objv[]);
typedef void (Tcl_CmdDeleteProc) (void *clientData);

typedef Tcl_Size (Tcl_ObjTypeLengthProc) (Tcl_Obj *listPtr);
typedef int (Tcl_ObjTypeIndexProc) (Tcl_Interp *interp, Tcl_Obj *listPtr,
        Tcl_Size index, Tcl_Obj **elemObj);
typedef int (Tcl_ObjTypeSliceProc) (Tcl_Interp *interp, Tcl_Obj *listPtr,
        Tcl_Size fromIdx, Tcl_Size toIdx, Tcl_Obj **newObjPtr);
typedef int (Tcl_ObjTypeReverseProc) (Tcl_Interp *interp,
        Tcl_Obj *listPtr, Tcl_Obj **newObjPtr);
typedef int (Tcl_ObjTypeGetElements) (Tcl_Interp *interp,
        Tcl_Obj *listPtr, Tcl_Size *objcptr, Tcl_Obj ***objvptr);
typedef Tcl_Obj *(Tcl_ObjTypeSetElement) (Tcl_Interp *interp,
        Tcl_Obj *listPtr, Tcl_Size indexCount,
        Tcl_Obj *const indexArray[], Tcl_Obj *valueObj);
typedef int (Tcl_ObjTypeReplaceProc) (Tcl_Interp *interp,
        Tcl_Obj *listObj, Tcl_Size first, Tcl_Size numToDelete,
        Tcl_Size numToInsert, Tcl_Obj *const insertObjs[]);
typedef int (Tcl_ObjTypeInOperatorProc) (Tcl_Interp *interp,
        Tcl_Obj *valueObj, Tcl_Obj *listObj, int *boolResult);

typedef struct Tcl_ObjType {
    const char *name;
    Tcl_FreeInternalRepProc *freeIntRepProc;
    Tcl_DupInternalRepProc *dupIntRepProc;
    Tcl_UpdateStringProc *updateStringProc;
    Tcl_SetFromAnyProc *setFromAnyProc;
    size_t version;
    Tcl_ObjTypeLengthProc *lengthProc;
    Tcl_ObjTypeIndexProc *indexProc;
    Tcl_ObjTypeSliceProc *sliceProc;
    Tcl_ObjTypeReverseProc *reverseProc;
    Tcl_ObjTypeGetElements *getElementsProc;
    Tcl_ObjTypeSetElement *setElementProc;
    Tcl_ObjTypeReplaceProc *replaceProc;
    Tcl_ObjTypeInOperatorProc *inOperProc;
} Tcl_ObjType;

typedef union Tcl_ObjInternalRep {
    long longValue;
    double doubleValue;
    void *otherValuePtr;
    Tcl_WideInt wideValue;
    struct { void *ptr1; void *ptr2; } twoPtrValue;
    struct { void *ptr; unsigned long value; } ptrAndLongRep;
    struct { void *ptr; Tcl_Size size; } ptrAndSize;
} Tcl_ObjInternalRep;

typedef struct Tcl_Obj {
    Tcl_Size refCount;
    char *bytes;
    Tcl_Size length;
    const Tcl_ObjType *typePtr;
    Tcl_ObjInternalRep internalRep;
} Tcl_Obj;

/* memory */
void *Tcl_Alloc(size_t size);
void Tcl_Free(void *ptr);
void *Tcl_Realloc(void *ptr, size_t size);

/* interp / eval / result */
Tcl_Interp *Tcl_CreateInterp(void);
void Tcl_DeleteInterp(Tcl_Interp *interp);
int Tcl_Eval(Tcl_Interp *interp, const char *script);
int Tcl_EvalEx(Tcl_Interp *interp, const char *script,
        Tcl_Size numBytes, int flags);
int Tcl_EvalObj(Tcl_Interp *interp, Tcl_Obj *objPtr);
int Tcl_EvalObjEx(Tcl_Interp *interp, Tcl_Obj *objPtr, int flags);
void Tcl_SetObjResult(Tcl_Interp *interp, Tcl_Obj *resultObjPtr);
Tcl_Obj *Tcl_GetObjResult(Tcl_Interp *interp);
void Tcl_SetResult(Tcl_Interp *interp, char *result,
        Tcl_FreeProc *freeProc);
const char *Tcl_GetStringResult(Tcl_Interp *interp);
void Tcl_ResetResult(Tcl_Interp *interp);

/* Tcl_Obj */
void TclFreeObj(Tcl_Obj *objPtr);
void Tcl_IncrRefCount(Tcl_Obj *objPtr);
void Tcl_DecrRefCount(Tcl_Obj *objPtr);
int Tcl_IsShared(Tcl_Obj *objPtr);
Tcl_Obj *Tcl_NewObj(void);
Tcl_Obj *Tcl_NewStringObj(const char *bytes, Tcl_Size length);
Tcl_Obj *Tcl_NewIntObj(int value);
Tcl_Obj *Tcl_NewWideIntObj(Tcl_WideInt value);
Tcl_Obj *Tcl_NewDoubleObj(double value);
Tcl_Obj *Tcl_NewBooleanObj(int value);
Tcl_Obj *Tcl_NewListObj(Tcl_Size objc, Tcl_Obj *const objv[]);
Tcl_Obj *Tcl_DuplicateObj(Tcl_Obj *objPtr);
void Tcl_InvalidateStringRep(Tcl_Obj *objPtr);
char *Tcl_GetString(Tcl_Obj *objPtr);
char *Tcl_GetStringFromObj(Tcl_Obj *objPtr, Tcl_Size *lengthPtr);
int Tcl_GetIntFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr, int *intPtr);
int Tcl_GetLongFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr, long *longPtr);
int Tcl_GetWideIntFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr,
        Tcl_WideInt *widePtr);
int Tcl_GetDoubleFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr,
        double *doublePtr);
int Tcl_GetBooleanFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr,
        int *boolPtr);
int Tcl_GetInt(Tcl_Interp *interp, const char *src, int *intPtr);
int Tcl_GetDouble(Tcl_Interp *interp, const char *src, double *doublePtr);
int Tcl_GetBoolean(Tcl_Interp *interp, const char *src, int *boolPtr);

/* list */
int Tcl_ListObjLength(Tcl_Interp *interp, Tcl_Obj *listPtr,
        Tcl_Size *lengthPtr);
int Tcl_ListObjGetElements(Tcl_Interp *interp, Tcl_Obj *listPtr,
        Tcl_Size *objcPtr, Tcl_Obj ***objvPtr);
int Tcl_ListObjAppendElement(Tcl_Interp *interp, Tcl_Obj *listPtr,
        Tcl_Obj *objPtr);

/* commands */
Tcl_Command Tcl_CreateObjCommand(Tcl_Interp *interp, const char *cmdName,
        Tcl_ObjCmdProc *proc, void *clientData,
        Tcl_CmdDeleteProc *deleteProc);
int Tcl_DeleteCommand(Tcl_Interp *interp, const char *cmdName);

/* variables */
Tcl_Obj *Tcl_GetVar2Ex(Tcl_Interp *interp, const char *part1,
        const char *part2, int flags);
Tcl_Obj *Tcl_SetVar2Ex(Tcl_Interp *interp, const char *part1,
        const char *part2, Tcl_Obj *newValuePtr, int flags);
const char *Tcl_GetVar2(Tcl_Interp *interp, const char *part1,
        const char *part2, int flags);
const char *Tcl_SetVar2(Tcl_Interp *interp, const char *part1,
        const char *part2, const char *newValue, int flags);
const char *Tcl_GetVar(Tcl_Interp *interp, const char *varName, int flags);
const char *Tcl_SetVar(Tcl_Interp *interp, const char *varName,
        const char *newValue, int flags);

/* object types */
void Tcl_RegisterObjType(const Tcl_ObjType *typePtr);
const Tcl_ObjType *Tcl_GetObjType(const char *typeName);

/* extended object/list APIs implemented by the prototype */
void Tcl_AppendToObj(Tcl_Obj *objPtr, const char *bytes, Tcl_Size length);
Tcl_Obj *Tcl_ConcatObj(Tcl_Size objc, Tcl_Obj *const objv[]);
void Tcl_SetStringObj(Tcl_Obj *objPtr, const char *bytes, Tcl_Size length);
void Tcl_SetDoubleObj(Tcl_Obj *objPtr, double doubleValue);
void Tcl_SetListObj(Tcl_Obj *objPtr, Tcl_Size objc, Tcl_Obj *const objv[]);
void Tcl_SetObjLength(Tcl_Obj *objPtr, Tcl_Size length);
int Tcl_ListObjAppendList(Tcl_Interp *interp, Tcl_Obj *listPtr,
        Tcl_Obj *elemListPtr);
int Tcl_ListObjIndex(Tcl_Interp *interp, Tcl_Obj *listPtr,
        Tcl_Size index, Tcl_Obj **objPtrPtr);
int Tcl_ListObjReplace(Tcl_Interp *interp, Tcl_Obj *listPtr,
        Tcl_Size first, Tcl_Size count, Tcl_Size objc,
        Tcl_Obj *const objv[]);
int Tcl_EvalObjv(Tcl_Interp *interp, Tcl_Size objc,
        Tcl_Obj *const objv[], int flags);
void *Tcl_DbCkalloc(size_t size, const char *file, int line);
void Tcl_DbCkfree(void *ptr, const char *file, int line);
void *Tcl_DbCkrealloc(void *ptr, size_t size, const char *file, int line);
void Tcl_DbDecrRefCount(Tcl_Obj *objPtr, const char *file, int line);
void Tcl_DbIncrRefCount(Tcl_Obj *objPtr, const char *file, int line);
int Tcl_DbIsShared(Tcl_Obj *objPtr, const char *file, int line);
Tcl_Obj *Tcl_DbNewObj(const char *file, int line);
Tcl_Obj *Tcl_DbNewStringObj(const char *bytes, Tcl_Size length,
        const char *file, int line);
Tcl_Obj *Tcl_DbNewDoubleObj(double doubleValue, const char *file, int line);
Tcl_Obj *Tcl_DbNewListObj(Tcl_Size objc, Tcl_Obj *const *objv,
        const char *file, int line);

/* complete Tcl 9.1 TclStubs table layout */
#include "tclStubs.h"

#ifdef __cplusplus
}
#endif

#endif
