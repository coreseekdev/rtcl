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
typedef struct Tcl_Namespace_ Tcl_Namespace;

#define TCL_OK 0
#define TCL_ERROR 1
#define TCL_RETURN 2
#define TCL_BREAK 3
#define TCL_CONTINUE 4
#define TCL_EVAL_GLOBAL 0x020000
#define TCL_NULL_OK 32
#define TCL_INDEX_NONE ((Tcl_Size) -1)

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
typedef void (Tcl_CloseProc) (void *data);
typedef int (Tcl_ObjCmdProc) (void *clientData, Tcl_Interp *interp,
        int objc, Tcl_Obj *const objv[]);
typedef int (Tcl_CmdProc) (void *clientData, Tcl_Interp *interp,
        int argc, const char *argv[]);
typedef void (Tcl_CmdDeleteProc) (void *clientData);
typedef int (Tcl_ObjCmdProc2) (void *clientData, Tcl_Interp *interp,
        Tcl_Size objc, struct Tcl_Obj *const objv[]);
typedef struct {
    int isNativeObjectProc;
    Tcl_ObjCmdProc *objProc;
    void *objClientData;
    Tcl_CmdProc *proc;
    void *clientData;
    Tcl_CmdDeleteProc *deleteProc;
    void *deleteData;
    Tcl_Namespace *namespacePtr;
    Tcl_ObjCmdProc2 *objProc2;
    void *objClientData2;
} Tcl_CmdInfo;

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

/* hash table public ABI (Tcl 9.1) */
#define TCL_SMALL_HASH_TABLE 4
#define TCL_STRING_KEYS 0
#define TCL_ONE_WORD_KEYS 1
#define TCL_CUSTOM_TYPE_KEYS (-2)
#define TCL_CUSTOM_PTR_KEYS (-1)
#define TCL_HASH_KEY_RANDOMIZE_HASH 0x1
#define TCL_HASH_KEY_SYSTEM_HASH 0x2
#define TCL_HASH_KEY_DIRECT_COMPARE 0x4
#define TCL_HASH_KEY_TYPE_VERSION 1

typedef struct Tcl_HashKeyType Tcl_HashKeyType;
typedef struct Tcl_HashTable Tcl_HashTable;
typedef struct Tcl_HashEntry Tcl_HashEntry;

typedef size_t (Tcl_HashKeyProc) (Tcl_HashTable *tablePtr, void *keyPtr);
typedef int (Tcl_CompareHashKeysProc) (void *keyPtr, Tcl_HashEntry *hPtr);
typedef Tcl_HashEntry *(Tcl_AllocHashEntryProc) (Tcl_HashTable *tablePtr,
        void *keyPtr);
typedef void (Tcl_FreeHashEntryProc) (Tcl_HashEntry *hPtr);

struct Tcl_HashKeyType {
    int version;
    int flags;
    Tcl_HashKeyProc *hashKeyProc;
    Tcl_CompareHashKeysProc *compareKeysProc;
    Tcl_AllocHashEntryProc *allocEntryProc;
    Tcl_FreeHashEntryProc *freeEntryProc;
};

struct Tcl_HashEntry {
    Tcl_HashEntry *nextPtr;
    Tcl_HashTable *tablePtr;
    size_t hash;
    void *clientData;
    union {
        char *oneWordValue;
        Tcl_Obj *objPtr;
        int words[1];
        char string[1];
    } key;
};

struct Tcl_HashTable {
    Tcl_HashEntry **buckets;
    Tcl_HashEntry *staticBuckets[TCL_SMALL_HASH_TABLE];
    Tcl_Size numBuckets;
    Tcl_Size numEntries;
    Tcl_Size rebuildSize;
    size_t mask;
    int downShift;
    int keyType;
#ifndef TCL_NO_DEPRECATED
    Tcl_HashEntry *(*findProc) (Tcl_HashTable *tablePtr, const char *key);
#else
    void *unUsed;
#endif
    Tcl_HashEntry *(*createProc) (Tcl_HashTable *tablePtr, const char *key,
            int *newPtr);
    const Tcl_HashKeyType *typePtr;
};

typedef struct Tcl_HashSearch {
    Tcl_HashTable *tablePtr;
    Tcl_Size nextIndex;
    Tcl_HashEntry *nextEntryPtr;
} Tcl_HashSearch;

#define Tcl_GetHashValue(h) ((h)->clientData)
#define Tcl_SetHashValue(h, value) ((h)->clientData = (void *)(value))
#define Tcl_GetHashKey(tablePtr, h) \
    ((void *) (((tablePtr)->keyType == TCL_ONE_WORD_KEYS || \
            (tablePtr)->keyType == TCL_CUSTOM_PTR_KEYS) \
        ? (h)->key.oneWordValue : (h)->key.string))
#define Tcl_FindHashEntry(tablePtr, key) \
    (*((tablePtr)->createProc))(tablePtr, (const char *)(key), (int *)-1)
#define Tcl_AttemptCreateHashEntry(tablePtr, key, newPtr) \
    (*((tablePtr)->createProc))(tablePtr, (const char *)(key), newPtr)

typedef struct Tcl_Dict_ *Tcl_Dict;
typedef struct {
    void *next;
    size_t epoch;
    Tcl_Dict dictionaryPtr;
} Tcl_DictSearch;

typedef int Tcl_UniChar;

#define TCL_DSTRING_STATIC_SIZE 200
typedef struct Tcl_DString {
    char *string;
    Tcl_Size length;
    Tcl_Size spaceAvl;
    char staticSpace[TCL_DSTRING_STATIC_SIZE];
} Tcl_DString;
#define Tcl_DStringLength(dsPtr) ((dsPtr)->length)
#define Tcl_DStringValue(dsPtr) ((dsPtr)->string)

typedef struct Tcl_Time {
    long long sec;
    long usec;
} Tcl_Time;

#define TCL_EXACT 1
#define TCL_INDEX_TEMP_TABLE 64

/* memory */
void *Tcl_Alloc(size_t size);
void Tcl_Free(void *ptr);
void *Tcl_Realloc(void *ptr, size_t size);

/* interp / eval / result */
Tcl_Interp *Tcl_CreateInterp(void);
void Tcl_DeleteInterp(Tcl_Interp *interp);
int Tcl_EvalEx(Tcl_Interp *interp, const char *script,
        Tcl_Size numBytes, int flags);
int Tcl_EvalObjEx(Tcl_Interp *interp, Tcl_Obj *objPtr, int flags);
void Tcl_SetObjResult(Tcl_Interp *interp, Tcl_Obj *resultObjPtr);
Tcl_Obj *Tcl_GetObjResult(Tcl_Interp *interp);
void Tcl_ResetResult(Tcl_Interp *interp);
void Tcl_SetErrorCode(Tcl_Interp *interp, ...);
void Tcl_SetObjErrorCode(Tcl_Interp *interp, Tcl_Obj *errorObjPtr);
void Tcl_AppendObjToErrorInfo(Tcl_Interp *interp, Tcl_Obj *objPtr);
int Tcl_SetReturnOptions(Tcl_Interp *interp, Tcl_Obj *options);
Tcl_Obj *Tcl_GetReturnOptions(Tcl_Interp *interp, int result);
int Tcl_GetErrorLine(Tcl_Interp *interp);
void Tcl_SetErrorLine(Tcl_Interp *interp, int lineNum);
#define Tcl_AddErrorInfo(interp, message) \
    Tcl_AppendObjToErrorInfo((interp), Tcl_NewStringObj((message), -1))
#define Tcl_AddObjErrorInfo(interp, message, length) \
    Tcl_AppendObjToErrorInfo((interp), Tcl_NewStringObj((message), (length)))

/* Tcl_Obj */
void TclFreeObj(Tcl_Obj *objPtr);
void Tcl_IncrRefCount(Tcl_Obj *objPtr);
void Tcl_DecrRefCount(Tcl_Obj *objPtr);
int Tcl_IsShared(Tcl_Obj *objPtr);
Tcl_Obj *Tcl_NewObj(void);
Tcl_Obj *Tcl_NewStringObj(const char *bytes, Tcl_Size length);
Tcl_Obj *Tcl_NewWideIntObj(Tcl_WideInt value);
Tcl_Obj *Tcl_NewDoubleObj(double value);
Tcl_Obj *Tcl_NewListObj(Tcl_Size objc, Tcl_Obj *const objv[]);
Tcl_Obj *Tcl_DuplicateObj(Tcl_Obj *objPtr);
void Tcl_InvalidateStringRep(Tcl_Obj *objPtr);
char *Tcl_GetStringFromObj(Tcl_Obj *objPtr, Tcl_Size *lengthPtr);
int Tcl_GetIntFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr, int *intPtr);
int Tcl_GetLongFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr, long *longPtr);
int Tcl_GetWideIntFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr,
        Tcl_WideInt *widePtr);
int Tcl_GetDoubleFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr,
        double *doublePtr);
int Tcl_GetInt(Tcl_Interp *interp, const char *src, int *intPtr);
int Tcl_GetDouble(Tcl_Interp *interp, const char *src, double *doublePtr);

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

/* package / completion / file / version / expression / dict / string APIs */
int Tcl_PkgProvideEx(Tcl_Interp *interp, const char *name,
        const char *version, const void *clientData);
const char *Tcl_PkgRequireEx(Tcl_Interp *interp, const char *name,
        const char *version, int exact, void *clientDataPtr);
const char *Tcl_PkgPresentEx(Tcl_Interp *interp, const char *name,
        const char *version, int exact, void *clientDataPtr);
int Tcl_CommandComplete(const char *cmd);
int Tcl_EvalFile(Tcl_Interp *interp, const char *fileName);
int Tcl_FSEvalFile(Tcl_Interp *interp, Tcl_Obj *fileName);
void Tcl_GetVersion(int *major, int *minor, int *patchLevel, int *type);
int Tcl_ExprBoolean(Tcl_Interp *interp, const char *expr, int *ptr);
int Tcl_ExprBooleanObj(Tcl_Interp *interp, Tcl_Obj *objPtr, int *ptr);
int Tcl_ExprDouble(Tcl_Interp *interp, const char *expr, double *ptr);
int Tcl_ExprDoubleObj(Tcl_Interp *interp, Tcl_Obj *objPtr, double *ptr);
int Tcl_ExprLong(Tcl_Interp *interp, const char *expr, long *ptr);
int Tcl_ExprLongObj(Tcl_Interp *interp, Tcl_Obj *objPtr, long *ptr);
int Tcl_ExprObj(Tcl_Interp *interp, Tcl_Obj *objPtr,
        Tcl_Obj **resultPtrPtr);
int Tcl_ExprString(Tcl_Interp *interp, const char *expr);
int Tcl_GetIntForIndex(Tcl_Interp *interp, Tcl_Obj *objPtr,
        Tcl_Size endValue, Tcl_Size *indexPtr);
int Tcl_DictObjSize(Tcl_Interp *interp, Tcl_Obj *dictPtr,
        Tcl_Size *sizePtr);
Tcl_Size Tcl_GetCharLength(Tcl_Obj *objPtr);
Tcl_Obj *Tcl_GetRange(Tcl_Obj *objPtr, Tcl_Size first, Tcl_Size last);
void Tcl_StoreInternalRep(Tcl_Obj *objPtr, const Tcl_ObjType *typePtr,
        const Tcl_ObjInternalRep *irPtr);
Tcl_ObjInternalRep *Tcl_FetchInternalRep(Tcl_Obj *objPtr,
        const Tcl_ObjType *typePtr);
int Tcl_HasStringRep(Tcl_Obj *objPtr);

/* bool / append / legacy command / obj-var / dict APIs */
int Tcl_GetBool(Tcl_Interp *interp, const char *src, int flags,
        char *charPtr);
int Tcl_GetBoolFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr, int flags,
        char *charPtr);
void Tcl_AppendResult(Tcl_Interp *interp, ...);
void Tcl_AppendStringsToObj(Tcl_Obj *objPtr, ...);
void Tcl_AppendObjToObj(Tcl_Obj *objPtr, Tcl_Obj *appendObjPtr);
void Tcl_SetWideIntObj(Tcl_Obj *objPtr, Tcl_WideInt wideValue);
Tcl_Obj *Tcl_DbNewWideIntObj(Tcl_WideInt wideValue, const char *file,
        int line);
Tcl_Obj *Tcl_ObjGetVar2(Tcl_Interp *interp, Tcl_Obj *part1Ptr,
        Tcl_Obj *part2Ptr, int flags);
Tcl_Obj *Tcl_ObjSetVar2(Tcl_Interp *interp, Tcl_Obj *part1Ptr,
        Tcl_Obj *part2Ptr, Tcl_Obj *newValuePtr, int flags);
int Tcl_UnsetVar2(Tcl_Interp *interp, const char *part1,
        const char *part2, int flags);
Tcl_Command Tcl_CreateCommand(Tcl_Interp *interp, const char *cmdName,
        Tcl_CmdProc *proc, void *clientData,
        Tcl_CmdDeleteProc *deleteProc);
int Tcl_DeleteCommandFromToken(Tcl_Interp *interp, Tcl_Command command);
int Tcl_GetCommandInfo(Tcl_Interp *interp, const char *cmdName,
        Tcl_CmdInfo *infoPtr);
int Tcl_SetCommandInfo(Tcl_Interp *interp, const char *cmdName,
        const Tcl_CmdInfo *infoPtr);
const char *Tcl_GetCommandName(Tcl_Interp *interp, Tcl_Command command);
int Tcl_GetCommandInfoFromToken(Tcl_Command token, Tcl_CmdInfo *infoPtr);
int Tcl_SetCommandInfoFromToken(Tcl_Command token,
        const Tcl_CmdInfo *infoPtr);
Tcl_Command Tcl_FindCommand(Tcl_Interp *interp, const char *name,
        Tcl_Namespace *contextNsPtr, int flags);
Tcl_Command Tcl_GetCommandFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr);
void Tcl_GetCommandFullName(Tcl_Interp *interp, Tcl_Command command,
        Tcl_Obj *objPtr);
typedef void (Tcl_NamespaceDeleteProc) (void *clientData);
Tcl_Namespace *Tcl_CreateNamespace(Tcl_Interp *interp, const char *name,
        void *clientData, Tcl_NamespaceDeleteProc *deleteProc);
void Tcl_DeleteNamespace(Tcl_Namespace *nsPtr);
int Tcl_AppendExportList(Tcl_Interp *interp, Tcl_Namespace *nsPtr,
        Tcl_Obj *objPtr);
int Tcl_Export(Tcl_Interp *interp, Tcl_Namespace *nsPtr,
        const char *pattern, int resetListFirst);
int Tcl_Import(Tcl_Interp *interp, Tcl_Namespace *nsPtr,
        const char *pattern, int allowOverwrite);
int Tcl_ForgetImport(Tcl_Interp *interp, Tcl_Namespace *nsPtr,
        const char *pattern);
Tcl_Namespace *Tcl_GetCurrentNamespace(Tcl_Interp *interp);
Tcl_Namespace *Tcl_GetGlobalNamespace(Tcl_Interp *interp);
Tcl_Namespace *Tcl_FindNamespace(Tcl_Interp *interp, const char *name,
        Tcl_Namespace *contextNsPtr, int flags);
typedef void *Tcl_Channel;
#define RTCL_CAPI_CHANNEL_TYPES 1
typedef void *Tcl_ChannelTypeVersion;
#define TCL_CHANNEL_VERSION_2 ((Tcl_ChannelTypeVersion) 2)
#define TCL_CHANNEL_VERSION_3 ((Tcl_ChannelTypeVersion) 3)
#define TCL_CHANNEL_VERSION_4 ((Tcl_ChannelTypeVersion) 4)
#define TCL_CHANNEL_VERSION_5 ((Tcl_ChannelTypeVersion) 5)
typedef int (Tcl_DriverBlockModeProc) (void *instanceData, int mode);
typedef int (Tcl_DriverClose2Proc) (void *instanceData,
        Tcl_Interp *interp, int flags);
typedef int (Tcl_DriverInputProc) (void *instanceData, char *buf,
        int toRead, int *errorCodePtr);
typedef int (Tcl_DriverOutputProc) (void *instanceData, const char *buf,
        int toWrite, int *errorCodePtr);
typedef int (Tcl_DriverSetOptionProc) (void *instanceData,
        Tcl_Interp *interp, const char *optionName, const char *value);
typedef int (Tcl_DriverGetOptionProc) (void *instanceData,
        Tcl_Interp *interp, const char *optionName, Tcl_DString *dsPtr);
typedef void (Tcl_DriverWatchProc) (void *instanceData, int mask);
typedef int (Tcl_DriverGetHandleProc) (void *instanceData, int direction,
        void **handlePtr);
typedef int (Tcl_DriverFlushProc) (void *instanceData);
typedef int (Tcl_DriverHandlerProc) (void *instanceData, int interestMask);
typedef long long (Tcl_DriverWideSeekProc) (void *instanceData,
        long long offset, int mode, int *errorCodePtr);
typedef void (Tcl_DriverThreadActionProc) (void *instanceData, int action);
typedef int (Tcl_DriverTruncateProc) (void *instanceData, long long length);
typedef struct Tcl_ChannelType {
    const char *typeName;
    Tcl_ChannelTypeVersion version;
    void *closeProc;
    Tcl_DriverInputProc *inputProc;
    Tcl_DriverOutputProc *outputProc;
    void *seekProc;
    Tcl_DriverSetOptionProc *setOptionProc;
    Tcl_DriverGetOptionProc *getOptionProc;
    Tcl_DriverWatchProc *watchProc;
    Tcl_DriverGetHandleProc *getHandleProc;
    Tcl_DriverClose2Proc *close2Proc;
    Tcl_DriverBlockModeProc *blockModeProc;
    Tcl_DriverFlushProc *flushProc;
    Tcl_DriverHandlerProc *handlerProc;
    Tcl_DriverWideSeekProc *wideSeekProc;
    Tcl_DriverThreadActionProc *threadActionProc;
    Tcl_DriverTruncateProc *truncateProc;
} Tcl_ChannelType;
#define TCL_MODE_BLOCKING 0
#define TCL_MODE_NONBLOCKING 1
#define TCL_READABLE (1 << 1)
#define TCL_WRITABLE (1 << 2)
#define TCL_STDIN 0
#define TCL_STDOUT 1
#define TCL_STDERR 2
Tcl_Channel Tcl_OpenFileChannel(Tcl_Interp *interp, const char *fileName,
        const char *modeString, int permissions);
Tcl_Channel Tcl_GetChannel(Tcl_Interp *interp, const char *chanName,
        int *modePtr);
Tcl_Channel Tcl_GetStdChannel(int type);
const char *Tcl_GetChannelName(Tcl_Channel chan);
int Tcl_GetChannelMode(Tcl_Channel chan);
int Tcl_CloseEx(Tcl_Interp *interp, Tcl_Channel chan, int flags);
#define Tcl_Close(interp, chan) Tcl_CloseEx(interp, chan, 0)
Tcl_Size Tcl_Read(Tcl_Channel chan, char *bufPtr, Tcl_Size toRead);
Tcl_Size Tcl_Write(Tcl_Channel chan, const char *s, Tcl_Size slen);
int Tcl_Flush(Tcl_Channel chan);
int Tcl_Eof(Tcl_Channel chan);
Tcl_Size Tcl_Gets(Tcl_Channel chan, Tcl_DString *dsPtr);
long long Tcl_Seek(Tcl_Channel chan, long long offset, int mode);
long long Tcl_Tell(Tcl_Channel chan);
int Tcl_SetChannelOption(Tcl_Interp *interp, Tcl_Channel chan,
        const char *optionName, const char *newValue);
int Tcl_GetChannelOption(Tcl_Interp *interp, Tcl_Channel chan,
        const char *optionName, Tcl_DString *dsPtr);
Tcl_Size Tcl_GetChannelBufferSize(Tcl_Channel chan);
void Tcl_SetChannelBufferSize(Tcl_Channel chan, Tcl_Size sz);
int Tcl_InputBuffered(Tcl_Channel chan);
int Tcl_InputBlocked(Tcl_Channel chan);
void Tcl_RegisterChannel(Tcl_Interp *interp, Tcl_Channel chan);
int Tcl_UnregisterChannel(Tcl_Interp *interp, Tcl_Channel chan);
Tcl_Channel Tcl_CreateChannel(const Tcl_ChannelType *typePtr,
        const char *chanName, void *instanceData, int mask);
void Tcl_CreateCloseHandler(Tcl_Channel chan, Tcl_CloseProc *proc,
        void *clientData);
void Tcl_DeleteCloseHandler(Tcl_Channel chan, Tcl_CloseProc *proc,
        void *clientData);
const Tcl_ChannelType *Tcl_GetChannelType(Tcl_Channel chan);
void *Tcl_GetChannelInstanceData(Tcl_Channel chan);
const char *Tcl_ChannelName(const Tcl_ChannelType *chanTypePtr);
#define TCL_DONT_WAIT (1 << 1)
#define TCL_WINDOW_EVENTS (1 << 2)
#define TCL_FILE_EVENTS (1 << 3)
#define TCL_TIMER_EVENTS (1 << 4)
#define TCL_IDLE_EVENTS (1 << 5)
#define TCL_ALL_EVENTS (~TCL_DONT_WAIT)
int Tcl_DoOneEvent(int flags);
int Tcl_DictObjPut(Tcl_Interp *interp, Tcl_Obj *dictPtr,
        Tcl_Obj *keyPtr, Tcl_Obj *valuePtr);
int Tcl_DictObjGet(Tcl_Interp *interp, Tcl_Obj *dictPtr,
        Tcl_Obj *keyPtr, Tcl_Obj **valuePtrPtr);
int Tcl_DictObjRemove(Tcl_Interp *interp, Tcl_Obj *dictPtr,
        Tcl_Obj *keyPtr);
int Tcl_DictObjFirst(Tcl_Interp *interp, Tcl_Obj *dictPtr,
        Tcl_DictSearch *searchPtr, Tcl_Obj **keyPtrPtr,
        Tcl_Obj **valuePtrPtr, int *donePtr);
void Tcl_DictObjNext(Tcl_DictSearch *searchPtr, Tcl_Obj **keyPtrPtr,
        Tcl_Obj **valuePtrPtr, int *donePtr);
void Tcl_DictObjDone(Tcl_DictSearch *searchPtr);
int Tcl_DictObjPutKeyList(Tcl_Interp *interp, Tcl_Obj *dictPtr,
        Tcl_Size keyc, Tcl_Obj *const *keyv, Tcl_Obj *valuePtr);
int Tcl_DictObjRemoveKeyList(Tcl_Interp *interp, Tcl_Obj *dictPtr,
        Tcl_Size keyc, Tcl_Obj *const *keyv);

/* dynamic strings, string matching, lists, index lookup, UTF APIs */
void Tcl_DStringInit(Tcl_DString *dsPtr);
char *Tcl_DStringAppend(Tcl_DString *dsPtr, const char *bytes,
        Tcl_Size length);
char *Tcl_DStringAppendElement(Tcl_DString *dsPtr, const char *element);
void Tcl_DStringFree(Tcl_DString *dsPtr);
void Tcl_DStringSetLength(Tcl_DString *dsPtr, Tcl_Size length);
void Tcl_DStringResult(Tcl_Interp *interp, Tcl_DString *dsPtr);
void Tcl_DStringGetResult(Tcl_Interp *interp, Tcl_DString *dsPtr);
int Tcl_SplitList(Tcl_Interp *interp, const char *listStr,
        Tcl_Size *argcPtr, const char ***argvPtr);
char *Tcl_Merge(Tcl_Size argc, const char *const *argv);
int Tcl_StringCaseMatch(const char *str, const char *pattern, int nocase);
int Tcl_GetIndexFromObjStruct(Tcl_Interp *interp, Tcl_Obj *objPtr,
        const void *tablePtr, Tcl_Size offset, const char *msg, int flags,
        void *indexPtr);
Tcl_Obj *Tcl_NewDictObj(void);
int Tcl_IsEmpty(Tcl_Obj *obj);
unsigned char *Tcl_GetBytesFromObj(Tcl_Interp *interp, Tcl_Obj *objPtr,
        Tcl_Size *numBytesPtr);
int Tcl_GetUniChar(Tcl_Obj *objPtr, Tcl_Size index);
Tcl_Size Tcl_UtfToUniChar(const char *src, int *chPtr);
Tcl_Size Tcl_UniCharToUtf(int ch, char *buf);
Tcl_Size Tcl_NumUtfChars(const char *src, Tcl_Size length);
const char *Tcl_UtfAtIndex(const char *src, Tcl_Size index);

#define Tcl_StringMatch(str, pattern) Tcl_StringCaseMatch((str), (pattern), 0)
#define Tcl_GetIndexFromObj(interp, objPtr, tablePtr, msg, flags, indexPtr) \
	Tcl_GetIndexFromObjStruct((interp), (objPtr), (tablePtr), sizeof(char *), \
		(msg), (flags), (indexPtr))
#ifndef USE_TCL_STUBS
#define Tcl_GetIndexFromObjStruct(interp, objPtr, tablePtr, offset, msg, flags, indexPtr) \
	(Tcl_GetIndexFromObjStruct)((interp), (objPtr), (tablePtr), (offset), (msg), \
		(flags)|(int)(sizeof(*(indexPtr))<<1), (indexPtr))
#endif

/* utility / byte array / UTF / Unicode APIs */
void Tcl_Sleep(int ms);
void Tcl_SleepMicroSeconds(long long microSeconds);
long long Tcl_GetDayTime(void);
long long Tcl_GetMonotonicTime(void);
void Tcl_GetTime(Tcl_Time *timeBuf);
const char *Tcl_GetHostName(void);
const char *Tcl_GetNameOfExecutable(void);
int Tcl_PutEnv(const char *assignment);
char *Tcl_GetCwd(Tcl_Interp *interp, Tcl_DString *cwdPtr);
int Tcl_Chdir(const char *dirName);
int Tcl_Access(const char *path, int mode);
char *Tcl_Concat(Tcl_Size argc, const char *const *argv);
void Tcl_AppendElement(Tcl_Interp *interp, const char *element);
void Tcl_DStringStartSublist(Tcl_DString *dsPtr);
void Tcl_DStringEndSublist(Tcl_DString *dsPtr);
Tcl_Obj *Tcl_DStringToObj(Tcl_DString *dsPtr);
Tcl_Obj *Tcl_NewByteArrayObj(const unsigned char *bytes, Tcl_Size numBytes);
Tcl_Obj *Tcl_DbNewByteArrayObj(const unsigned char *bytes, Tcl_Size numBytes,
        const char *file, int line);
void Tcl_SetByteArrayObj(Tcl_Obj *objPtr, const unsigned char *bytes,
        Tcl_Size numBytes);
unsigned char *Tcl_SetByteArrayLength(Tcl_Obj *objPtr, Tcl_Size numBytes);
int Tcl_UniCharAtIndex(const char *src, Tcl_Size index);
int Tcl_UniCharToLower(int ch);
int Tcl_UniCharToTitle(int ch);
int Tcl_UniCharToUpper(int ch);
Tcl_Size Tcl_UniCharLen(const int *uniStr);
char *Tcl_UniCharToUtfDString(const int *uniStr, Tcl_Size uniLength,
        Tcl_DString *dsPtr);
int *Tcl_UtfToUniCharDString(const char *src, Tcl_Size length,
        Tcl_DString *dsPtr);
const char *TclUtfAtIndex(const char *src, Tcl_Size index);
const char *Tcl_UtfAtIndex(const char *src, Tcl_Size index);
int TclUtfCharComplete(const char *src, Tcl_Size length);
int Tcl_UtfCharComplete(const char *src, Tcl_Size length);
const char *TclUtfNext(const char *src);
const char *Tcl_UtfNext(const char *src);
const char *TclUtfPrev(const char *src, const char *start);
const char *Tcl_UtfPrev(const char *src, const char *start);
Tcl_Size Tcl_UtfBackslash(const char *src, int *readPtr, char *dst);
const char *Tcl_UtfFindFirst(const char *src, int ch);
const char *Tcl_UtfFindLast(const char *src, int ch);
Tcl_Size Tcl_UtfToLower(char *src);
Tcl_Size Tcl_UtfToTitle(char *src);
Tcl_Size Tcl_UtfToUpper(char *src);
int Tcl_UtfNcmp(const char *s1, const char *s2, size_t n);
int Tcl_UtfNcasecmp(const char *s1, const char *s2, size_t n);
int TclUtfNcmp(const char *s1, const char *s2, size_t n);
int TclUtfNcasecmp(const char *s1, const char *s2, size_t n);
int Tcl_UniCharIsAlnum(int ch);
int Tcl_UniCharIsAlpha(int ch);
int Tcl_UniCharIsDigit(int ch);
int Tcl_UniCharIsLower(int ch);
int Tcl_UniCharIsSpace(int ch);
int Tcl_UniCharIsUpper(int ch);
int Tcl_UniCharIsWordChar(int ch);
int Tcl_UniCharIsControl(int ch);
int Tcl_UniCharIsGraph(int ch);
int Tcl_UniCharIsPrint(int ch);
int Tcl_UniCharIsPunct(int ch);

/* hash table API */
void Tcl_InitHashTable(Tcl_HashTable *tablePtr, int keyType);
void Tcl_InitCustomHashTable(Tcl_HashTable *tablePtr, int keyType,
        const Tcl_HashKeyType *typePtr);
void Tcl_InitObjHashTable(Tcl_HashTable *tablePtr);
Tcl_HashEntry *Tcl_CreateHashEntry(Tcl_HashTable *tablePtr, const void *key,
        int *newPtr);
Tcl_HashEntry *Tcl_DbCreateHashEntry(Tcl_HashTable *tablePtr, const void *key,
        int *newPtr, const char *file, int line);
void Tcl_DeleteHashEntry(Tcl_HashEntry *entryPtr);
void Tcl_DeleteHashTable(Tcl_HashTable *tablePtr);
Tcl_HashEntry *Tcl_FirstHashEntry(Tcl_HashTable *tablePtr,
        Tcl_HashSearch *searchPtr);
Tcl_HashEntry *Tcl_NextHashEntry(Tcl_HashSearch *searchPtr);
char *Tcl_HashStats(Tcl_HashTable *tablePtr);

/* complete Tcl 9.1 TclStubs table layout *//* complete Tcl 9.1 TclStubs table layout *//* complete Tcl 9.1 TclStubs table layout */
#include "tclStubs.h"

#ifdef __cplusplus
}
#endif

#endif
