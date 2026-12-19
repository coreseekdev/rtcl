/* Generated Tcl 9.1 TclStubs / TclStubHooks layout (prototype ABI). */
#ifndef RTCL_CAPI_TCL_STUBS_H
#define RTCL_CAPI_TCL_STUBS_H
#include "tcl.h"

struct stat;
struct utimbuf;
typedef struct TclPlatStubs TclPlatStubs;
typedef struct TclIntStubs TclIntStubs;
typedef struct TclIntPlatStubs TclIntPlatStubs;
typedef void *Tcl_ArgvInfo;
typedef void *Tcl_AsyncHandler;
typedef void *Tcl_AsyncProc;
typedef void *Tcl_Channel;
typedef void *Tcl_ChannelProc;
typedef void *Tcl_ChannelType;
typedef void *Tcl_ChannelTypeVersion;
typedef void *Tcl_CloseProc;
typedef void *Tcl_CmdInfo;
typedef void *Tcl_CmdObjTraceDeleteProc;
typedef void *Tcl_CmdObjTraceProc;
typedef void *Tcl_CmdObjTraceProc2;
typedef void *Tcl_CmdTraceProc;
typedef void *Tcl_CommandTraceProc;
typedef void *Tcl_Condition;
typedef void *Tcl_Config;
typedef void *Tcl_DictSearch;
typedef void *Tcl_DriverBlockModeProc;
typedef void *Tcl_DriverClose2Proc;
typedef void *Tcl_DriverFlushProc;
typedef void *Tcl_DriverGetHandleProc;
typedef void *Tcl_DriverGetOptionProc;
typedef void *Tcl_DriverHandlerProc;
typedef void *Tcl_DriverInputProc;
typedef void *Tcl_DriverOutputProc;
typedef void *Tcl_DriverSetOptionProc;
typedef void *Tcl_DriverThreadActionProc;
typedef void *Tcl_DriverTruncateProc;
typedef void *Tcl_DriverWatchProc;
typedef void *Tcl_DriverWideSeekProc;
typedef void *Tcl_Encoding;
typedef void *Tcl_EncodingState;
typedef void *Tcl_EncodingType;
typedef void *Tcl_Event;
typedef void *Tcl_EventCheckProc;
typedef void *Tcl_EventDeleteProc;
typedef void *Tcl_EventSetupProc;
typedef void *Tcl_ExitProc;
typedef void *Tcl_FSUnloadFileProc;
typedef void *Tcl_FileProc;
typedef void *Tcl_Filesystem;
typedef void *Tcl_GetTimeProc;
typedef void *Tcl_GlobTypeData;
typedef void *Tcl_HashEntry;
typedef void *Tcl_HashKeyType;
typedef void *Tcl_HashSearch;
typedef void *Tcl_HashTable;
typedef void *Tcl_IdleProc;
typedef void *Tcl_InterpDeleteProc;
typedef void *Tcl_InterpState;
typedef void *Tcl_LibraryInitProc;
typedef void *Tcl_LimitHandlerDeleteProc;
typedef void *Tcl_LimitHandlerProc;
typedef void *Tcl_LoadHandle;
typedef void *Tcl_MainLoopProc;
typedef void *Tcl_Mutex;
typedef void *Tcl_NRPostProc;
typedef void *Tcl_Namespace;
typedef void *Tcl_NamespaceDeleteProc;
typedef void *Tcl_NotifierProcs;
typedef void *Tcl_ObjCmdProc2;
typedef void *Tcl_Parse;
typedef void *Tcl_PathType;
typedef void *Tcl_Pid;
typedef void *Tcl_PostInitProc;
typedef void *Tcl_RegExp;
typedef void *Tcl_RegExpInfo;
typedef void *Tcl_ScaleTimeProc;
typedef void *Tcl_StatBuf;
typedef void *Tcl_TcpAcceptProc;
typedef void *Tcl_ThreadCreateProc;
typedef void *Tcl_ThreadDataKey;
typedef void *Tcl_ThreadId;
typedef void *Tcl_Time;
typedef void *Tcl_TimerProc;
typedef void *Tcl_TimerToken;
typedef void *Tcl_Token;
typedef void *Tcl_Trace;
typedef void *Tcl_UnicodeNormalizationForm;
typedef void *Tcl_VarTraceProc;
typedef void *Tcl_WideUInt;
typedef void *Tcl_ZlibStream;

typedef struct {
    const struct TclPlatStubs *tclPlatStubs;
    const struct TclIntStubs *tclIntStubs;
    const struct TclIntPlatStubs *tclIntPlatStubs;
} TclStubHooks;

typedef struct TclStubs {
    int magic;
    const TclStubHooks *hooks;

    int (*tcl_PkgProvideEx) (Tcl_Interp *interp, const char *name, const char *version, const void *clientData); /* 0 */
    const char * (*tcl_PkgRequireEx) (Tcl_Interp *interp, const char *name, const char *version, int exact, void *clientDataPtr); /* 1 */
    void (*tcl_Panic) (const char *format, ...) ; /* 2 */
    void * (*tcl_Alloc) (size_t size); /* 3 */
    void (*tcl_Free) (void *ptr); /* 4 */
    void * (*tcl_Realloc) (void *ptr, size_t size); /* 5 */
    void * (*tcl_DbCkalloc) (size_t size, const char *file, int line); /* 6 */
    void (*tcl_DbCkfree) (void *ptr, const char *file, int line); /* 7 */
    void * (*tcl_DbCkrealloc) (void *ptr, size_t size, const char *file, int line); /* 8 */
    void (*tcl_CreateFileHandler) (int fd, int mask, Tcl_FileProc *proc, void *clientData); /* 9 */
    void (*tcl_DeleteFileHandler) (int fd); /* 10 */
    void (*tcl_SetTimer) (const Tcl_Time *timePtr); /* 11 */
    void (*tcl_Sleep) (int ms); /* 12 */
    int (*tcl_WaitForEvent) (const Tcl_Time *timePtr); /* 13 */
    int (*tcl_AppendAllObjTypes) (Tcl_Interp *interp, Tcl_Obj *objPtr); /* 14 */
    void (*tcl_AppendStringsToObj) (Tcl_Obj *objPtr, ...); /* 15 */
    void (*tcl_AppendToObj) (Tcl_Obj *objPtr, const char *bytes, Tcl_Size length); /* 16 */
    Tcl_Obj * (*tcl_ConcatObj) (Tcl_Size objc, Tcl_Obj *const objv[]); /* 17 */
    int (*tcl_ConvertToType) (Tcl_Interp *interp, Tcl_Obj *objPtr, const Tcl_ObjType *typePtr); /* 18 */
    void (*tcl_DbDecrRefCount) (Tcl_Obj *objPtr, const char *file, int line); /* 19 */
    void (*tcl_DbIncrRefCount) (Tcl_Obj *objPtr, const char *file, int line); /* 20 */
    int (*tcl_DbIsShared) (Tcl_Obj *objPtr, const char *file, int line); /* 21 */
    void (*reserved22)(void);
    Tcl_Obj * (*tcl_DbNewByteArrayObj) (const unsigned char *bytes, Tcl_Size numBytes, const char *file, int line); /* 23 */
    Tcl_Obj * (*tcl_DbNewDoubleObj) (double doubleValue, const char *file, int line); /* 24 */
    Tcl_Obj * (*tcl_DbNewListObj) (Tcl_Size objc, Tcl_Obj *const *objv, const char *file, int line); /* 25 */
    void (*tcl_SetTimer2) (long long time); /* 26 */
    Tcl_Obj * (*tcl_DbNewObj) (const char *file, int line); /* 27 */
    Tcl_Obj * (*tcl_DbNewStringObj) (const char *bytes, Tcl_Size length, const char *file, int line); /* 28 */
    Tcl_Obj * (*tcl_DuplicateObj) (Tcl_Obj *objPtr); /* 29 */
    void (*tclFreeObj) (Tcl_Obj *objPtr); /* 30 */
    void (*reserved31)(void);
    void (*reserved32)(void);
    void (*reserved33)(void);
    int (*tcl_GetDouble) (Tcl_Interp *interp, const char *src, double *doublePtr); /* 34 */
    int (*tcl_GetDoubleFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, double *doublePtr); /* 35 */
    int (*tcl_WaitForEvent2) (long long time); /* 36 */
    int (*tcl_GetInt) (Tcl_Interp *interp, const char *src, int *intPtr); /* 37 */
    int (*tcl_GetIntFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, int *intPtr); /* 38 */
    int (*tcl_GetLongFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, long *longPtr); /* 39 */
    const Tcl_ObjType * (*tcl_GetObjType) (const char *typeName); /* 40 */
    char * (*tclGetStringFromObj) (Tcl_Obj *objPtr, void *lengthPtr); /* 41 */
    void (*tcl_InvalidateStringRep) (Tcl_Obj *objPtr); /* 42 */
    int (*tcl_ListObjAppendList) (Tcl_Interp *interp, Tcl_Obj *listPtr, Tcl_Obj *elemListPtr); /* 43 */
    int (*tcl_ListObjAppendElement) (Tcl_Interp *interp, Tcl_Obj *listPtr, Tcl_Obj *objPtr); /* 44 */
    int (*tclListObjGetElements) (Tcl_Interp *interp, Tcl_Obj *listPtr, void *objcPtr, Tcl_Obj ***objvPtr); /* 45 */
    int (*tcl_ListObjIndex) (Tcl_Interp *interp, Tcl_Obj *listPtr, Tcl_Size index, Tcl_Obj **objPtrPtr); /* 46 */
    int (*tclListObjLength) (Tcl_Interp *interp, Tcl_Obj *listPtr, void *lengthPtr); /* 47 */
    int (*tcl_ListObjReplace) (Tcl_Interp *interp, Tcl_Obj *listPtr, Tcl_Size first, Tcl_Size count, Tcl_Size objc, Tcl_Obj *const objv[]); /* 48 */
    void (*tcl_SetMaxBlockTime2) (long long time); /* 49 */
    Tcl_Obj * (*tcl_NewByteArrayObj) (const unsigned char *bytes, Tcl_Size numBytes); /* 50 */
    Tcl_Obj * (*tcl_NewDoubleObj) (double doubleValue); /* 51 */
    void (*tcl_ConditionWait2) (Tcl_Condition *condPtr, Tcl_Mutex *mutexPtr, long long time); /* 52 */
    Tcl_Obj * (*tcl_NewListObj) (Tcl_Size objc, Tcl_Obj *const objv[]); /* 53 */
    void (*reserved54)(void);
    Tcl_Obj * (*tcl_NewObj) (void); /* 55 */
    Tcl_Obj * (*tcl_NewStringObj) (const char *bytes, Tcl_Size length); /* 56 */
    void (*reserved57)(void);
    unsigned char * (*tcl_SetByteArrayLength) (Tcl_Obj *objPtr, Tcl_Size numBytes); /* 58 */
    void (*tcl_SetByteArrayObj) (Tcl_Obj *objPtr, const unsigned char *bytes, Tcl_Size numBytes); /* 59 */
    void (*tcl_SetDoubleObj) (Tcl_Obj *objPtr, double doubleValue); /* 60 */
    void (*reserved61)(void);
    void (*tcl_SetListObj) (Tcl_Obj *objPtr, Tcl_Size objc, Tcl_Obj *const objv[]); /* 62 */
    void (*tcl_LimitSetTime2) (Tcl_Interp *interp, long long timeLimit); /* 63 */
    void (*tcl_SetObjLength) (Tcl_Obj *objPtr, Tcl_Size length); /* 64 */
    void (*tcl_SetStringObj) (Tcl_Obj *objPtr, const char *bytes, Tcl_Size length); /* 65 */
    void (*reserved66)(void);
    void (*reserved67)(void);
    void (*tcl_AllowExceptions) (Tcl_Interp *interp); /* 68 */
    void (*tcl_AppendElement) (Tcl_Interp *interp, const char *element); /* 69 */
    void (*tcl_AppendResult) (Tcl_Interp *interp, ...); /* 70 */
    Tcl_AsyncHandler (*tcl_AsyncCreate) (Tcl_AsyncProc *proc, void *clientData); /* 71 */
    void (*tcl_AsyncDelete) (Tcl_AsyncHandler async); /* 72 */
    int (*tcl_AsyncInvoke) (Tcl_Interp *interp, int code); /* 73 */
    void (*tcl_AsyncMark) (Tcl_AsyncHandler async); /* 74 */
    int (*tcl_AsyncReady) (void); /* 75 */
    long long (*tcl_LimitGetTime2) (Tcl_Interp *interp); /* 76 */
    long long (*tcl_GetDayTime) (void); /* 77 */
    int (*tcl_BadChannelOption) (Tcl_Interp *interp, const char *optionName, const char *optionList); /* 78 */
    void (*tcl_CallWhenDeleted) (Tcl_Interp *interp, Tcl_InterpDeleteProc *proc, void *clientData); /* 79 */
    void (*tcl_CancelIdleCall) (Tcl_IdleProc *idleProc, void *clientData); /* 80 */
    void (*reserved81)(void);
    int (*tcl_CommandComplete) (const char *cmd); /* 82 */
    char * (*tcl_Concat) (Tcl_Size argc, const char *const *argv); /* 83 */
    Tcl_Size (*tcl_ConvertElement) (const char *src, char *dst, int flags); /* 84 */
    Tcl_Size (*tcl_ConvertCountedElement) (const char *src, Tcl_Size length, char *dst, int flags); /* 85 */
    int (*tcl_CreateAlias) (Tcl_Interp *childInterp, const char *childCmd, Tcl_Interp *target, const char *targetCmd, Tcl_Size argc, const char *const *argv); /* 86 */
    int (*tcl_CreateAliasObj) (Tcl_Interp *childInterp, const char *childCmd, Tcl_Interp *target, const char *targetCmd, Tcl_Size objc, Tcl_Obj *const objv[]); /* 87 */
    Tcl_Channel (*tcl_CreateChannel) (const Tcl_ChannelType *typePtr, const char *chanName, void *instanceData, int mask); /* 88 */
    void (*tcl_CreateChannelHandler) (Tcl_Channel chan, int mask, Tcl_ChannelProc *proc, void *clientData); /* 89 */
    void (*tcl_CreateCloseHandler) (Tcl_Channel chan, Tcl_CloseProc *proc, void *clientData); /* 90 */
    Tcl_Command (*tcl_CreateCommand) (Tcl_Interp *interp, const char *cmdName, Tcl_CmdProc *proc, void *clientData, Tcl_CmdDeleteProc *deleteProc); /* 91 */
    void (*tcl_CreateEventSource) (Tcl_EventSetupProc *setupProc, Tcl_EventCheckProc *checkProc, void *clientData); /* 92 */
    void (*tcl_CreateExitHandler) (Tcl_ExitProc *proc, void *clientData); /* 93 */
    Tcl_Interp * (*tcl_CreateInterp) (void); /* 94 */
    void (*reserved95)(void);
    Tcl_Command (*tcl_CreateObjCommand) (Tcl_Interp *interp, const char *cmdName, Tcl_ObjCmdProc *proc, void *clientData, Tcl_CmdDeleteProc *deleteProc); /* 96 */
    Tcl_Interp * (*tcl_CreateChild) (Tcl_Interp *interp, const char *name, int isSafe); /* 97 */
    Tcl_TimerToken (*tcl_CreateTimerHandler) (int milliseconds, Tcl_TimerProc *proc, void *clientData); /* 98 */
    Tcl_Trace (*tcl_CreateTrace) (Tcl_Interp *interp, Tcl_Size level, Tcl_CmdTraceProc *proc, void *clientData); /* 99 */
    void (*tcl_DeleteAssocData) (Tcl_Interp *interp, const char *name); /* 100 */
    void (*tcl_DeleteChannelHandler) (Tcl_Channel chan, Tcl_ChannelProc *proc, void *clientData); /* 101 */
    void (*tcl_DeleteCloseHandler) (Tcl_Channel chan, Tcl_CloseProc *proc, void *clientData); /* 102 */
    int (*tcl_DeleteCommand) (Tcl_Interp *interp, const char *cmdName); /* 103 */
    int (*tcl_DeleteCommandFromToken) (Tcl_Interp *interp, Tcl_Command command); /* 104 */
    void (*tcl_DeleteEvents) (Tcl_EventDeleteProc *proc, void *clientData); /* 105 */
    void (*tcl_DeleteEventSource) (Tcl_EventSetupProc *setupProc, Tcl_EventCheckProc *checkProc, void *clientData); /* 106 */
    void (*tcl_DeleteExitHandler) (Tcl_ExitProc *proc, void *clientData); /* 107 */
    void (*tcl_DeleteHashEntry) (Tcl_HashEntry *entryPtr); /* 108 */
    void (*tcl_DeleteHashTable) (Tcl_HashTable *tablePtr); /* 109 */
    void (*tcl_DeleteInterp) (Tcl_Interp *interp); /* 110 */
    void (*tcl_DetachPids) (Tcl_Size numPids, Tcl_Pid *pidPtr); /* 111 */
    void (*tcl_DeleteTimerHandler) (Tcl_TimerToken token); /* 112 */
    void (*tcl_DeleteTrace) (Tcl_Interp *interp, Tcl_Trace trace); /* 113 */
    void (*tcl_DontCallWhenDeleted) (Tcl_Interp *interp, Tcl_InterpDeleteProc *proc, void *clientData); /* 114 */
    int (*tcl_DoOneEvent) (int flags); /* 115 */
    void (*tcl_DoWhenIdle) (Tcl_IdleProc *proc, void *clientData); /* 116 */
    char * (*tcl_DStringAppend) (Tcl_DString *dsPtr, const char *bytes, Tcl_Size length); /* 117 */
    char * (*tcl_DStringAppendElement) (Tcl_DString *dsPtr, const char *element); /* 118 */
    void (*tcl_DStringEndSublist) (Tcl_DString *dsPtr); /* 119 */
    void (*tcl_DStringFree) (Tcl_DString *dsPtr); /* 120 */
    void (*tcl_DStringGetResult) (Tcl_Interp *interp, Tcl_DString *dsPtr); /* 121 */
    void (*tcl_DStringInit) (Tcl_DString *dsPtr); /* 122 */
    void (*tcl_DStringResult) (Tcl_Interp *interp, Tcl_DString *dsPtr); /* 123 */
    void (*tcl_DStringSetLength) (Tcl_DString *dsPtr, Tcl_Size length); /* 124 */
    void (*tcl_DStringStartSublist) (Tcl_DString *dsPtr); /* 125 */
    int (*tcl_Eof) (Tcl_Channel chan); /* 126 */
    const char * (*tcl_ErrnoId) (void); /* 127 */
    const char * (*tcl_ErrnoMsg) (int err); /* 128 */
    void (*reserved129)(void);
    int (*tcl_EvalFile) (Tcl_Interp *interp, const char *fileName); /* 130 */
    void (*reserved131)(void);
    void (*tcl_EventuallyFree) (void *clientData, Tcl_FreeProc *freeProc); /* 132 */
    void (*tcl_Exit) (int status); /* 133 */
    int (*tcl_ExposeCommand) (Tcl_Interp *interp, const char *hiddenCmdToken, const char *cmdName); /* 134 */
    int (*tcl_ExprBoolean) (Tcl_Interp *interp, const char *expr, int *ptr); /* 135 */
    int (*tcl_ExprBooleanObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, int *ptr); /* 136 */
    int (*tcl_ExprDouble) (Tcl_Interp *interp, const char *expr, double *ptr); /* 137 */
    int (*tcl_ExprDoubleObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, double *ptr); /* 138 */
    int (*tcl_ExprLong) (Tcl_Interp *interp, const char *expr, long *ptr); /* 139 */
    int (*tcl_ExprLongObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, long *ptr); /* 140 */
    int (*tcl_ExprObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_Obj **resultPtrPtr); /* 141 */
    int (*tcl_ExprString) (Tcl_Interp *interp, const char *expr); /* 142 */
    void (*tcl_Finalize) (void); /* 143 */
    void (*reserved144)(void);
    Tcl_HashEntry * (*tcl_FirstHashEntry) (Tcl_HashTable *tablePtr, Tcl_HashSearch *searchPtr); /* 145 */
    int (*tcl_Flush) (Tcl_Channel chan); /* 146 */
    void (*reserved147)(void);
    void (*reserved148)(void);
    int (*tclGetAliasObj) (Tcl_Interp *interp, const char *childCmd, Tcl_Interp **targetInterpPtr, const char **targetCmdPtr, int *objcPtr, Tcl_Obj ***objvPtr); /* 149 */
    void * (*tcl_GetAssocData) (Tcl_Interp *interp, const char *name, Tcl_InterpDeleteProc **procPtr); /* 150 */
    Tcl_Channel (*tcl_GetChannel) (Tcl_Interp *interp, const char *chanName, int *modePtr); /* 151 */
    Tcl_Size (*tcl_GetChannelBufferSize) (Tcl_Channel chan); /* 152 */
    int (*tcl_GetChannelHandle) (Tcl_Channel chan, int direction, void **handlePtr); /* 153 */
    void * (*tcl_GetChannelInstanceData) (Tcl_Channel chan); /* 154 */
    int (*tcl_GetChannelMode) (Tcl_Channel chan); /* 155 */
    const char * (*tcl_GetChannelName) (Tcl_Channel chan); /* 156 */
    int (*tcl_GetChannelOption) (Tcl_Interp *interp, Tcl_Channel chan, const char *optionName, Tcl_DString *dsPtr); /* 157 */
    const Tcl_ChannelType * (*tcl_GetChannelType) (Tcl_Channel chan); /* 158 */
    int (*tcl_GetCommandInfo) (Tcl_Interp *interp, const char *cmdName, Tcl_CmdInfo *infoPtr); /* 159 */
    const char * (*tcl_GetCommandName) (Tcl_Interp *interp, Tcl_Command command); /* 160 */
    int (*tcl_GetErrno) (void); /* 161 */
    const char * (*tcl_GetHostName) (void); /* 162 */
    int (*tcl_GetInterpPath) (Tcl_Interp *interp, Tcl_Interp *childInterp); /* 163 */
    Tcl_Interp * (*tcl_GetParent) (Tcl_Interp *interp); /* 164 */
    const char * (*tcl_GetNameOfExecutable) (void); /* 165 */
    Tcl_Obj * (*tcl_GetObjResult) (Tcl_Interp *interp); /* 166 */
    int (*tcl_GetOpenFile) (Tcl_Interp *interp, const char *chanID, int forWriting, int checkUsage, void **filePtr); /* 167 */
    Tcl_PathType (*tcl_GetPathType) (const char *path); /* 168 */
    Tcl_Size (*tcl_Gets) (Tcl_Channel chan, Tcl_DString *dsPtr); /* 169 */
    Tcl_Size (*tcl_GetsObj) (Tcl_Channel chan, Tcl_Obj *objPtr); /* 170 */
    int (*tcl_GetServiceMode) (void); /* 171 */
    Tcl_Interp * (*tcl_GetChild) (Tcl_Interp *interp, const char *name); /* 172 */
    Tcl_Channel (*tcl_GetStdChannel) (int type); /* 173 */
    void (*reserved174)(void);
    void (*reserved175)(void);
    const char * (*tcl_GetVar2) (Tcl_Interp *interp, const char *part1, const char *part2, int flags); /* 176 */
    void (*reserved177)(void);
    void (*reserved178)(void);
    int (*tcl_HideCommand) (Tcl_Interp *interp, const char *cmdName, const char *hiddenCmdToken); /* 179 */
    int (*tcl_Init) (Tcl_Interp *interp); /* 180 */
    void (*tcl_InitHashTable) (Tcl_HashTable *tablePtr, int keyType); /* 181 */
    int (*tcl_InputBlocked) (Tcl_Channel chan); /* 182 */
    int (*tcl_InputBuffered) (Tcl_Channel chan); /* 183 */
    int (*tcl_InterpDeleted) (Tcl_Interp *interp); /* 184 */
    int (*tcl_IsSafe) (Tcl_Interp *interp); /* 185 */
    char * (*tcl_JoinPath) (Tcl_Size argc, const char *const *argv, Tcl_DString *resultPtr); /* 186 */
    int (*tcl_LinkVar) (Tcl_Interp *interp, const char *varName, void *addr, int type); /* 187 */
    void (*reserved188)(void);
    Tcl_Channel (*tcl_MakeFileChannel) (void *handle, int mode); /* 189 */
    void (*reserved190)(void);
    Tcl_Channel (*tcl_MakeTcpClientChannel) (void *tcpSocket); /* 191 */
    char * (*tcl_Merge) (Tcl_Size argc, const char *const *argv); /* 192 */
    Tcl_HashEntry * (*tcl_NextHashEntry) (Tcl_HashSearch *searchPtr); /* 193 */
    void (*tcl_NotifyChannel) (Tcl_Channel channel, int mask); /* 194 */
    Tcl_Obj * (*tcl_ObjGetVar2) (Tcl_Interp *interp, Tcl_Obj *part1Ptr, Tcl_Obj *part2Ptr, int flags); /* 195 */
    Tcl_Obj * (*tcl_ObjSetVar2) (Tcl_Interp *interp, Tcl_Obj *part1Ptr, Tcl_Obj *part2Ptr, Tcl_Obj *newValuePtr, int flags); /* 196 */
    Tcl_Channel (*tcl_OpenCommandChannel) (Tcl_Interp *interp, Tcl_Size argc, const char **argv, int flags); /* 197 */
    Tcl_Channel (*tcl_OpenFileChannel) (Tcl_Interp *interp, const char *fileName, const char *modeString, int permissions); /* 198 */
    Tcl_Channel (*tcl_OpenTcpClient) (Tcl_Interp *interp, int port, const char *address, const char *myaddr, int myport, int async); /* 199 */
    Tcl_Channel (*tcl_OpenTcpServer) (Tcl_Interp *interp, int port, const char *host, Tcl_TcpAcceptProc *acceptProc, void *callbackData); /* 200 */
    void (*tcl_Preserve) (void *data); /* 201 */
    void (*tcl_PrintDouble) (Tcl_Interp *interp, double value, char *dst); /* 202 */
    int (*tcl_PutEnv) (const char *assignment); /* 203 */
    const char * (*tcl_PosixError) (Tcl_Interp *interp); /* 204 */
    void (*tcl_QueueEvent) (Tcl_Event *evPtr, int position); /* 205 */
    Tcl_Size (*tcl_Read) (Tcl_Channel chan, char *bufPtr, Tcl_Size toRead); /* 206 */
    void (*tcl_ReapDetachedProcs) (void); /* 207 */
    int (*tcl_RecordAndEval) (Tcl_Interp *interp, const char *cmd, int flags); /* 208 */
    int (*tcl_RecordAndEvalObj) (Tcl_Interp *interp, Tcl_Obj *cmdPtr, int flags); /* 209 */
    void (*tcl_RegisterChannel) (Tcl_Interp *interp, Tcl_Channel chan); /* 210 */
    void (*tcl_RegisterObjType) (const Tcl_ObjType *typePtr); /* 211 */
    Tcl_RegExp (*tcl_RegExpCompile) (Tcl_Interp *interp, const char *pattern); /* 212 */
    int (*tcl_RegExpExec) (Tcl_Interp *interp, Tcl_RegExp regexp, const char *text, const char *start); /* 213 */
    int (*tcl_RegExpMatch) (Tcl_Interp *interp, const char *text, const char *pattern); /* 214 */
    void (*tcl_RegExpRange) (Tcl_RegExp regexp, Tcl_Size index, const char **startPtr, const char **endPtr); /* 215 */
    void (*tcl_Release) (void *clientData); /* 216 */
    void (*tcl_ResetResult) (Tcl_Interp *interp); /* 217 */
    Tcl_Size (*tcl_ScanElement) (const char *src, int *flagPtr); /* 218 */
    Tcl_Size (*tcl_ScanCountedElement) (const char *src, Tcl_Size length, int *flagPtr); /* 219 */
    void (*reserved220)(void);
    int (*tcl_ServiceAll) (void); /* 221 */
    int (*tcl_ServiceEvent) (int flags); /* 222 */
    void (*tcl_SetAssocData) (Tcl_Interp *interp, const char *name, Tcl_InterpDeleteProc *proc, void *clientData); /* 223 */
    void (*tcl_SetChannelBufferSize) (Tcl_Channel chan, Tcl_Size sz); /* 224 */
    int (*tcl_SetChannelOption) (Tcl_Interp *interp, Tcl_Channel chan, const char *optionName, const char *newValue); /* 225 */
    int (*tcl_SetCommandInfo) (Tcl_Interp *interp, const char *cmdName, const Tcl_CmdInfo *infoPtr); /* 226 */
    void (*tcl_SetErrno) (int err); /* 227 */
    void (*tcl_SetErrorCode) (Tcl_Interp *interp, ...); /* 228 */
    void (*tcl_SetMaxBlockTime) (const Tcl_Time *timePtr); /* 229 */
    void (*reserved230)(void);
    Tcl_Size (*tcl_SetRecursionLimit) (Tcl_Interp *interp, Tcl_Size depth); /* 231 */
    void (*reserved232)(void);
    int (*tcl_SetServiceMode) (int mode); /* 233 */
    void (*tcl_SetObjErrorCode) (Tcl_Interp *interp, Tcl_Obj *errorObjPtr); /* 234 */
    void (*tcl_SetObjResult) (Tcl_Interp *interp, Tcl_Obj *resultObjPtr); /* 235 */
    void (*tcl_SetStdChannel) (Tcl_Channel channel, int type); /* 236 */
    void (*reserved237)(void);
    const char * (*tcl_SetVar2) (Tcl_Interp *interp, const char *part1, const char *part2, const char *newValue, int flags); /* 238 */
    const char * (*tcl_SignalId) (int sig); /* 239 */
    const char * (*tcl_SignalMsg) (int sig); /* 240 */
    void (*tcl_SourceRCFile) (Tcl_Interp *interp); /* 241 */
    int (*tclSplitList) (Tcl_Interp *interp, const char *listStr, void *argcPtr, const char ***argvPtr); /* 242 */
    void (*tclSplitPath) (const char *path, void *argcPtr, const char ***argvPtr); /* 243 */
    void (*reserved244)(void);
    void (*reserved245)(void);
    void (*reserved246)(void);
    void (*reserved247)(void);
    int (*tcl_TraceVar2) (Tcl_Interp *interp, const char *part1, const char *part2, int flags, Tcl_VarTraceProc *proc, void *clientData); /* 248 */
    char * (*tcl_TranslateFileName) (Tcl_Interp *interp, const char *name, Tcl_DString *bufferPtr); /* 249 */
    Tcl_Size (*tcl_Ungets) (Tcl_Channel chan, const char *str, Tcl_Size len, int atHead); /* 250 */
    void (*tcl_UnlinkVar) (Tcl_Interp *interp, const char *varName); /* 251 */
    int (*tcl_UnregisterChannel) (Tcl_Interp *interp, Tcl_Channel chan); /* 252 */
    void (*reserved253)(void);
    int (*tcl_UnsetVar2) (Tcl_Interp *interp, const char *part1, const char *part2, int flags); /* 254 */
    void (*reserved255)(void);
    void (*tcl_UntraceVar2) (Tcl_Interp *interp, const char *part1, const char *part2, int flags, Tcl_VarTraceProc *proc, void *clientData); /* 256 */
    void (*tcl_UpdateLinkedVar) (Tcl_Interp *interp, const char *varName); /* 257 */
    void (*reserved258)(void);
    int (*tcl_UpVar2) (Tcl_Interp *interp, const char *frameName, const char *part1, const char *part2, const char *localName, int flags); /* 259 */
    int (*tcl_VarEval) (Tcl_Interp *interp, ...); /* 260 */
    void (*reserved261)(void);
    void * (*tcl_VarTraceInfo2) (Tcl_Interp *interp, const char *part1, const char *part2, int flags, Tcl_VarTraceProc *procPtr, void *prevClientData); /* 262 */
    Tcl_Size (*tcl_Write) (Tcl_Channel chan, const char *s, Tcl_Size slen); /* 263 */
    void (*tcl_WrongNumArgs) (Tcl_Interp *interp, Tcl_Size objc, Tcl_Obj *const objv[], const char *message); /* 264 */
    int (*tcl_DumpActiveMemory) (const char *fileName); /* 265 */
    void (*tcl_ValidateAllMemory) (const char *file, int line); /* 266 */
    void (*reserved267)(void);
    void (*reserved268)(void);
    char * (*tcl_HashStats) (Tcl_HashTable *tablePtr); /* 269 */
    const char * (*tcl_ParseVar) (Tcl_Interp *interp, const char *start, const char **termPtr); /* 270 */
    void (*reserved271)(void);
    const char * (*tcl_PkgPresentEx) (Tcl_Interp *interp, const char *name, const char *version, int exact, void *clientDataPtr); /* 272 */
    void (*reserved273)(void);
    void (*reserved274)(void);
    void (*reserved275)(void);
    void (*reserved276)(void);
    Tcl_Pid (*tcl_WaitPid) (Tcl_Pid pid, int *statPtr, int options); /* 277 */
    void (*reserved278)(void);
    void (*tcl_GetVersion) (int *major, int *minor, int *patchLevel, int *type); /* 279 */
    void (*tcl_InitMemory) (Tcl_Interp *interp); /* 280 */
    Tcl_Channel (*tcl_StackChannel) (Tcl_Interp *interp, const Tcl_ChannelType *typePtr, void *instanceData, int mask, Tcl_Channel prevChan); /* 281 */
    int (*tcl_UnstackChannel) (Tcl_Interp *interp, Tcl_Channel chan); /* 282 */
    Tcl_Channel (*tcl_GetStackedChannel) (Tcl_Channel chan); /* 283 */
    void (*tcl_SetMainLoop) (Tcl_MainLoopProc *proc); /* 284 */
    int (*tcl_GetAliasObj) (Tcl_Interp *interp, const char *childCmd, Tcl_Interp **targetInterpPtr, const char **targetCmdPtr, Tcl_Size *objcPtr, Tcl_Obj ***objvPtr); /* 285 */
    void (*tcl_AppendObjToObj) (Tcl_Obj *objPtr, Tcl_Obj *appendObjPtr); /* 286 */
    Tcl_Encoding (*tcl_CreateEncoding) (const Tcl_EncodingType *typePtr); /* 287 */
    void (*tcl_CreateThreadExitHandler) (Tcl_ExitProc *proc, void *clientData); /* 288 */
    void (*tcl_DeleteThreadExitHandler) (Tcl_ExitProc *proc, void *clientData); /* 289 */
    void (*reserved290)(void);
    int (*tcl_EvalEx) (Tcl_Interp *interp, const char *script, Tcl_Size numBytes, int flags); /* 291 */
    int (*tcl_EvalObjv) (Tcl_Interp *interp, Tcl_Size objc, Tcl_Obj *const objv[], int flags); /* 292 */
    int (*tcl_EvalObjEx) (Tcl_Interp *interp, Tcl_Obj *objPtr, int flags); /* 293 */
    void (*tcl_ExitThread) (int status); /* 294 */
    int (*tcl_ExternalToUtf) (Tcl_Interp *interp, Tcl_Encoding encoding, const char *src, Tcl_Size srcLen, int flags, Tcl_EncodingState *statePtr, char *dst, Tcl_Size dstLen, int *srcReadPtr, int *dstWrotePtr, int *dstCharsPtr); /* 295 */
    char * (*tcl_ExternalToUtfDString) (Tcl_Encoding encoding, const char *src, Tcl_Size srcLen, Tcl_DString *dsPtr); /* 296 */
    void (*tcl_FinalizeThread) (void); /* 297 */
    void (*tcl_FinalizeNotifier) (void *clientData); /* 298 */
    void (*tcl_FreeEncoding) (Tcl_Encoding encoding); /* 299 */
    Tcl_ThreadId (*tcl_GetCurrentThread) (void); /* 300 */
    Tcl_Encoding (*tcl_GetEncoding) (Tcl_Interp *interp, const char *name); /* 301 */
    const char * (*tcl_GetEncodingName) (Tcl_Encoding encoding); /* 302 */
    void (*tcl_GetEncodingNames) (Tcl_Interp *interp); /* 303 */
    int (*tcl_GetIndexFromObjStruct) (Tcl_Interp *interp, Tcl_Obj *objPtr, const void *tablePtr, Tcl_Size offset, const char *msg, int flags, void *indexPtr); /* 304 */
    void * (*tcl_GetThreadData) (Tcl_ThreadDataKey *keyPtr, Tcl_Size size); /* 305 */
    Tcl_Obj * (*tcl_GetVar2Ex) (Tcl_Interp *interp, const char *part1, const char *part2, int flags); /* 306 */
    void * (*tcl_InitNotifier) (void); /* 307 */
    void (*tcl_MutexLock) (Tcl_Mutex *mutexPtr); /* 308 */
    void (*tcl_MutexUnlock) (Tcl_Mutex *mutexPtr); /* 309 */
    void (*tcl_ConditionNotify) (Tcl_Condition *condPtr); /* 310 */
    void (*tcl_ConditionWait) (Tcl_Condition *condPtr, Tcl_Mutex *mutexPtr, const Tcl_Time *timePtr); /* 311 */
    Tcl_Size (*tclNumUtfChars) (const char *src, Tcl_Size length); /* 312 */
    Tcl_Size (*tcl_ReadChars) (Tcl_Channel channel, Tcl_Obj *objPtr, Tcl_Size charsToRead, int appendFlag); /* 313 */
    void (*reserved314)(void);
    void (*reserved315)(void);
    int (*tcl_SetSystemEncoding) (Tcl_Interp *interp, const char *name); /* 316 */
    Tcl_Obj * (*tcl_SetVar2Ex) (Tcl_Interp *interp, const char *part1, const char *part2, Tcl_Obj *newValuePtr, int flags); /* 317 */
    void (*tcl_ThreadAlert) (Tcl_ThreadId threadId); /* 318 */
    void (*tcl_ThreadQueueEvent) (Tcl_ThreadId threadId, Tcl_Event *evPtr, int position); /* 319 */
    int (*tcl_UniCharAtIndex) (const char *src, Tcl_Size index); /* 320 */
    int (*tcl_UniCharToLower) (int ch); /* 321 */
    int (*tcl_UniCharToTitle) (int ch); /* 322 */
    int (*tcl_UniCharToUpper) (int ch); /* 323 */
    Tcl_Size (*tcl_UniCharToUtf) (int ch, char *buf); /* 324 */
    const char * (*tclUtfAtIndex) (const char *src, Tcl_Size index); /* 325 */
    int (*tclUtfCharComplete) (const char *src, Tcl_Size length); /* 326 */
    Tcl_Size (*tcl_UtfBackslash) (const char *src, int *readPtr, char *dst); /* 327 */
    const char * (*tcl_UtfFindFirst) (const char *src, int ch); /* 328 */
    const char * (*tcl_UtfFindLast) (const char *src, int ch); /* 329 */
    const char * (*tclUtfNext) (const char *src); /* 330 */
    const char * (*tclUtfPrev) (const char *src, const char *start); /* 331 */
    int (*tcl_UtfToExternal) (Tcl_Interp *interp, Tcl_Encoding encoding, const char *src, Tcl_Size srcLen, int flags, Tcl_EncodingState *statePtr, char *dst, Tcl_Size dstLen, int *srcReadPtr, int *dstWrotePtr, int *dstCharsPtr); /* 332 */
    char * (*tcl_UtfToExternalDString) (Tcl_Encoding encoding, const char *src, Tcl_Size srcLen, Tcl_DString *dsPtr); /* 333 */
    Tcl_Size (*tcl_UtfToLower) (char *src); /* 334 */
    Tcl_Size (*tcl_UtfToTitle) (char *src); /* 335 */
    Tcl_Size (*tcl_UtfToChar16) (const char *src, unsigned short *chPtr); /* 336 */
    Tcl_Size (*tcl_UtfToUpper) (char *src); /* 337 */
    Tcl_Size (*tcl_WriteChars) (Tcl_Channel chan, const char *src, Tcl_Size srcLen); /* 338 */
    Tcl_Size (*tcl_WriteObj) (Tcl_Channel chan, Tcl_Obj *objPtr); /* 339 */
    long long (*tcl_GetMonotonicTime) (void); /* 340 */
    Tcl_TimerToken (*tcl_CreateTimerHandlerMicroSeconds) (long long microSeconds, Tcl_TimerProc *proc, void *clientData); /* 341 */
    void (*tcl_SleepMicroSeconds) (long long microSeconds); /* 342 */
    void (*tcl_AlertNotifier) (void *clientData); /* 343 */
    void (*tcl_ServiceModeHook) (int mode); /* 344 */
    int (*tcl_UniCharIsAlnum) (int ch); /* 345 */
    int (*tcl_UniCharIsAlpha) (int ch); /* 346 */
    int (*tcl_UniCharIsDigit) (int ch); /* 347 */
    int (*tcl_UniCharIsLower) (int ch); /* 348 */
    int (*tcl_UniCharIsSpace) (int ch); /* 349 */
    int (*tcl_UniCharIsUpper) (int ch); /* 350 */
    int (*tcl_UniCharIsWordChar) (int ch); /* 351 */
    Tcl_Size (*tcl_Char16Len) (const unsigned short *uniStr); /* 352 */
    void (*reserved353)(void);
    char * (*tcl_Char16ToUtfDString) (const unsigned short *uniStr, Tcl_Size uniLength, Tcl_DString *dsPtr); /* 354 */
    unsigned short * (*tcl_UtfToChar16DString) (const char *src, Tcl_Size length, Tcl_DString *dsPtr); /* 355 */
    Tcl_RegExp (*tcl_GetRegExpFromObj) (Tcl_Interp *interp, Tcl_Obj *patObj, int flags); /* 356 */
    void (*reserved357)(void);
    void (*tcl_FreeParse) (Tcl_Parse *parsePtr); /* 358 */
    void (*tcl_LogCommandInfo) (Tcl_Interp *interp, const char *script, const char *command, Tcl_Size length); /* 359 */
    int (*tcl_ParseBraces) (Tcl_Interp *interp, const char *start, Tcl_Size numBytes, Tcl_Parse *parsePtr, int append, const char **termPtr); /* 360 */
    int (*tcl_ParseCommand) (Tcl_Interp *interp, const char *start, Tcl_Size numBytes, int nested, Tcl_Parse *parsePtr); /* 361 */
    int (*tcl_ParseExpr) (Tcl_Interp *interp, const char *start, Tcl_Size numBytes, Tcl_Parse *parsePtr); /* 362 */
    int (*tcl_ParseQuotedString) (Tcl_Interp *interp, const char *start, Tcl_Size numBytes, Tcl_Parse *parsePtr, int append, const char **termPtr); /* 363 */
    int (*tcl_ParseVarName) (Tcl_Interp *interp, const char *start, Tcl_Size numBytes, Tcl_Parse *parsePtr, int append); /* 364 */
    char * (*tcl_GetCwd) (Tcl_Interp *interp, Tcl_DString *cwdPtr); /* 365 */
    int (*tcl_Chdir) (const char *dirName); /* 366 */
    int (*tcl_Access) (const char *path, int mode); /* 367 */
    int (*tcl_Stat) (const char *path, struct stat *bufPtr); /* 368 */
    int (*tclUtfNcmp) (const char *s1, const char *s2, size_t n); /* 369 */
    int (*tclUtfNcasecmp) (const char *s1, const char *s2, size_t n); /* 370 */
    int (*tcl_StringCaseMatch) (const char *str, const char *pattern, int nocase); /* 371 */
    int (*tcl_UniCharIsControl) (int ch); /* 372 */
    int (*tcl_UniCharIsGraph) (int ch); /* 373 */
    int (*tcl_UniCharIsPrint) (int ch); /* 374 */
    int (*tcl_UniCharIsPunct) (int ch); /* 375 */
    int (*tcl_RegExpExecObj) (Tcl_Interp *interp, Tcl_RegExp regexp, Tcl_Obj *textObj, Tcl_Size offset, Tcl_Size nmatches, int flags); /* 376 */
    void (*tcl_RegExpGetInfo) (Tcl_RegExp regexp, Tcl_RegExpInfo *infoPtr); /* 377 */
    Tcl_Obj * (*tcl_NewUnicodeObj) (const Tcl_UniChar *unicode, Tcl_Size numChars); /* 378 */
    void (*tcl_SetUnicodeObj) (Tcl_Obj *objPtr, const Tcl_UniChar *unicode, Tcl_Size numChars); /* 379 */
    Tcl_Size (*tclGetCharLength) (Tcl_Obj *objPtr); /* 380 */
    int (*tclGetUniChar) (Tcl_Obj *objPtr, Tcl_Size index); /* 381 */
    void (*reserved382)(void);
    Tcl_Obj * (*tclGetRange) (Tcl_Obj *objPtr, Tcl_Size first, Tcl_Size last); /* 383 */
    void (*tcl_AppendUnicodeToObj) (Tcl_Obj *objPtr, const Tcl_UniChar *unicode, Tcl_Size length); /* 384 */
    int (*tcl_RegExpMatchObj) (Tcl_Interp *interp, Tcl_Obj *textObj, Tcl_Obj *patternObj); /* 385 */
    void (*tcl_SetNotifier) (const Tcl_NotifierProcs *notifierProcPtr); /* 386 */
    Tcl_Mutex * (*tcl_GetAllocMutex) (void); /* 387 */
    int (*tcl_GetChannelNames) (Tcl_Interp *interp); /* 388 */
    int (*tcl_GetChannelNamesEx) (Tcl_Interp *interp, const char *pattern); /* 389 */
    int (*tcl_ProcObjCmd) (void *clientData, Tcl_Interp *interp, Tcl_Size objc, Tcl_Obj *const objv[]); /* 390 */
    void (*tcl_ConditionFinalize) (Tcl_Condition *condPtr); /* 391 */
    void (*tcl_MutexFinalize) (Tcl_Mutex *mutex); /* 392 */
    int (*tcl_CreateThread) (Tcl_ThreadId *idPtr, Tcl_ThreadCreateProc *proc, void *clientData, size_t stackSize, int flags); /* 393 */
    Tcl_Size (*tcl_ReadRaw) (Tcl_Channel chan, char *dst, Tcl_Size bytesToRead); /* 394 */
    Tcl_Size (*tcl_WriteRaw) (Tcl_Channel chan, const char *src, Tcl_Size srcLen); /* 395 */
    Tcl_Channel (*tcl_GetTopChannel) (Tcl_Channel chan); /* 396 */
    int (*tcl_ChannelBuffered) (Tcl_Channel chan); /* 397 */
    const char * (*tcl_ChannelName) (const Tcl_ChannelType *chanTypePtr); /* 398 */
    Tcl_ChannelTypeVersion (*tcl_ChannelVersion) (const Tcl_ChannelType *chanTypePtr); /* 399 */
    Tcl_DriverBlockModeProc * (*tcl_ChannelBlockModeProc) (const Tcl_ChannelType *chanTypePtr); /* 400 */
    void (*reserved401)(void);
    Tcl_DriverClose2Proc * (*tcl_ChannelClose2Proc) (const Tcl_ChannelType *chanTypePtr); /* 402 */
    Tcl_DriverInputProc * (*tcl_ChannelInputProc) (const Tcl_ChannelType *chanTypePtr); /* 403 */
    Tcl_DriverOutputProc * (*tcl_ChannelOutputProc) (const Tcl_ChannelType *chanTypePtr); /* 404 */
    void (*reserved405)(void);
    Tcl_DriverSetOptionProc * (*tcl_ChannelSetOptionProc) (const Tcl_ChannelType *chanTypePtr); /* 406 */
    Tcl_DriverGetOptionProc * (*tcl_ChannelGetOptionProc) (const Tcl_ChannelType *chanTypePtr); /* 407 */
    Tcl_DriverWatchProc * (*tcl_ChannelWatchProc) (const Tcl_ChannelType *chanTypePtr); /* 408 */
    Tcl_DriverGetHandleProc * (*tcl_ChannelGetHandleProc) (const Tcl_ChannelType *chanTypePtr); /* 409 */
    Tcl_DriverFlushProc * (*tcl_ChannelFlushProc) (const Tcl_ChannelType *chanTypePtr); /* 410 */
    Tcl_DriverHandlerProc * (*tcl_ChannelHandlerProc) (const Tcl_ChannelType *chanTypePtr); /* 411 */
    int (*tcl_JoinThread) (Tcl_ThreadId threadId, int *result); /* 412 */
    int (*tcl_IsChannelShared) (Tcl_Channel channel); /* 413 */
    int (*tcl_IsChannelRegistered) (Tcl_Interp *interp, Tcl_Channel channel); /* 414 */
    void (*tcl_CutChannel) (Tcl_Channel channel); /* 415 */
    void (*tcl_SpliceChannel) (Tcl_Channel channel); /* 416 */
    void (*tcl_ClearChannelHandlers) (Tcl_Channel channel); /* 417 */
    int (*tcl_IsChannelExisting) (const char *channelName); /* 418 */
    void (*reserved419)(void);
    void (*reserved420)(void);
    Tcl_HashEntry * (*tcl_DbCreateHashEntry) (Tcl_HashTable *tablePtr, const void *key, int *newPtr, const char *file, int line); /* 421 */
    Tcl_HashEntry * (*tcl_CreateHashEntry) (Tcl_HashTable *tablePtr, const void *key, int *newPtr); /* 422 */
    void (*tcl_InitCustomHashTable) (Tcl_HashTable *tablePtr, int keyType, const Tcl_HashKeyType *typePtr); /* 423 */
    void (*tcl_InitObjHashTable) (Tcl_HashTable *tablePtr); /* 424 */
    void * (*tcl_CommandTraceInfo) (Tcl_Interp *interp, const char *varName, int flags, Tcl_CommandTraceProc *procPtr, void *prevClientData); /* 425 */
    int (*tcl_TraceCommand) (Tcl_Interp *interp, const char *varName, int flags, Tcl_CommandTraceProc *proc, void *clientData); /* 426 */
    void (*tcl_UntraceCommand) (Tcl_Interp *interp, const char *varName, int flags, Tcl_CommandTraceProc *proc, void *clientData); /* 427 */
    void * (*tcl_AttemptAlloc) (size_t size); /* 428 */
    void * (*tcl_AttemptDbCkalloc) (size_t size, const char *file, int line); /* 429 */
    void * (*tcl_AttemptRealloc) (void *ptr, size_t size); /* 430 */
    void * (*tcl_AttemptDbCkrealloc) (void *ptr, size_t size, const char *file, int line); /* 431 */
    int (*tcl_AttemptSetObjLength) (Tcl_Obj *objPtr, Tcl_Size length); /* 432 */
    Tcl_ThreadId (*tcl_GetChannelThread) (Tcl_Channel channel); /* 433 */
    Tcl_UniChar * (*tclGetUnicodeFromObj) (Tcl_Obj *objPtr, void *lengthPtr); /* 434 */
    void (*reserved435)(void);
    void (*reserved436)(void);
    Tcl_Obj * (*tcl_SubstObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, int flags); /* 437 */
    int (*tcl_DetachChannel) (Tcl_Interp *interp, Tcl_Channel channel); /* 438 */
    int (*tcl_IsStandardChannel) (Tcl_Channel channel); /* 439 */
    int (*tcl_FSCopyFile) (Tcl_Obj *srcPathPtr, Tcl_Obj *destPathPtr); /* 440 */
    int (*tcl_FSCopyDirectory) (Tcl_Obj *srcPathPtr, Tcl_Obj *destPathPtr, Tcl_Obj **errorPtr); /* 441 */
    int (*tcl_FSCreateDirectory) (Tcl_Obj *pathPtr); /* 442 */
    int (*tcl_FSDeleteFile) (Tcl_Obj *pathPtr); /* 443 */
    int (*tcl_FSLoadFile) (Tcl_Interp *interp, Tcl_Obj *pathPtr, const char *sym1, const char *sym2, Tcl_LibraryInitProc **proc1Ptr, Tcl_LibraryInitProc **proc2Ptr, Tcl_LoadHandle *handlePtr, Tcl_FSUnloadFileProc **unloadProcPtr); /* 444 */
    int (*tcl_FSMatchInDirectory) (Tcl_Interp *interp, Tcl_Obj *result, Tcl_Obj *pathPtr, const char *pattern, Tcl_GlobTypeData *types); /* 445 */
    Tcl_Obj * (*tcl_FSLink) (Tcl_Obj *pathPtr, Tcl_Obj *toPtr, int linkAction); /* 446 */
    int (*tcl_FSRemoveDirectory) (Tcl_Obj *pathPtr, int recursive, Tcl_Obj **errorPtr); /* 447 */
    int (*tcl_FSRenameFile) (Tcl_Obj *srcPathPtr, Tcl_Obj *destPathPtr); /* 448 */
    int (*tcl_FSLstat) (Tcl_Obj *pathPtr, Tcl_StatBuf *buf); /* 449 */
    int (*tcl_FSUtime) (Tcl_Obj *pathPtr, struct utimbuf *tval); /* 450 */
    int (*tcl_FSFileAttrsGet) (Tcl_Interp *interp, int index, Tcl_Obj *pathPtr, Tcl_Obj **objPtrRef); /* 451 */
    int (*tcl_FSFileAttrsSet) (Tcl_Interp *interp, int index, Tcl_Obj *pathPtr, Tcl_Obj *objPtr); /* 452 */
    const char *const * (*tcl_FSFileAttrStrings) (Tcl_Obj *pathPtr, Tcl_Obj **objPtrRef); /* 453 */
    int (*tcl_FSStat) (Tcl_Obj *pathPtr, Tcl_StatBuf *buf); /* 454 */
    int (*tcl_FSAccess) (Tcl_Obj *pathPtr, int mode); /* 455 */
    Tcl_Channel (*tcl_FSOpenFileChannel) (Tcl_Interp *interp, Tcl_Obj *pathPtr, const char *modeString, int permissions); /* 456 */
    Tcl_Obj * (*tcl_FSGetCwd) (Tcl_Interp *interp); /* 457 */
    int (*tcl_FSChdir) (Tcl_Obj *pathPtr); /* 458 */
    int (*tcl_FSConvertToPathType) (Tcl_Interp *interp, Tcl_Obj *pathPtr); /* 459 */
    Tcl_Obj * (*tcl_FSJoinPath) (Tcl_Obj *listObj, Tcl_Size elements); /* 460 */
    Tcl_Obj * (*tclFSSplitPath) (Tcl_Obj *pathPtr, void *lenPtr); /* 461 */
    int (*tcl_FSEqualPaths) (Tcl_Obj *firstPtr, Tcl_Obj *secondPtr); /* 462 */
    Tcl_Obj * (*tcl_FSGetNormalizedPath) (Tcl_Interp *interp, Tcl_Obj *pathPtr); /* 463 */
    Tcl_Obj * (*tcl_FSJoinToPath) (Tcl_Obj *pathPtr, Tcl_Size objc, Tcl_Obj *const objv[]); /* 464 */
    void * (*tcl_FSGetInternalRep) (Tcl_Obj *pathPtr, const Tcl_Filesystem *fsPtr); /* 465 */
    Tcl_Obj * (*tcl_FSGetTranslatedPath) (Tcl_Interp *interp, Tcl_Obj *pathPtr); /* 466 */
    int (*tcl_FSEvalFile) (Tcl_Interp *interp, Tcl_Obj *fileName); /* 467 */
    Tcl_Obj * (*tcl_FSNewNativePath) (const Tcl_Filesystem *fromFilesystem, void *clientData); /* 468 */
    const void * (*tcl_FSGetNativePath) (Tcl_Obj *pathPtr); /* 469 */
    Tcl_Obj * (*tcl_FSFileSystemInfo) (Tcl_Obj *pathPtr); /* 470 */
    Tcl_Obj * (*tcl_FSPathSeparator) (Tcl_Obj *pathPtr); /* 471 */
    Tcl_Obj * (*tcl_FSListVolumes) (void); /* 472 */
    int (*tcl_FSRegister) (void *clientData, const Tcl_Filesystem *fsPtr); /* 473 */
    int (*tcl_FSUnregister) (const Tcl_Filesystem *fsPtr); /* 474 */
    void * (*tcl_FSData) (const Tcl_Filesystem *fsPtr); /* 475 */
    const char * (*tcl_FSGetTranslatedStringPath) (Tcl_Interp *interp, Tcl_Obj *pathPtr); /* 476 */
    const Tcl_Filesystem * (*tcl_FSGetFileSystemForPath) (Tcl_Obj *pathPtr); /* 477 */
    Tcl_PathType (*tcl_FSGetPathType) (Tcl_Obj *pathPtr); /* 478 */
    int (*tcl_OutputBuffered) (Tcl_Channel chan); /* 479 */
    void (*tcl_FSMountsChanged) (const Tcl_Filesystem *fsPtr); /* 480 */
    int (*tcl_EvalTokensStandard) (Tcl_Interp *interp, Tcl_Token *tokenPtr, Tcl_Size count); /* 481 */
    void (*tcl_GetTime) (Tcl_Time *timeBuf); /* 482 */
    Tcl_Trace (*tcl_CreateObjTrace) (Tcl_Interp *interp, Tcl_Size level, int flags, Tcl_CmdObjTraceProc *objProc, void *clientData, Tcl_CmdObjTraceDeleteProc *delProc); /* 483 */
    int (*tcl_GetCommandInfoFromToken) (Tcl_Command token, Tcl_CmdInfo *infoPtr); /* 484 */
    int (*tcl_SetCommandInfoFromToken) (Tcl_Command token, const Tcl_CmdInfo *infoPtr); /* 485 */
    Tcl_Obj * (*tcl_DbNewWideIntObj) (Tcl_WideInt wideValue, const char *file, int line); /* 486 */
    int (*tcl_GetWideIntFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_WideInt *widePtr); /* 487 */
    Tcl_Obj * (*tcl_NewWideIntObj) (Tcl_WideInt wideValue); /* 488 */
    void (*tcl_SetWideIntObj) (Tcl_Obj *objPtr, Tcl_WideInt wideValue); /* 489 */
    Tcl_StatBuf * (*tcl_AllocStatBuf) (void); /* 490 */
    long long (*tcl_Seek) (Tcl_Channel chan, long long offset, int mode); /* 491 */
    long long (*tcl_Tell) (Tcl_Channel chan); /* 492 */
    Tcl_DriverWideSeekProc * (*tcl_ChannelWideSeekProc) (const Tcl_ChannelType *chanTypePtr); /* 493 */
    int (*tcl_DictObjPut) (Tcl_Interp *interp, Tcl_Obj *dictPtr, Tcl_Obj *keyPtr, Tcl_Obj *valuePtr); /* 494 */
    int (*tcl_DictObjGet) (Tcl_Interp *interp, Tcl_Obj *dictPtr, Tcl_Obj *keyPtr, Tcl_Obj **valuePtrPtr); /* 495 */
    int (*tcl_DictObjRemove) (Tcl_Interp *interp, Tcl_Obj *dictPtr, Tcl_Obj *keyPtr); /* 496 */
    int (*tclDictObjSize) (Tcl_Interp *interp, Tcl_Obj *dictPtr, void *sizePtr); /* 497 */
    int (*tcl_DictObjFirst) (Tcl_Interp *interp, Tcl_Obj *dictPtr, Tcl_DictSearch *searchPtr, Tcl_Obj **keyPtrPtr, Tcl_Obj **valuePtrPtr, int *donePtr); /* 498 */
    void (*tcl_DictObjNext) (Tcl_DictSearch *searchPtr, Tcl_Obj **keyPtrPtr, Tcl_Obj **valuePtrPtr, int *donePtr); /* 499 */
    void (*tcl_DictObjDone) (Tcl_DictSearch *searchPtr); /* 500 */
    int (*tcl_DictObjPutKeyList) (Tcl_Interp *interp, Tcl_Obj *dictPtr, Tcl_Size keyc, Tcl_Obj *const *keyv, Tcl_Obj *valuePtr); /* 501 */
    int (*tcl_DictObjRemoveKeyList) (Tcl_Interp *interp, Tcl_Obj *dictPtr, Tcl_Size keyc, Tcl_Obj *const *keyv); /* 502 */
    Tcl_Obj * (*tcl_NewDictObj) (void); /* 503 */
    Tcl_Obj * (*tcl_DbNewDictObj) (const char *file, int line); /* 504 */
    void (*tcl_RegisterConfig) (Tcl_Interp *interp, const char *pkgName, const Tcl_Config *configuration, const char *valEncoding); /* 505 */
    Tcl_Namespace * (*tcl_CreateNamespace) (Tcl_Interp *interp, const char *name, void *clientData, Tcl_NamespaceDeleteProc *deleteProc); /* 506 */
    void (*tcl_DeleteNamespace) (Tcl_Namespace *nsPtr); /* 507 */
    int (*tcl_AppendExportList) (Tcl_Interp *interp, Tcl_Namespace *nsPtr, Tcl_Obj *objPtr); /* 508 */
    int (*tcl_Export) (Tcl_Interp *interp, Tcl_Namespace *nsPtr, const char *pattern, int resetListFirst); /* 509 */
    int (*tcl_Import) (Tcl_Interp *interp, Tcl_Namespace *nsPtr, const char *pattern, int allowOverwrite); /* 510 */
    int (*tcl_ForgetImport) (Tcl_Interp *interp, Tcl_Namespace *nsPtr, const char *pattern); /* 511 */
    Tcl_Namespace * (*tcl_GetCurrentNamespace) (Tcl_Interp *interp); /* 512 */
    Tcl_Namespace * (*tcl_GetGlobalNamespace) (Tcl_Interp *interp); /* 513 */
    Tcl_Namespace * (*tcl_FindNamespace) (Tcl_Interp *interp, const char *name, Tcl_Namespace *contextNsPtr, int flags); /* 514 */
    Tcl_Command (*tcl_FindCommand) (Tcl_Interp *interp, const char *name, Tcl_Namespace *contextNsPtr, int flags); /* 515 */
    Tcl_Command (*tcl_GetCommandFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr); /* 516 */
    void (*tcl_GetCommandFullName) (Tcl_Interp *interp, Tcl_Command command, Tcl_Obj *objPtr); /* 517 */
    int (*tcl_FSEvalFileEx) (Tcl_Interp *interp, Tcl_Obj *fileName, const char *encodingName); /* 518 */
    void (*reserved519)(void);
    void (*tcl_LimitAddHandler) (Tcl_Interp *interp, int type, Tcl_LimitHandlerProc *handlerProc, void *clientData, Tcl_LimitHandlerDeleteProc *deleteProc); /* 520 */
    void (*tcl_LimitRemoveHandler) (Tcl_Interp *interp, int type, Tcl_LimitHandlerProc *handlerProc, void *clientData); /* 521 */
    int (*tcl_LimitReady) (Tcl_Interp *interp); /* 522 */
    int (*tcl_LimitCheck) (Tcl_Interp *interp); /* 523 */
    int (*tcl_LimitExceeded) (Tcl_Interp *interp); /* 524 */
    void (*tcl_LimitSetCommands) (Tcl_Interp *interp, Tcl_Size commandLimit); /* 525 */
    void (*tcl_LimitSetTime) (Tcl_Interp *interp, Tcl_Time *timeLimitPtr); /* 526 */
    void (*tcl_LimitSetGranularity) (Tcl_Interp *interp, int type, int granularity); /* 527 */
    int (*tcl_LimitTypeEnabled) (Tcl_Interp *interp, int type); /* 528 */
    int (*tcl_LimitTypeExceeded) (Tcl_Interp *interp, int type); /* 529 */
    void (*tcl_LimitTypeSet) (Tcl_Interp *interp, int type); /* 530 */
    void (*tcl_LimitTypeReset) (Tcl_Interp *interp, int type); /* 531 */
    Tcl_Size (*tcl_LimitGetCommands) (Tcl_Interp *interp); /* 532 */
    void (*tcl_LimitGetTime) (Tcl_Interp *interp, Tcl_Time *timeLimitPtr); /* 533 */
    int (*tcl_LimitGetGranularity) (Tcl_Interp *interp, int type); /* 534 */
    Tcl_InterpState (*tcl_SaveInterpState) (Tcl_Interp *interp, int status); /* 535 */
    int (*tcl_RestoreInterpState) (Tcl_Interp *interp, Tcl_InterpState state); /* 536 */
    void (*tcl_DiscardInterpState) (Tcl_InterpState state); /* 537 */
    int (*tcl_SetReturnOptions) (Tcl_Interp *interp, Tcl_Obj *options); /* 538 */
    Tcl_Obj * (*tcl_GetReturnOptions) (Tcl_Interp *interp, int result); /* 539 */
    int (*tcl_IsEnsemble) (Tcl_Command token); /* 540 */
    Tcl_Command (*tcl_CreateEnsemble) (Tcl_Interp *interp, const char *name, Tcl_Namespace *namespacePtr, int flags); /* 541 */
    Tcl_Command (*tcl_FindEnsemble) (Tcl_Interp *interp, Tcl_Obj *cmdNameObj, int flags); /* 542 */
    int (*tcl_SetEnsembleSubcommandList) (Tcl_Interp *interp, Tcl_Command token, Tcl_Obj *subcmdList); /* 543 */
    int (*tcl_SetEnsembleMappingDict) (Tcl_Interp *interp, Tcl_Command token, Tcl_Obj *mapDict); /* 544 */
    int (*tcl_SetEnsembleUnknownHandler) (Tcl_Interp *interp, Tcl_Command token, Tcl_Obj *unknownList); /* 545 */
    int (*tcl_SetEnsembleFlags) (Tcl_Interp *interp, Tcl_Command token, int flags); /* 546 */
    int (*tcl_GetEnsembleSubcommandList) (Tcl_Interp *interp, Tcl_Command token, Tcl_Obj **subcmdListPtr); /* 547 */
    int (*tcl_GetEnsembleMappingDict) (Tcl_Interp *interp, Tcl_Command token, Tcl_Obj **mapDictPtr); /* 548 */
    int (*tcl_GetEnsembleUnknownHandler) (Tcl_Interp *interp, Tcl_Command token, Tcl_Obj **unknownListPtr); /* 549 */
    int (*tcl_GetEnsembleFlags) (Tcl_Interp *interp, Tcl_Command token, int *flagsPtr); /* 550 */
    int (*tcl_GetEnsembleNamespace) (Tcl_Interp *interp, Tcl_Command token, Tcl_Namespace **namespacePtrPtr); /* 551 */
    void (*tcl_SetTimeProc) (Tcl_GetTimeProc *getProc, Tcl_ScaleTimeProc *scaleProc, void *clientData); /* 552 */
    void (*tcl_QueryTimeProc) (Tcl_GetTimeProc **getProc, Tcl_ScaleTimeProc **scaleProc, void **clientData); /* 553 */
    Tcl_DriverThreadActionProc * (*tcl_ChannelThreadActionProc) (const Tcl_ChannelType *chanTypePtr); /* 554 */
    Tcl_Obj * (*tcl_NewBignumObj) (void *value); /* 555 */
    Tcl_Obj * (*tcl_DbNewBignumObj) (void *value, const char *file, int line); /* 556 */
    void (*tcl_SetBignumObj) (Tcl_Obj *obj, void *value); /* 557 */
    int (*tcl_GetBignumFromObj) (Tcl_Interp *interp, Tcl_Obj *obj, void *value); /* 558 */
    int (*tcl_TakeBignumFromObj) (Tcl_Interp *interp, Tcl_Obj *obj, void *value); /* 559 */
    int (*tcl_TruncateChannel) (Tcl_Channel chan, long long length); /* 560 */
    Tcl_DriverTruncateProc * (*tcl_ChannelTruncateProc) (const Tcl_ChannelType *chanTypePtr); /* 561 */
    void (*tcl_SetChannelErrorInterp) (Tcl_Interp *interp, Tcl_Obj *msg); /* 562 */
    void (*tcl_GetChannelErrorInterp) (Tcl_Interp *interp, Tcl_Obj **msg); /* 563 */
    void (*tcl_SetChannelError) (Tcl_Channel chan, Tcl_Obj *msg); /* 564 */
    void (*tcl_GetChannelError) (Tcl_Channel chan, Tcl_Obj **msg); /* 565 */
    int (*tcl_InitBignumFromDouble) (Tcl_Interp *interp, double initval, void *toInit); /* 566 */
    Tcl_Obj * (*tcl_GetNamespaceUnknownHandler) (Tcl_Interp *interp, Tcl_Namespace *nsPtr); /* 567 */
    int (*tcl_SetNamespaceUnknownHandler) (Tcl_Interp *interp, Tcl_Namespace *nsPtr, Tcl_Obj *handlerPtr); /* 568 */
    int (*tcl_GetEncodingFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_Encoding *encodingPtr); /* 569 */
    Tcl_Obj * (*tcl_GetEncodingSearchPath) (void); /* 570 */
    int (*tcl_SetEncodingSearchPath) (Tcl_Obj *searchPath); /* 571 */
    const char * (*tcl_GetEncodingNameFromEnvironment) (Tcl_DString *bufPtr); /* 572 */
    int (*tcl_PkgRequireProc) (Tcl_Interp *interp, const char *name, Tcl_Size objc, Tcl_Obj *const objv[], void *clientDataPtr); /* 573 */
    void (*tcl_AppendObjToErrorInfo) (Tcl_Interp *interp, Tcl_Obj *objPtr); /* 574 */
    void (*tcl_AppendLimitedToObj) (Tcl_Obj *objPtr, const char *bytes, Tcl_Size length, Tcl_Size limit, const char *ellipsis); /* 575 */
    Tcl_Obj * (*tcl_Format) (Tcl_Interp *interp, const char *format, Tcl_Size objc, Tcl_Obj *const objv[]); /* 576 */
    int (*tcl_AppendFormatToObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, const char *format, Tcl_Size objc, Tcl_Obj *const objv[]); /* 577 */
    Tcl_Obj * (*tcl_ObjPrintf) (const char *format, ...) ; /* 578 */
    void (*tcl_AppendPrintfToObj) (Tcl_Obj *objPtr, const char *format, ...) ; /* 579 */
    int (*tcl_CancelEval) (Tcl_Interp *interp, Tcl_Obj *resultObjPtr, void *clientData, int flags); /* 580 */
    int (*tcl_Canceled) (Tcl_Interp *interp, int flags); /* 581 */
    int (*tcl_CreatePipe) (Tcl_Interp *interp, Tcl_Channel *rchan, Tcl_Channel *wchan, int flags); /* 582 */
    Tcl_Command (*tcl_NRCreateCommand) (Tcl_Interp *interp, const char *cmdName, Tcl_ObjCmdProc *proc, Tcl_ObjCmdProc *nreProc, void *clientData, Tcl_CmdDeleteProc *deleteProc); /* 583 */
    int (*tcl_NREvalObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, int flags); /* 584 */
    int (*tcl_NREvalObjv) (Tcl_Interp *interp, Tcl_Size objc, Tcl_Obj *const objv[], int flags); /* 585 */
    int (*tcl_NRCmdSwap) (Tcl_Interp *interp, Tcl_Command cmd, Tcl_Size objc, Tcl_Obj *const objv[], int flags); /* 586 */
    void (*tcl_NRAddCallback) (Tcl_Interp *interp, Tcl_NRPostProc *postProcPtr, void *data0, void *data1, void *data2, void *data3); /* 587 */
    int (*tcl_NRCallObjProc) (Tcl_Interp *interp, Tcl_ObjCmdProc *objProc, void *clientData, Tcl_Size objc, Tcl_Obj *const objv[]); /* 588 */
    unsigned (*tcl_GetFSDeviceFromStat) (const Tcl_StatBuf *statPtr); /* 589 */
    unsigned (*tcl_GetFSInodeFromStat) (const Tcl_StatBuf *statPtr); /* 590 */
    unsigned (*tcl_GetModeFromStat) (const Tcl_StatBuf *statPtr); /* 591 */
    int (*tcl_GetLinkCountFromStat) (const Tcl_StatBuf *statPtr); /* 592 */
    int (*tcl_GetUserIdFromStat) (const Tcl_StatBuf *statPtr); /* 593 */
    int (*tcl_GetGroupIdFromStat) (const Tcl_StatBuf *statPtr); /* 594 */
    int (*tcl_GetDeviceTypeFromStat) (const Tcl_StatBuf *statPtr); /* 595 */
    long long (*tcl_GetAccessTimeFromStat) (const Tcl_StatBuf *statPtr); /* 596 */
    long long (*tcl_GetModificationTimeFromStat) (const Tcl_StatBuf *statPtr); /* 597 */
    long long (*tcl_GetChangeTimeFromStat) (const Tcl_StatBuf *statPtr); /* 598 */
    unsigned long long (*tcl_GetSizeFromStat) (const Tcl_StatBuf *statPtr); /* 599 */
    unsigned long long (*tcl_GetBlocksFromStat) (const Tcl_StatBuf *statPtr); /* 600 */
    unsigned (*tcl_GetBlockSizeFromStat) (const Tcl_StatBuf *statPtr); /* 601 */
    int (*tcl_SetEnsembleParameterList) (Tcl_Interp *interp, Tcl_Command token, Tcl_Obj *paramList); /* 602 */
    int (*tcl_GetEnsembleParameterList) (Tcl_Interp *interp, Tcl_Command token, Tcl_Obj **paramListPtr); /* 603 */
    int (*tclParseArgsObjv) (Tcl_Interp *interp, const Tcl_ArgvInfo *argTable, void *objcPtr, Tcl_Obj *const *objv, Tcl_Obj ***remObjv); /* 604 */
    int (*tcl_GetErrorLine) (Tcl_Interp *interp); /* 605 */
    void (*tcl_SetErrorLine) (Tcl_Interp *interp, int lineNum); /* 606 */
    void (*tcl_TransferResult) (Tcl_Interp *sourceInterp, int code, Tcl_Interp *targetInterp); /* 607 */
    int (*tcl_InterpActive) (Tcl_Interp *interp); /* 608 */
    void (*tcl_BackgroundException) (Tcl_Interp *interp, int code); /* 609 */
    int (*tcl_ZlibDeflate) (Tcl_Interp *interp, int format, Tcl_Obj *data, int level, Tcl_Obj *gzipHeaderDictObj); /* 610 */
    int (*tcl_ZlibInflate) (Tcl_Interp *interp, int format, Tcl_Obj *data, Tcl_Size buffersize, Tcl_Obj *gzipHeaderDictObj); /* 611 */
    unsigned (*tcl_ZlibCRC32) (unsigned crc, const unsigned char *buf, Tcl_Size len); /* 612 */
    unsigned (*tcl_ZlibAdler32) (unsigned adler, const unsigned char *buf, Tcl_Size len); /* 613 */
    int (*tcl_ZlibStreamInit) (Tcl_Interp *interp, int mode, int format, int level, Tcl_Obj *dictObj, Tcl_ZlibStream *zshandle); /* 614 */
    Tcl_Obj * (*tcl_ZlibStreamGetCommandName) (Tcl_ZlibStream zshandle); /* 615 */
    int (*tcl_ZlibStreamEof) (Tcl_ZlibStream zshandle); /* 616 */
    int (*tcl_ZlibStreamChecksum) (Tcl_ZlibStream zshandle); /* 617 */
    int (*tcl_ZlibStreamPut) (Tcl_ZlibStream zshandle, Tcl_Obj *data, int flush); /* 618 */
    int (*tcl_ZlibStreamGet) (Tcl_ZlibStream zshandle, Tcl_Obj *data, Tcl_Size count); /* 619 */
    int (*tcl_ZlibStreamClose) (Tcl_ZlibStream zshandle); /* 620 */
    int (*tcl_ZlibStreamReset) (Tcl_ZlibStream zshandle); /* 621 */
    void (*tcl_SetStartupScript) (Tcl_Obj *path, const char *encoding); /* 622 */
    Tcl_Obj * (*tcl_GetStartupScript) (const char **encodingPtr); /* 623 */
    int (*tcl_CloseEx) (Tcl_Interp *interp, Tcl_Channel chan, int flags); /* 624 */
    int (*tcl_NRExprObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_Obj *resultPtr); /* 625 */
    int (*tcl_NRSubstObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, int flags); /* 626 */
    int (*tcl_LoadFile) (Tcl_Interp *interp, Tcl_Obj *pathPtr, const char *const symv[], int flags, void *procPtrs, Tcl_LoadHandle *handlePtr); /* 627 */
    void * (*tcl_FindSymbol) (Tcl_Interp *interp, Tcl_LoadHandle handle, const char *symbol); /* 628 */
    int (*tcl_FSUnloadFile) (Tcl_Interp *interp, Tcl_LoadHandle handlePtr); /* 629 */
    void (*tcl_ZlibStreamSetCompressionDictionary) (Tcl_ZlibStream zhandle, Tcl_Obj *compressionDictionaryObj); /* 630 */
    Tcl_Channel (*tcl_OpenTcpServerEx) (Tcl_Interp *interp, const char *service, const char *host, unsigned flags, int backlog, Tcl_TcpAcceptProc *acceptProc, void *callbackData); /* 631 */
    int (*tclZipfs_Mount) (Tcl_Interp *interp, const char *zipname, const char *mountPoint, const char *passwd); /* 632 */
    int (*tclZipfs_Unmount) (Tcl_Interp *interp, const char *mountPoint); /* 633 */
    Tcl_Obj * (*tclZipfs_TclLibrary) (void); /* 634 */
    int (*tclZipfs_MountBuffer) (Tcl_Interp *interp, const void *data, size_t datalen, const char *mountPoint, int copy); /* 635 */
    void (*tcl_FreeInternalRep) (Tcl_Obj *objPtr); /* 636 */
    char * (*tcl_InitStringRep) (Tcl_Obj *objPtr, const char *bytes, size_t numBytes); /* 637 */
    Tcl_ObjInternalRep * (*tcl_FetchInternalRep) (Tcl_Obj *objPtr, const Tcl_ObjType *typePtr); /* 638 */
    void (*tcl_StoreInternalRep) (Tcl_Obj *objPtr, const Tcl_ObjType *typePtr, const Tcl_ObjInternalRep *irPtr); /* 639 */
    int (*tcl_HasStringRep) (Tcl_Obj *objPtr); /* 640 */
    void (*tcl_IncrRefCount) (Tcl_Obj *objPtr); /* 641 */
    void (*tcl_DecrRefCount) (Tcl_Obj *objPtr); /* 642 */
    int (*tcl_IsShared) (Tcl_Obj *objPtr); /* 643 */
    int (*tcl_LinkArray) (Tcl_Interp *interp, const char *varName, void *addr, int type, Tcl_Size size); /* 644 */
    int (*tcl_GetIntForIndex) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_Size endValue, Tcl_Size *indexPtr); /* 645 */
    Tcl_Size (*tcl_UtfToUniChar) (const char *src, int *chPtr); /* 646 */
    char * (*tcl_UniCharToUtfDString) (const int *uniStr, Tcl_Size uniLength, Tcl_DString *dsPtr); /* 647 */
    int * (*tcl_UtfToUniCharDString) (const char *src, Tcl_Size length, Tcl_DString *dsPtr); /* 648 */
    unsigned char * (*tclGetBytesFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, void *numBytesPtr); /* 649 */
    unsigned char * (*tcl_GetBytesFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_Size *numBytesPtr); /* 650 */
    char * (*tcl_GetStringFromObj) (Tcl_Obj *objPtr, Tcl_Size *lengthPtr); /* 651 */
    Tcl_UniChar * (*tcl_GetUnicodeFromObj) (Tcl_Obj *objPtr, Tcl_Size *lengthPtr); /* 652 */
    int (*tcl_GetSizeIntFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_Size *sizePtr); /* 653 */
    int (*tcl_UtfCharComplete) (const char *src, Tcl_Size length); /* 654 */
    const char * (*tcl_UtfNext) (const char *src); /* 655 */
    const char * (*tcl_UtfPrev) (const char *src, const char *start); /* 656 */
    int (*tcl_FSTildeExpand) (Tcl_Interp *interp, const char *path, Tcl_DString *dsPtr); /* 657 */
    int (*tcl_ExternalToUtfDStringEx) (Tcl_Interp *interp, Tcl_Encoding encoding, const char *src, Tcl_Size srcLen, int flags, Tcl_DString *dsPtr, Tcl_Size *errorLocationPtr); /* 658 */
    int (*tcl_UtfToExternalDStringEx) (Tcl_Interp *interp, Tcl_Encoding encoding, const char *src, Tcl_Size srcLen, int flags, Tcl_DString *dsPtr, Tcl_Size *errorLocationPtr); /* 659 */
    int (*tcl_AsyncMarkFromSignal) (Tcl_AsyncHandler async, int sigNumber); /* 660 */
    int (*tcl_ListObjGetElements) (Tcl_Interp *interp, Tcl_Obj *listPtr, Tcl_Size *objcPtr, Tcl_Obj ***objvPtr); /* 661 */
    int (*tcl_ListObjLength) (Tcl_Interp *interp, Tcl_Obj *listPtr, Tcl_Size *lengthPtr); /* 662 */
    int (*tcl_DictObjSize) (Tcl_Interp *interp, Tcl_Obj *dictPtr, Tcl_Size *sizePtr); /* 663 */
    int (*tcl_SplitList) (Tcl_Interp *interp, const char *listStr, Tcl_Size *argcPtr, const char ***argvPtr); /* 664 */
    void (*tcl_SplitPath) (const char *path, Tcl_Size *argcPtr, const char ***argvPtr); /* 665 */
    Tcl_Obj * (*tcl_FSSplitPath) (Tcl_Obj *pathPtr, Tcl_Size *lenPtr); /* 666 */
    int (*tcl_ParseArgsObjv) (Tcl_Interp *interp, const Tcl_ArgvInfo *argTable, Tcl_Size *objcPtr, Tcl_Obj *const *objv, Tcl_Obj ***remObjv); /* 667 */
    Tcl_Size (*tcl_UniCharLen) (const int *uniStr); /* 668 */
    Tcl_Size (*tcl_NumUtfChars) (const char *src, Tcl_Size length); /* 669 */
    Tcl_Size (*tcl_GetCharLength) (Tcl_Obj *objPtr); /* 670 */
    const char * (*tcl_UtfAtIndex) (const char *src, Tcl_Size index); /* 671 */
    Tcl_Obj * (*tcl_GetRange) (Tcl_Obj *objPtr, Tcl_Size first, Tcl_Size last); /* 672 */
    int (*tcl_GetUniChar) (Tcl_Obj *objPtr, Tcl_Size index); /* 673 */
    int (*tcl_GetBool) (Tcl_Interp *interp, const char *src, int flags, char *charPtr); /* 674 */
    int (*tcl_GetBoolFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, int flags, char *charPtr); /* 675 */
    Tcl_Command (*tcl_CreateObjCommand2) (Tcl_Interp *interp, const char *cmdName, Tcl_ObjCmdProc2 *proc2, void *clientData, Tcl_CmdDeleteProc *deleteProc); /* 676 */
    Tcl_Trace (*tcl_CreateObjTrace2) (Tcl_Interp *interp, Tcl_Size level, int flags, Tcl_CmdObjTraceProc2 *objProc2, void *clientData, Tcl_CmdObjTraceDeleteProc *delProc); /* 677 */
    Tcl_Command (*tcl_NRCreateCommand2) (Tcl_Interp *interp, const char *cmdName, Tcl_ObjCmdProc2 *proc, Tcl_ObjCmdProc2 *nreProc2, void *clientData, Tcl_CmdDeleteProc *deleteProc); /* 678 */
    int (*tcl_NRCallObjProc2) (Tcl_Interp *interp, Tcl_ObjCmdProc2 *objProc2, void *clientData, Tcl_Size objc, Tcl_Obj *const objv[]); /* 679 */
    int (*tcl_GetNumberFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, void **clientDataPtr, int *typePtr); /* 680 */
    int (*tcl_GetNumber) (Tcl_Interp *interp, const char *bytes, Tcl_Size numBytes, void **clientDataPtr, int *typePtr); /* 681 */
    int (*tcl_RemoveChannelMode) (Tcl_Interp *interp, Tcl_Channel chan, int mode); /* 682 */
    Tcl_Size (*tcl_GetEncodingNulLength) (Tcl_Encoding encoding); /* 683 */
    int (*tcl_GetWideUIntFromObj) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_WideUInt *uwidePtr); /* 684 */
    Tcl_Obj * (*tcl_DStringToObj) (Tcl_DString *dsPtr); /* 685 */
    int (*tcl_UtfNcmp) (const char *s1, const char *s2, size_t n); /* 686 */
    int (*tcl_UtfNcasecmp) (const char *s1, const char *s2, size_t n); /* 687 */
    Tcl_Obj * (*tcl_NewWideUIntObj) (Tcl_WideUInt wideValue); /* 688 */
    void (*tcl_SetWideUIntObj) (Tcl_Obj *objPtr, Tcl_WideUInt uwideValue); /* 689 */
    int (*tcl_IsEmpty) (Tcl_Obj *obj); /* 690 */
    const char * (*tcl_GetEncodingNameForUser) (Tcl_DString *bufPtr); /* 691 */
    int (*tcl_ListObjReverse) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_Obj **resultPtrPtr); /* 692 */
    int (*tcl_ListObjRepeat) (Tcl_Interp *interp, Tcl_Size repeatCount, Tcl_Size objc, Tcl_Obj *const objv[], Tcl_Obj **resultPtrPtr); /* 693 */
    int (*tcl_ListObjRange) (Tcl_Interp *interp, Tcl_Obj *objPtr, Tcl_Size start, Tcl_Size end, Tcl_Obj **resultPtrPtr); /* 694 */
    int (*tcl_UtfToNormalizedDString) (Tcl_Interp *interp, const char *bytes, Tcl_Size length, Tcl_UnicodeNormalizationForm normForm, int profile, Tcl_DString *dsPtr); /* 695 */
    int (*tcl_UtfToNormalized) (Tcl_Interp *interp, const char *bytes, Tcl_Size length, Tcl_UnicodeNormalizationForm normForm, int profile, char *bufPtr, Tcl_Size bufLen, Tcl_Size *lengthPtr); /* 696 */
    int (*tcl_ExternalToUtfEx) (Tcl_Interp *interp, Tcl_Encoding encoding, const char *src, Tcl_Size srcLen, int flags, Tcl_EncodingState *statePtr, char *dst, Tcl_Size dstLen, Tcl_Size *srcReadPtr, Tcl_Size *dstWrotePtr, Tcl_Size *dstCharsPtr); /* 697 */
    int (*tcl_UtfToExternalEx) (Tcl_Interp *interp, Tcl_Encoding encoding, const char *src, Tcl_Size srcLen, int flags, Tcl_EncodingState *statePtr, char *dst, Tcl_Size dstLen, Tcl_Size *srcReadPtr, Tcl_Size *dstWrotePtr, Tcl_Size *dstCharsPtr); /* 698 */
    int (*tcl_RegisterPostInitProc) (Tcl_PostInitProc *postInitProc, void *clientData); /* 699 */
    int (*tcl_UnregisterPostInitProc) (Tcl_PostInitProc *postInitProc, void *clientData); /* 700 */
    int (*tcl_ClearPostInitProcs) (void); /* 701 */
    void (*tclUnusedStubEntry) (void); /* 702 */
} TclStubs;

extern const TclStubs *tclStubsPtr;
const char *Tcl_InitStubs(Tcl_Interp *interp, const char *version, int exact, int magic);
#ifndef TCL_STUB_MAGIC
#define TCL_STUB_MAGIC ((int) 0xFCA3BACB + (int) sizeof(void *))
#endif
#ifndef TCL_NO_STUB_MACRO
#define Tcl_InitStubs(interp, version, exact) (Tcl_InitStubs)((interp), (version), (exact)|(TCL_MAJOR_VERSION<<8)|(TCL_MINOR_VERSION<<16), TCL_STUB_MAGIC)
#endif
/* generated USE_TCL_STUBS call redirection (Tcl 9.1 slot mapping) */
#ifdef USE_TCL_STUBS
#ifndef RTCL_STUB_MACROS_INCLUDED
#define RTCL_STUB_MACROS_INCLUDED
#define TclDictObjSize (tclStubsPtr->tclDictObjSize)
#define TclFSSplitPath (tclStubsPtr->tclFSSplitPath)
#define TclFreeObj (tclStubsPtr->tclFreeObj)
#define TclGetAliasObj (tclStubsPtr->tclGetAliasObj)
#define TclGetBytesFromObj (tclStubsPtr->tclGetBytesFromObj)
#define TclGetCharLength (tclStubsPtr->tclGetCharLength)
#define TclGetRange (tclStubsPtr->tclGetRange)
#define TclGetStringFromObj (tclStubsPtr->tclGetStringFromObj)
#define TclGetUniChar (tclStubsPtr->tclGetUniChar)
#define TclGetUnicodeFromObj (tclStubsPtr->tclGetUnicodeFromObj)
#define TclListObjGetElements (tclStubsPtr->tclListObjGetElements)
#define TclListObjLength (tclStubsPtr->tclListObjLength)
#define TclNumUtfChars (tclStubsPtr->tclNumUtfChars)
#define TclParseArgsObjv (tclStubsPtr->tclParseArgsObjv)
#define TclSplitList (tclStubsPtr->tclSplitList)
#define TclSplitPath (tclStubsPtr->tclSplitPath)
#define TclUnusedStubEntry (tclStubsPtr->tclUnusedStubEntry)
#define TclUtfAtIndex (tclStubsPtr->tclUtfAtIndex)
#define TclUtfCharComplete (tclStubsPtr->tclUtfCharComplete)
#define TclUtfNcasecmp (tclStubsPtr->tclUtfNcasecmp)
#define TclUtfNcmp (tclStubsPtr->tclUtfNcmp)
#define TclUtfNext (tclStubsPtr->tclUtfNext)
#define TclUtfPrev (tclStubsPtr->tclUtfPrev)
#define TclZipfs_Mount (tclStubsPtr->tclZipfs_Mount)
#define TclZipfs_MountBuffer (tclStubsPtr->tclZipfs_MountBuffer)
#define TclZipfs_TclLibrary (tclStubsPtr->tclZipfs_TclLibrary)
#define TclZipfs_Unmount (tclStubsPtr->tclZipfs_Unmount)
#define Tcl_Access (tclStubsPtr->tcl_Access)
#define Tcl_AlertNotifier (tclStubsPtr->tcl_AlertNotifier)
#define Tcl_Alloc (tclStubsPtr->tcl_Alloc)
#define Tcl_AllocStatBuf (tclStubsPtr->tcl_AllocStatBuf)
#define Tcl_AllowExceptions (tclStubsPtr->tcl_AllowExceptions)
#define Tcl_AppendAllObjTypes (tclStubsPtr->tcl_AppendAllObjTypes)
#define Tcl_AppendElement (tclStubsPtr->tcl_AppendElement)
#define Tcl_AppendExportList (tclStubsPtr->tcl_AppendExportList)
#define Tcl_AppendFormatToObj (tclStubsPtr->tcl_AppendFormatToObj)
#define Tcl_AppendLimitedToObj (tclStubsPtr->tcl_AppendLimitedToObj)
#define Tcl_AppendObjToErrorInfo (tclStubsPtr->tcl_AppendObjToErrorInfo)
#define Tcl_AppendObjToObj (tclStubsPtr->tcl_AppendObjToObj)
#define Tcl_AppendPrintfToObj (tclStubsPtr->tcl_AppendPrintfToObj)
#define Tcl_AppendResult (tclStubsPtr->tcl_AppendResult)
#define Tcl_AppendStringsToObj (tclStubsPtr->tcl_AppendStringsToObj)
#define Tcl_AppendToObj (tclStubsPtr->tcl_AppendToObj)
#define Tcl_AppendUnicodeToObj (tclStubsPtr->tcl_AppendUnicodeToObj)
#define Tcl_AsyncCreate (tclStubsPtr->tcl_AsyncCreate)
#define Tcl_AsyncDelete (tclStubsPtr->tcl_AsyncDelete)
#define Tcl_AsyncInvoke (tclStubsPtr->tcl_AsyncInvoke)
#define Tcl_AsyncMark (tclStubsPtr->tcl_AsyncMark)
#define Tcl_AsyncMarkFromSignal (tclStubsPtr->tcl_AsyncMarkFromSignal)
#define Tcl_AsyncReady (tclStubsPtr->tcl_AsyncReady)
#define Tcl_AttemptAlloc (tclStubsPtr->tcl_AttemptAlloc)
#define Tcl_AttemptDbCkalloc (tclStubsPtr->tcl_AttemptDbCkalloc)
#define Tcl_AttemptDbCkrealloc (tclStubsPtr->tcl_AttemptDbCkrealloc)
#define Tcl_AttemptRealloc (tclStubsPtr->tcl_AttemptRealloc)
#define Tcl_AttemptSetObjLength (tclStubsPtr->tcl_AttemptSetObjLength)
#define Tcl_BackgroundException (tclStubsPtr->tcl_BackgroundException)
#define Tcl_BadChannelOption (tclStubsPtr->tcl_BadChannelOption)
#define Tcl_CallWhenDeleted (tclStubsPtr->tcl_CallWhenDeleted)
#define Tcl_CancelEval (tclStubsPtr->tcl_CancelEval)
#define Tcl_CancelIdleCall (tclStubsPtr->tcl_CancelIdleCall)
#define Tcl_Canceled (tclStubsPtr->tcl_Canceled)
#define Tcl_ChannelBlockModeProc (tclStubsPtr->tcl_ChannelBlockModeProc)
#define Tcl_ChannelBuffered (tclStubsPtr->tcl_ChannelBuffered)
#define Tcl_ChannelClose2Proc (tclStubsPtr->tcl_ChannelClose2Proc)
#define Tcl_ChannelFlushProc (tclStubsPtr->tcl_ChannelFlushProc)
#define Tcl_ChannelGetHandleProc (tclStubsPtr->tcl_ChannelGetHandleProc)
#define Tcl_ChannelGetOptionProc (tclStubsPtr->tcl_ChannelGetOptionProc)
#define Tcl_ChannelHandlerProc (tclStubsPtr->tcl_ChannelHandlerProc)
#define Tcl_ChannelInputProc (tclStubsPtr->tcl_ChannelInputProc)
#define Tcl_ChannelName (tclStubsPtr->tcl_ChannelName)
#define Tcl_ChannelOutputProc (tclStubsPtr->tcl_ChannelOutputProc)
#define Tcl_ChannelSetOptionProc (tclStubsPtr->tcl_ChannelSetOptionProc)
#define Tcl_ChannelThreadActionProc (tclStubsPtr->tcl_ChannelThreadActionProc)
#define Tcl_ChannelTruncateProc (tclStubsPtr->tcl_ChannelTruncateProc)
#define Tcl_ChannelVersion (tclStubsPtr->tcl_ChannelVersion)
#define Tcl_ChannelWatchProc (tclStubsPtr->tcl_ChannelWatchProc)
#define Tcl_ChannelWideSeekProc (tclStubsPtr->tcl_ChannelWideSeekProc)
#define Tcl_Char16Len (tclStubsPtr->tcl_Char16Len)
#define Tcl_Char16ToUtfDString (tclStubsPtr->tcl_Char16ToUtfDString)
#define Tcl_Chdir (tclStubsPtr->tcl_Chdir)
#define Tcl_ClearChannelHandlers (tclStubsPtr->tcl_ClearChannelHandlers)
#define Tcl_ClearPostInitProcs (tclStubsPtr->tcl_ClearPostInitProcs)
#define Tcl_CloseEx (tclStubsPtr->tcl_CloseEx)
#define Tcl_CommandComplete (tclStubsPtr->tcl_CommandComplete)
#define Tcl_CommandTraceInfo (tclStubsPtr->tcl_CommandTraceInfo)
#define Tcl_Concat (tclStubsPtr->tcl_Concat)
#define Tcl_ConcatObj (tclStubsPtr->tcl_ConcatObj)
#define Tcl_ConditionFinalize (tclStubsPtr->tcl_ConditionFinalize)
#define Tcl_ConditionNotify (tclStubsPtr->tcl_ConditionNotify)
#define Tcl_ConditionWait (tclStubsPtr->tcl_ConditionWait)
#define Tcl_ConditionWait2 (tclStubsPtr->tcl_ConditionWait2)
#define Tcl_ConvertCountedElement (tclStubsPtr->tcl_ConvertCountedElement)
#define Tcl_ConvertElement (tclStubsPtr->tcl_ConvertElement)
#define Tcl_ConvertToType (tclStubsPtr->tcl_ConvertToType)
#define Tcl_CreateAlias (tclStubsPtr->tcl_CreateAlias)
#define Tcl_CreateAliasObj (tclStubsPtr->tcl_CreateAliasObj)
#define Tcl_CreateChannel (tclStubsPtr->tcl_CreateChannel)
#define Tcl_CreateChannelHandler (tclStubsPtr->tcl_CreateChannelHandler)
#define Tcl_CreateChild (tclStubsPtr->tcl_CreateChild)
#define Tcl_CreateCloseHandler (tclStubsPtr->tcl_CreateCloseHandler)
#define Tcl_CreateCommand (tclStubsPtr->tcl_CreateCommand)
#define Tcl_CreateEncoding (tclStubsPtr->tcl_CreateEncoding)
#define Tcl_CreateEnsemble (tclStubsPtr->tcl_CreateEnsemble)
#define Tcl_CreateEventSource (tclStubsPtr->tcl_CreateEventSource)
#define Tcl_CreateExitHandler (tclStubsPtr->tcl_CreateExitHandler)
#define Tcl_CreateFileHandler (tclStubsPtr->tcl_CreateFileHandler)
#define Tcl_CreateHashEntry (tclStubsPtr->tcl_CreateHashEntry)
#define Tcl_CreateInterp (tclStubsPtr->tcl_CreateInterp)
#define Tcl_CreateNamespace (tclStubsPtr->tcl_CreateNamespace)
#define Tcl_CreateObjCommand (tclStubsPtr->tcl_CreateObjCommand)
#define Tcl_CreateObjCommand2 (tclStubsPtr->tcl_CreateObjCommand2)
#define Tcl_CreateObjTrace (tclStubsPtr->tcl_CreateObjTrace)
#define Tcl_CreateObjTrace2 (tclStubsPtr->tcl_CreateObjTrace2)
#define Tcl_CreatePipe (tclStubsPtr->tcl_CreatePipe)
#define Tcl_CreateThread (tclStubsPtr->tcl_CreateThread)
#define Tcl_CreateThreadExitHandler (tclStubsPtr->tcl_CreateThreadExitHandler)
#define Tcl_CreateTimerHandler (tclStubsPtr->tcl_CreateTimerHandler)
#define Tcl_CreateTimerHandlerMicroSeconds (tclStubsPtr->tcl_CreateTimerHandlerMicroSeconds)
#define Tcl_CreateTrace (tclStubsPtr->tcl_CreateTrace)
#define Tcl_CutChannel (tclStubsPtr->tcl_CutChannel)
#define Tcl_DStringAppend (tclStubsPtr->tcl_DStringAppend)
#define Tcl_DStringAppendElement (tclStubsPtr->tcl_DStringAppendElement)
#define Tcl_DStringEndSublist (tclStubsPtr->tcl_DStringEndSublist)
#define Tcl_DStringFree (tclStubsPtr->tcl_DStringFree)
#define Tcl_DStringGetResult (tclStubsPtr->tcl_DStringGetResult)
#define Tcl_DStringInit (tclStubsPtr->tcl_DStringInit)
#define Tcl_DStringResult (tclStubsPtr->tcl_DStringResult)
#define Tcl_DStringSetLength (tclStubsPtr->tcl_DStringSetLength)
#define Tcl_DStringStartSublist (tclStubsPtr->tcl_DStringStartSublist)
#define Tcl_DStringToObj (tclStubsPtr->tcl_DStringToObj)
#define Tcl_DbCkalloc (tclStubsPtr->tcl_DbCkalloc)
#define Tcl_DbCkfree (tclStubsPtr->tcl_DbCkfree)
#define Tcl_DbCkrealloc (tclStubsPtr->tcl_DbCkrealloc)
#define Tcl_DbCreateHashEntry (tclStubsPtr->tcl_DbCreateHashEntry)
#define Tcl_DbDecrRefCount (tclStubsPtr->tcl_DbDecrRefCount)
#define Tcl_DbIncrRefCount (tclStubsPtr->tcl_DbIncrRefCount)
#define Tcl_DbIsShared (tclStubsPtr->tcl_DbIsShared)
#define Tcl_DbNewBignumObj (tclStubsPtr->tcl_DbNewBignumObj)
#define Tcl_DbNewByteArrayObj (tclStubsPtr->tcl_DbNewByteArrayObj)
#define Tcl_DbNewDictObj (tclStubsPtr->tcl_DbNewDictObj)
#define Tcl_DbNewDoubleObj (tclStubsPtr->tcl_DbNewDoubleObj)
#define Tcl_DbNewListObj (tclStubsPtr->tcl_DbNewListObj)
#define Tcl_DbNewObj (tclStubsPtr->tcl_DbNewObj)
#define Tcl_DbNewStringObj (tclStubsPtr->tcl_DbNewStringObj)
#define Tcl_DbNewWideIntObj (tclStubsPtr->tcl_DbNewWideIntObj)
#define Tcl_DecrRefCount (tclStubsPtr->tcl_DecrRefCount)
#define Tcl_DeleteAssocData (tclStubsPtr->tcl_DeleteAssocData)
#define Tcl_DeleteChannelHandler (tclStubsPtr->tcl_DeleteChannelHandler)
#define Tcl_DeleteCloseHandler (tclStubsPtr->tcl_DeleteCloseHandler)
#define Tcl_DeleteCommand (tclStubsPtr->tcl_DeleteCommand)
#define Tcl_DeleteCommandFromToken (tclStubsPtr->tcl_DeleteCommandFromToken)
#define Tcl_DeleteEventSource (tclStubsPtr->tcl_DeleteEventSource)
#define Tcl_DeleteEvents (tclStubsPtr->tcl_DeleteEvents)
#define Tcl_DeleteExitHandler (tclStubsPtr->tcl_DeleteExitHandler)
#define Tcl_DeleteFileHandler (tclStubsPtr->tcl_DeleteFileHandler)
#define Tcl_DeleteHashEntry (tclStubsPtr->tcl_DeleteHashEntry)
#define Tcl_DeleteHashTable (tclStubsPtr->tcl_DeleteHashTable)
#define Tcl_DeleteInterp (tclStubsPtr->tcl_DeleteInterp)
#define Tcl_DeleteNamespace (tclStubsPtr->tcl_DeleteNamespace)
#define Tcl_DeleteThreadExitHandler (tclStubsPtr->tcl_DeleteThreadExitHandler)
#define Tcl_DeleteTimerHandler (tclStubsPtr->tcl_DeleteTimerHandler)
#define Tcl_DeleteTrace (tclStubsPtr->tcl_DeleteTrace)
#define Tcl_DetachChannel (tclStubsPtr->tcl_DetachChannel)
#define Tcl_DetachPids (tclStubsPtr->tcl_DetachPids)
#define Tcl_DictObjDone (tclStubsPtr->tcl_DictObjDone)
#define Tcl_DictObjFirst (tclStubsPtr->tcl_DictObjFirst)
#define Tcl_DictObjGet (tclStubsPtr->tcl_DictObjGet)
#define Tcl_DictObjNext (tclStubsPtr->tcl_DictObjNext)
#define Tcl_DictObjPut (tclStubsPtr->tcl_DictObjPut)
#define Tcl_DictObjPutKeyList (tclStubsPtr->tcl_DictObjPutKeyList)
#define Tcl_DictObjRemove (tclStubsPtr->tcl_DictObjRemove)
#define Tcl_DictObjRemoveKeyList (tclStubsPtr->tcl_DictObjRemoveKeyList)
#define Tcl_DictObjSize (tclStubsPtr->tcl_DictObjSize)
#define Tcl_DiscardInterpState (tclStubsPtr->tcl_DiscardInterpState)
#define Tcl_DoOneEvent (tclStubsPtr->tcl_DoOneEvent)
#define Tcl_DoWhenIdle (tclStubsPtr->tcl_DoWhenIdle)
#define Tcl_DontCallWhenDeleted (tclStubsPtr->tcl_DontCallWhenDeleted)
#define Tcl_DumpActiveMemory (tclStubsPtr->tcl_DumpActiveMemory)
#define Tcl_DuplicateObj (tclStubsPtr->tcl_DuplicateObj)
#define Tcl_Eof (tclStubsPtr->tcl_Eof)
#define Tcl_ErrnoId (tclStubsPtr->tcl_ErrnoId)
#define Tcl_ErrnoMsg (tclStubsPtr->tcl_ErrnoMsg)
#define Tcl_EvalEx (tclStubsPtr->tcl_EvalEx)
#define Tcl_EvalFile (tclStubsPtr->tcl_EvalFile)
#define Tcl_EvalObjEx (tclStubsPtr->tcl_EvalObjEx)
#define Tcl_EvalObjv (tclStubsPtr->tcl_EvalObjv)
#define Tcl_EvalTokensStandard (tclStubsPtr->tcl_EvalTokensStandard)
#define Tcl_EventuallyFree (tclStubsPtr->tcl_EventuallyFree)
#define Tcl_Exit (tclStubsPtr->tcl_Exit)
#define Tcl_ExitThread (tclStubsPtr->tcl_ExitThread)
#define Tcl_Export (tclStubsPtr->tcl_Export)
#define Tcl_ExposeCommand (tclStubsPtr->tcl_ExposeCommand)
#define Tcl_ExprBoolean (tclStubsPtr->tcl_ExprBoolean)
#define Tcl_ExprBooleanObj (tclStubsPtr->tcl_ExprBooleanObj)
#define Tcl_ExprDouble (tclStubsPtr->tcl_ExprDouble)
#define Tcl_ExprDoubleObj (tclStubsPtr->tcl_ExprDoubleObj)
#define Tcl_ExprLong (tclStubsPtr->tcl_ExprLong)
#define Tcl_ExprLongObj (tclStubsPtr->tcl_ExprLongObj)
#define Tcl_ExprObj (tclStubsPtr->tcl_ExprObj)
#define Tcl_ExprString (tclStubsPtr->tcl_ExprString)
#define Tcl_ExternalToUtf (tclStubsPtr->tcl_ExternalToUtf)
#define Tcl_ExternalToUtfDString (tclStubsPtr->tcl_ExternalToUtfDString)
#define Tcl_ExternalToUtfDStringEx (tclStubsPtr->tcl_ExternalToUtfDStringEx)
#define Tcl_ExternalToUtfEx (tclStubsPtr->tcl_ExternalToUtfEx)
#define Tcl_FSAccess (tclStubsPtr->tcl_FSAccess)
#define Tcl_FSChdir (tclStubsPtr->tcl_FSChdir)
#define Tcl_FSConvertToPathType (tclStubsPtr->tcl_FSConvertToPathType)
#define Tcl_FSCopyDirectory (tclStubsPtr->tcl_FSCopyDirectory)
#define Tcl_FSCopyFile (tclStubsPtr->tcl_FSCopyFile)
#define Tcl_FSCreateDirectory (tclStubsPtr->tcl_FSCreateDirectory)
#define Tcl_FSData (tclStubsPtr->tcl_FSData)
#define Tcl_FSDeleteFile (tclStubsPtr->tcl_FSDeleteFile)
#define Tcl_FSEqualPaths (tclStubsPtr->tcl_FSEqualPaths)
#define Tcl_FSEvalFile (tclStubsPtr->tcl_FSEvalFile)
#define Tcl_FSEvalFileEx (tclStubsPtr->tcl_FSEvalFileEx)
#define Tcl_FSFileAttrStrings (tclStubsPtr->tcl_FSFileAttrStrings)
#define Tcl_FSFileAttrsGet (tclStubsPtr->tcl_FSFileAttrsGet)
#define Tcl_FSFileAttrsSet (tclStubsPtr->tcl_FSFileAttrsSet)
#define Tcl_FSFileSystemInfo (tclStubsPtr->tcl_FSFileSystemInfo)
#define Tcl_FSGetCwd (tclStubsPtr->tcl_FSGetCwd)
#define Tcl_FSGetFileSystemForPath (tclStubsPtr->tcl_FSGetFileSystemForPath)
#define Tcl_FSGetInternalRep (tclStubsPtr->tcl_FSGetInternalRep)
#define Tcl_FSGetNativePath (tclStubsPtr->tcl_FSGetNativePath)
#define Tcl_FSGetNormalizedPath (tclStubsPtr->tcl_FSGetNormalizedPath)
#define Tcl_FSGetPathType (tclStubsPtr->tcl_FSGetPathType)
#define Tcl_FSGetTranslatedPath (tclStubsPtr->tcl_FSGetTranslatedPath)
#define Tcl_FSGetTranslatedStringPath (tclStubsPtr->tcl_FSGetTranslatedStringPath)
#define Tcl_FSJoinPath (tclStubsPtr->tcl_FSJoinPath)
#define Tcl_FSJoinToPath (tclStubsPtr->tcl_FSJoinToPath)
#define Tcl_FSLink (tclStubsPtr->tcl_FSLink)
#define Tcl_FSListVolumes (tclStubsPtr->tcl_FSListVolumes)
#define Tcl_FSLoadFile (tclStubsPtr->tcl_FSLoadFile)
#define Tcl_FSLstat (tclStubsPtr->tcl_FSLstat)
#define Tcl_FSMatchInDirectory (tclStubsPtr->tcl_FSMatchInDirectory)
#define Tcl_FSMountsChanged (tclStubsPtr->tcl_FSMountsChanged)
#define Tcl_FSNewNativePath (tclStubsPtr->tcl_FSNewNativePath)
#define Tcl_FSOpenFileChannel (tclStubsPtr->tcl_FSOpenFileChannel)
#define Tcl_FSPathSeparator (tclStubsPtr->tcl_FSPathSeparator)
#define Tcl_FSRegister (tclStubsPtr->tcl_FSRegister)
#define Tcl_FSRemoveDirectory (tclStubsPtr->tcl_FSRemoveDirectory)
#define Tcl_FSRenameFile (tclStubsPtr->tcl_FSRenameFile)
#define Tcl_FSSplitPath (tclStubsPtr->tcl_FSSplitPath)
#define Tcl_FSStat (tclStubsPtr->tcl_FSStat)
#define Tcl_FSTildeExpand (tclStubsPtr->tcl_FSTildeExpand)
#define Tcl_FSUnloadFile (tclStubsPtr->tcl_FSUnloadFile)
#define Tcl_FSUnregister (tclStubsPtr->tcl_FSUnregister)
#define Tcl_FSUtime (tclStubsPtr->tcl_FSUtime)
#define Tcl_FetchInternalRep (tclStubsPtr->tcl_FetchInternalRep)
#define Tcl_Finalize (tclStubsPtr->tcl_Finalize)
#define Tcl_FinalizeNotifier (tclStubsPtr->tcl_FinalizeNotifier)
#define Tcl_FinalizeThread (tclStubsPtr->tcl_FinalizeThread)
#define Tcl_FindCommand (tclStubsPtr->tcl_FindCommand)
#define Tcl_FindEnsemble (tclStubsPtr->tcl_FindEnsemble)
#define Tcl_FindNamespace (tclStubsPtr->tcl_FindNamespace)
#define Tcl_FindSymbol (tclStubsPtr->tcl_FindSymbol)
#define Tcl_FirstHashEntry (tclStubsPtr->tcl_FirstHashEntry)
#define Tcl_Flush (tclStubsPtr->tcl_Flush)
#define Tcl_ForgetImport (tclStubsPtr->tcl_ForgetImport)
#define Tcl_Format (tclStubsPtr->tcl_Format)
#define Tcl_Free (tclStubsPtr->tcl_Free)
#define Tcl_FreeEncoding (tclStubsPtr->tcl_FreeEncoding)
#define Tcl_FreeInternalRep (tclStubsPtr->tcl_FreeInternalRep)
#define Tcl_FreeParse (tclStubsPtr->tcl_FreeParse)
#define Tcl_GetAccessTimeFromStat (tclStubsPtr->tcl_GetAccessTimeFromStat)
#define Tcl_GetAliasObj (tclStubsPtr->tcl_GetAliasObj)
#define Tcl_GetAllocMutex (tclStubsPtr->tcl_GetAllocMutex)
#define Tcl_GetAssocData (tclStubsPtr->tcl_GetAssocData)
#define Tcl_GetBignumFromObj (tclStubsPtr->tcl_GetBignumFromObj)
#define Tcl_GetBlockSizeFromStat (tclStubsPtr->tcl_GetBlockSizeFromStat)
#define Tcl_GetBlocksFromStat (tclStubsPtr->tcl_GetBlocksFromStat)
#define Tcl_GetBool (tclStubsPtr->tcl_GetBool)
#define Tcl_GetBoolFromObj (tclStubsPtr->tcl_GetBoolFromObj)
#define Tcl_GetBytesFromObj (tclStubsPtr->tcl_GetBytesFromObj)
#define Tcl_GetChangeTimeFromStat (tclStubsPtr->tcl_GetChangeTimeFromStat)
#define Tcl_GetChannel (tclStubsPtr->tcl_GetChannel)
#define Tcl_GetChannelBufferSize (tclStubsPtr->tcl_GetChannelBufferSize)
#define Tcl_GetChannelError (tclStubsPtr->tcl_GetChannelError)
#define Tcl_GetChannelErrorInterp (tclStubsPtr->tcl_GetChannelErrorInterp)
#define Tcl_GetChannelHandle (tclStubsPtr->tcl_GetChannelHandle)
#define Tcl_GetChannelInstanceData (tclStubsPtr->tcl_GetChannelInstanceData)
#define Tcl_GetChannelMode (tclStubsPtr->tcl_GetChannelMode)
#define Tcl_GetChannelName (tclStubsPtr->tcl_GetChannelName)
#define Tcl_GetChannelNames (tclStubsPtr->tcl_GetChannelNames)
#define Tcl_GetChannelNamesEx (tclStubsPtr->tcl_GetChannelNamesEx)
#define Tcl_GetChannelOption (tclStubsPtr->tcl_GetChannelOption)
#define Tcl_GetChannelThread (tclStubsPtr->tcl_GetChannelThread)
#define Tcl_GetChannelType (tclStubsPtr->tcl_GetChannelType)
#define Tcl_GetCharLength (tclStubsPtr->tcl_GetCharLength)
#define Tcl_GetChild (tclStubsPtr->tcl_GetChild)
#define Tcl_GetCommandFromObj (tclStubsPtr->tcl_GetCommandFromObj)
#define Tcl_GetCommandFullName (tclStubsPtr->tcl_GetCommandFullName)
#define Tcl_GetCommandInfo (tclStubsPtr->tcl_GetCommandInfo)
#define Tcl_GetCommandInfoFromToken (tclStubsPtr->tcl_GetCommandInfoFromToken)
#define Tcl_GetCommandName (tclStubsPtr->tcl_GetCommandName)
#define Tcl_GetCurrentNamespace (tclStubsPtr->tcl_GetCurrentNamespace)
#define Tcl_GetCurrentThread (tclStubsPtr->tcl_GetCurrentThread)
#define Tcl_GetCwd (tclStubsPtr->tcl_GetCwd)
#define Tcl_GetDayTime (tclStubsPtr->tcl_GetDayTime)
#define Tcl_GetDeviceTypeFromStat (tclStubsPtr->tcl_GetDeviceTypeFromStat)
#define Tcl_GetDouble (tclStubsPtr->tcl_GetDouble)
#define Tcl_GetDoubleFromObj (tclStubsPtr->tcl_GetDoubleFromObj)
#define Tcl_GetEncoding (tclStubsPtr->tcl_GetEncoding)
#define Tcl_GetEncodingFromObj (tclStubsPtr->tcl_GetEncodingFromObj)
#define Tcl_GetEncodingName (tclStubsPtr->tcl_GetEncodingName)
#define Tcl_GetEncodingNameForUser (tclStubsPtr->tcl_GetEncodingNameForUser)
#define Tcl_GetEncodingNameFromEnvironment (tclStubsPtr->tcl_GetEncodingNameFromEnvironment)
#define Tcl_GetEncodingNames (tclStubsPtr->tcl_GetEncodingNames)
#define Tcl_GetEncodingNulLength (tclStubsPtr->tcl_GetEncodingNulLength)
#define Tcl_GetEncodingSearchPath (tclStubsPtr->tcl_GetEncodingSearchPath)
#define Tcl_GetEnsembleFlags (tclStubsPtr->tcl_GetEnsembleFlags)
#define Tcl_GetEnsembleMappingDict (tclStubsPtr->tcl_GetEnsembleMappingDict)
#define Tcl_GetEnsembleNamespace (tclStubsPtr->tcl_GetEnsembleNamespace)
#define Tcl_GetEnsembleParameterList (tclStubsPtr->tcl_GetEnsembleParameterList)
#define Tcl_GetEnsembleSubcommandList (tclStubsPtr->tcl_GetEnsembleSubcommandList)
#define Tcl_GetEnsembleUnknownHandler (tclStubsPtr->tcl_GetEnsembleUnknownHandler)
#define Tcl_GetErrno (tclStubsPtr->tcl_GetErrno)
#define Tcl_GetErrorLine (tclStubsPtr->tcl_GetErrorLine)
#define Tcl_GetFSDeviceFromStat (tclStubsPtr->tcl_GetFSDeviceFromStat)
#define Tcl_GetFSInodeFromStat (tclStubsPtr->tcl_GetFSInodeFromStat)
#define Tcl_GetGlobalNamespace (tclStubsPtr->tcl_GetGlobalNamespace)
#define Tcl_GetGroupIdFromStat (tclStubsPtr->tcl_GetGroupIdFromStat)
#define Tcl_GetHostName (tclStubsPtr->tcl_GetHostName)
#define Tcl_GetIndexFromObjStruct (tclStubsPtr->tcl_GetIndexFromObjStruct)
#define Tcl_GetInt (tclStubsPtr->tcl_GetInt)
#define Tcl_GetIntForIndex (tclStubsPtr->tcl_GetIntForIndex)
#define Tcl_GetIntFromObj (tclStubsPtr->tcl_GetIntFromObj)
#define Tcl_GetInterpPath (tclStubsPtr->tcl_GetInterpPath)
#define Tcl_GetLinkCountFromStat (tclStubsPtr->tcl_GetLinkCountFromStat)
#define Tcl_GetLongFromObj (tclStubsPtr->tcl_GetLongFromObj)
#define Tcl_GetModeFromStat (tclStubsPtr->tcl_GetModeFromStat)
#define Tcl_GetModificationTimeFromStat (tclStubsPtr->tcl_GetModificationTimeFromStat)
#define Tcl_GetMonotonicTime (tclStubsPtr->tcl_GetMonotonicTime)
#define Tcl_GetNameOfExecutable (tclStubsPtr->tcl_GetNameOfExecutable)
#define Tcl_GetNamespaceUnknownHandler (tclStubsPtr->tcl_GetNamespaceUnknownHandler)
#define Tcl_GetNumber (tclStubsPtr->tcl_GetNumber)
#define Tcl_GetNumberFromObj (tclStubsPtr->tcl_GetNumberFromObj)
#define Tcl_GetObjResult (tclStubsPtr->tcl_GetObjResult)
#define Tcl_GetObjType (tclStubsPtr->tcl_GetObjType)
#define Tcl_GetOpenFile (tclStubsPtr->tcl_GetOpenFile)
#define Tcl_GetParent (tclStubsPtr->tcl_GetParent)
#define Tcl_GetPathType (tclStubsPtr->tcl_GetPathType)
#define Tcl_GetRange (tclStubsPtr->tcl_GetRange)
#define Tcl_GetRegExpFromObj (tclStubsPtr->tcl_GetRegExpFromObj)
#define Tcl_GetReturnOptions (tclStubsPtr->tcl_GetReturnOptions)
#define Tcl_GetServiceMode (tclStubsPtr->tcl_GetServiceMode)
#define Tcl_GetSizeFromStat (tclStubsPtr->tcl_GetSizeFromStat)
#define Tcl_GetSizeIntFromObj (tclStubsPtr->tcl_GetSizeIntFromObj)
#define Tcl_GetStackedChannel (tclStubsPtr->tcl_GetStackedChannel)
#define Tcl_GetStartupScript (tclStubsPtr->tcl_GetStartupScript)
#define Tcl_GetStdChannel (tclStubsPtr->tcl_GetStdChannel)
#define Tcl_GetStringFromObj (tclStubsPtr->tcl_GetStringFromObj)
#define Tcl_GetThreadData (tclStubsPtr->tcl_GetThreadData)
#define Tcl_GetTime (tclStubsPtr->tcl_GetTime)
#define Tcl_GetTopChannel (tclStubsPtr->tcl_GetTopChannel)
#define Tcl_GetUniChar (tclStubsPtr->tcl_GetUniChar)
#define Tcl_GetUnicodeFromObj (tclStubsPtr->tcl_GetUnicodeFromObj)
#define Tcl_GetUserIdFromStat (tclStubsPtr->tcl_GetUserIdFromStat)
#define Tcl_GetVar2 (tclStubsPtr->tcl_GetVar2)
#define Tcl_GetVar2Ex (tclStubsPtr->tcl_GetVar2Ex)
#define Tcl_GetVersion (tclStubsPtr->tcl_GetVersion)
#define Tcl_GetWideIntFromObj (tclStubsPtr->tcl_GetWideIntFromObj)
#define Tcl_GetWideUIntFromObj (tclStubsPtr->tcl_GetWideUIntFromObj)
#define Tcl_Gets (tclStubsPtr->tcl_Gets)
#define Tcl_GetsObj (tclStubsPtr->tcl_GetsObj)
#define Tcl_HasStringRep (tclStubsPtr->tcl_HasStringRep)
#define Tcl_HashStats (tclStubsPtr->tcl_HashStats)
#define Tcl_HideCommand (tclStubsPtr->tcl_HideCommand)
#define Tcl_Import (tclStubsPtr->tcl_Import)
#define Tcl_IncrRefCount (tclStubsPtr->tcl_IncrRefCount)
#define Tcl_Init (tclStubsPtr->tcl_Init)
#define Tcl_InitBignumFromDouble (tclStubsPtr->tcl_InitBignumFromDouble)
#define Tcl_InitCustomHashTable (tclStubsPtr->tcl_InitCustomHashTable)
#define Tcl_InitHashTable (tclStubsPtr->tcl_InitHashTable)
#define Tcl_InitMemory (tclStubsPtr->tcl_InitMemory)
#define Tcl_InitNotifier (tclStubsPtr->tcl_InitNotifier)
#define Tcl_InitObjHashTable (tclStubsPtr->tcl_InitObjHashTable)
#define Tcl_InitStringRep (tclStubsPtr->tcl_InitStringRep)
#define Tcl_InputBlocked (tclStubsPtr->tcl_InputBlocked)
#define Tcl_InputBuffered (tclStubsPtr->tcl_InputBuffered)
#define Tcl_InterpActive (tclStubsPtr->tcl_InterpActive)
#define Tcl_InterpDeleted (tclStubsPtr->tcl_InterpDeleted)
#define Tcl_InvalidateStringRep (tclStubsPtr->tcl_InvalidateStringRep)
#define Tcl_IsChannelExisting (tclStubsPtr->tcl_IsChannelExisting)
#define Tcl_IsChannelRegistered (tclStubsPtr->tcl_IsChannelRegistered)
#define Tcl_IsChannelShared (tclStubsPtr->tcl_IsChannelShared)
#define Tcl_IsEmpty (tclStubsPtr->tcl_IsEmpty)
#define Tcl_IsEnsemble (tclStubsPtr->tcl_IsEnsemble)
#define Tcl_IsSafe (tclStubsPtr->tcl_IsSafe)
#define Tcl_IsShared (tclStubsPtr->tcl_IsShared)
#define Tcl_IsStandardChannel (tclStubsPtr->tcl_IsStandardChannel)
#define Tcl_JoinPath (tclStubsPtr->tcl_JoinPath)
#define Tcl_JoinThread (tclStubsPtr->tcl_JoinThread)
#define Tcl_LimitAddHandler (tclStubsPtr->tcl_LimitAddHandler)
#define Tcl_LimitCheck (tclStubsPtr->tcl_LimitCheck)
#define Tcl_LimitExceeded (tclStubsPtr->tcl_LimitExceeded)
#define Tcl_LimitGetCommands (tclStubsPtr->tcl_LimitGetCommands)
#define Tcl_LimitGetGranularity (tclStubsPtr->tcl_LimitGetGranularity)
#define Tcl_LimitGetTime (tclStubsPtr->tcl_LimitGetTime)
#define Tcl_LimitGetTime2 (tclStubsPtr->tcl_LimitGetTime2)
#define Tcl_LimitReady (tclStubsPtr->tcl_LimitReady)
#define Tcl_LimitRemoveHandler (tclStubsPtr->tcl_LimitRemoveHandler)
#define Tcl_LimitSetCommands (tclStubsPtr->tcl_LimitSetCommands)
#define Tcl_LimitSetGranularity (tclStubsPtr->tcl_LimitSetGranularity)
#define Tcl_LimitSetTime (tclStubsPtr->tcl_LimitSetTime)
#define Tcl_LimitSetTime2 (tclStubsPtr->tcl_LimitSetTime2)
#define Tcl_LimitTypeEnabled (tclStubsPtr->tcl_LimitTypeEnabled)
#define Tcl_LimitTypeExceeded (tclStubsPtr->tcl_LimitTypeExceeded)
#define Tcl_LimitTypeReset (tclStubsPtr->tcl_LimitTypeReset)
#define Tcl_LimitTypeSet (tclStubsPtr->tcl_LimitTypeSet)
#define Tcl_LinkArray (tclStubsPtr->tcl_LinkArray)
#define Tcl_LinkVar (tclStubsPtr->tcl_LinkVar)
#define Tcl_ListObjAppendElement (tclStubsPtr->tcl_ListObjAppendElement)
#define Tcl_ListObjAppendList (tclStubsPtr->tcl_ListObjAppendList)
#define Tcl_ListObjGetElements (tclStubsPtr->tcl_ListObjGetElements)
#define Tcl_ListObjIndex (tclStubsPtr->tcl_ListObjIndex)
#define Tcl_ListObjLength (tclStubsPtr->tcl_ListObjLength)
#define Tcl_ListObjRange (tclStubsPtr->tcl_ListObjRange)
#define Tcl_ListObjRepeat (tclStubsPtr->tcl_ListObjRepeat)
#define Tcl_ListObjReplace (tclStubsPtr->tcl_ListObjReplace)
#define Tcl_ListObjReverse (tclStubsPtr->tcl_ListObjReverse)
#define Tcl_LoadFile (tclStubsPtr->tcl_LoadFile)
#define Tcl_LogCommandInfo (tclStubsPtr->tcl_LogCommandInfo)
#define Tcl_MakeFileChannel (tclStubsPtr->tcl_MakeFileChannel)
#define Tcl_MakeTcpClientChannel (tclStubsPtr->tcl_MakeTcpClientChannel)
#define Tcl_Merge (tclStubsPtr->tcl_Merge)
#define Tcl_MutexFinalize (tclStubsPtr->tcl_MutexFinalize)
#define Tcl_MutexLock (tclStubsPtr->tcl_MutexLock)
#define Tcl_MutexUnlock (tclStubsPtr->tcl_MutexUnlock)
#define Tcl_NRAddCallback (tclStubsPtr->tcl_NRAddCallback)
#define Tcl_NRCallObjProc (tclStubsPtr->tcl_NRCallObjProc)
#define Tcl_NRCallObjProc2 (tclStubsPtr->tcl_NRCallObjProc2)
#define Tcl_NRCmdSwap (tclStubsPtr->tcl_NRCmdSwap)
#define Tcl_NRCreateCommand (tclStubsPtr->tcl_NRCreateCommand)
#define Tcl_NRCreateCommand2 (tclStubsPtr->tcl_NRCreateCommand2)
#define Tcl_NREvalObj (tclStubsPtr->tcl_NREvalObj)
#define Tcl_NREvalObjv (tclStubsPtr->tcl_NREvalObjv)
#define Tcl_NRExprObj (tclStubsPtr->tcl_NRExprObj)
#define Tcl_NRSubstObj (tclStubsPtr->tcl_NRSubstObj)
#define Tcl_NewBignumObj (tclStubsPtr->tcl_NewBignumObj)
#define Tcl_NewByteArrayObj (tclStubsPtr->tcl_NewByteArrayObj)
#define Tcl_NewDictObj (tclStubsPtr->tcl_NewDictObj)
#define Tcl_NewDoubleObj (tclStubsPtr->tcl_NewDoubleObj)
#define Tcl_NewListObj (tclStubsPtr->tcl_NewListObj)
#define Tcl_NewObj (tclStubsPtr->tcl_NewObj)
#define Tcl_NewStringObj (tclStubsPtr->tcl_NewStringObj)
#define Tcl_NewUnicodeObj (tclStubsPtr->tcl_NewUnicodeObj)
#define Tcl_NewWideIntObj (tclStubsPtr->tcl_NewWideIntObj)
#define Tcl_NewWideUIntObj (tclStubsPtr->tcl_NewWideUIntObj)
#define Tcl_NextHashEntry (tclStubsPtr->tcl_NextHashEntry)
#define Tcl_NotifyChannel (tclStubsPtr->tcl_NotifyChannel)
#define Tcl_NumUtfChars (tclStubsPtr->tcl_NumUtfChars)
#define Tcl_ObjGetVar2 (tclStubsPtr->tcl_ObjGetVar2)
#define Tcl_ObjPrintf (tclStubsPtr->tcl_ObjPrintf)
#define Tcl_ObjSetVar2 (tclStubsPtr->tcl_ObjSetVar2)
#define Tcl_OpenCommandChannel (tclStubsPtr->tcl_OpenCommandChannel)
#define Tcl_OpenFileChannel (tclStubsPtr->tcl_OpenFileChannel)
#define Tcl_OpenTcpClient (tclStubsPtr->tcl_OpenTcpClient)
#define Tcl_OpenTcpServer (tclStubsPtr->tcl_OpenTcpServer)
#define Tcl_OpenTcpServerEx (tclStubsPtr->tcl_OpenTcpServerEx)
#define Tcl_OutputBuffered (tclStubsPtr->tcl_OutputBuffered)
#define Tcl_Panic (tclStubsPtr->tcl_Panic)
#define Tcl_ParseArgsObjv (tclStubsPtr->tcl_ParseArgsObjv)
#define Tcl_ParseBraces (tclStubsPtr->tcl_ParseBraces)
#define Tcl_ParseCommand (tclStubsPtr->tcl_ParseCommand)
#define Tcl_ParseExpr (tclStubsPtr->tcl_ParseExpr)
#define Tcl_ParseQuotedString (tclStubsPtr->tcl_ParseQuotedString)
#define Tcl_ParseVar (tclStubsPtr->tcl_ParseVar)
#define Tcl_ParseVarName (tclStubsPtr->tcl_ParseVarName)
#define Tcl_PkgPresentEx (tclStubsPtr->tcl_PkgPresentEx)
#define Tcl_PkgProvideEx (tclStubsPtr->tcl_PkgProvideEx)
#define Tcl_PkgRequireEx (tclStubsPtr->tcl_PkgRequireEx)
#define Tcl_PkgRequireProc (tclStubsPtr->tcl_PkgRequireProc)
#define Tcl_PosixError (tclStubsPtr->tcl_PosixError)
#define Tcl_Preserve (tclStubsPtr->tcl_Preserve)
#define Tcl_PrintDouble (tclStubsPtr->tcl_PrintDouble)
#define Tcl_ProcObjCmd (tclStubsPtr->tcl_ProcObjCmd)
#define Tcl_PutEnv (tclStubsPtr->tcl_PutEnv)
#define Tcl_QueryTimeProc (tclStubsPtr->tcl_QueryTimeProc)
#define Tcl_QueueEvent (tclStubsPtr->tcl_QueueEvent)
#define Tcl_Read (tclStubsPtr->tcl_Read)
#define Tcl_ReadChars (tclStubsPtr->tcl_ReadChars)
#define Tcl_ReadRaw (tclStubsPtr->tcl_ReadRaw)
#define Tcl_Realloc (tclStubsPtr->tcl_Realloc)
#define Tcl_ReapDetachedProcs (tclStubsPtr->tcl_ReapDetachedProcs)
#define Tcl_RecordAndEval (tclStubsPtr->tcl_RecordAndEval)
#define Tcl_RecordAndEvalObj (tclStubsPtr->tcl_RecordAndEvalObj)
#define Tcl_RegExpCompile (tclStubsPtr->tcl_RegExpCompile)
#define Tcl_RegExpExec (tclStubsPtr->tcl_RegExpExec)
#define Tcl_RegExpExecObj (tclStubsPtr->tcl_RegExpExecObj)
#define Tcl_RegExpGetInfo (tclStubsPtr->tcl_RegExpGetInfo)
#define Tcl_RegExpMatch (tclStubsPtr->tcl_RegExpMatch)
#define Tcl_RegExpMatchObj (tclStubsPtr->tcl_RegExpMatchObj)
#define Tcl_RegExpRange (tclStubsPtr->tcl_RegExpRange)
#define Tcl_RegisterChannel (tclStubsPtr->tcl_RegisterChannel)
#define Tcl_RegisterConfig (tclStubsPtr->tcl_RegisterConfig)
#define Tcl_RegisterObjType (tclStubsPtr->tcl_RegisterObjType)
#define Tcl_RegisterPostInitProc (tclStubsPtr->tcl_RegisterPostInitProc)
#define Tcl_Release (tclStubsPtr->tcl_Release)
#define Tcl_RemoveChannelMode (tclStubsPtr->tcl_RemoveChannelMode)
#define Tcl_ResetResult (tclStubsPtr->tcl_ResetResult)
#define Tcl_RestoreInterpState (tclStubsPtr->tcl_RestoreInterpState)
#define Tcl_SaveInterpState (tclStubsPtr->tcl_SaveInterpState)
#define Tcl_ScanCountedElement (tclStubsPtr->tcl_ScanCountedElement)
#define Tcl_ScanElement (tclStubsPtr->tcl_ScanElement)
#define Tcl_Seek (tclStubsPtr->tcl_Seek)
#define Tcl_ServiceAll (tclStubsPtr->tcl_ServiceAll)
#define Tcl_ServiceEvent (tclStubsPtr->tcl_ServiceEvent)
#define Tcl_ServiceModeHook (tclStubsPtr->tcl_ServiceModeHook)
#define Tcl_SetAssocData (tclStubsPtr->tcl_SetAssocData)
#define Tcl_SetBignumObj (tclStubsPtr->tcl_SetBignumObj)
#define Tcl_SetByteArrayLength (tclStubsPtr->tcl_SetByteArrayLength)
#define Tcl_SetByteArrayObj (tclStubsPtr->tcl_SetByteArrayObj)
#define Tcl_SetChannelBufferSize (tclStubsPtr->tcl_SetChannelBufferSize)
#define Tcl_SetChannelError (tclStubsPtr->tcl_SetChannelError)
#define Tcl_SetChannelErrorInterp (tclStubsPtr->tcl_SetChannelErrorInterp)
#define Tcl_SetChannelOption (tclStubsPtr->tcl_SetChannelOption)
#define Tcl_SetCommandInfo (tclStubsPtr->tcl_SetCommandInfo)
#define Tcl_SetCommandInfoFromToken (tclStubsPtr->tcl_SetCommandInfoFromToken)
#define Tcl_SetDoubleObj (tclStubsPtr->tcl_SetDoubleObj)
#define Tcl_SetEncodingSearchPath (tclStubsPtr->tcl_SetEncodingSearchPath)
#define Tcl_SetEnsembleFlags (tclStubsPtr->tcl_SetEnsembleFlags)
#define Tcl_SetEnsembleMappingDict (tclStubsPtr->tcl_SetEnsembleMappingDict)
#define Tcl_SetEnsembleParameterList (tclStubsPtr->tcl_SetEnsembleParameterList)
#define Tcl_SetEnsembleSubcommandList (tclStubsPtr->tcl_SetEnsembleSubcommandList)
#define Tcl_SetEnsembleUnknownHandler (tclStubsPtr->tcl_SetEnsembleUnknownHandler)
#define Tcl_SetErrno (tclStubsPtr->tcl_SetErrno)
#define Tcl_SetErrorCode (tclStubsPtr->tcl_SetErrorCode)
#define Tcl_SetErrorLine (tclStubsPtr->tcl_SetErrorLine)
#define Tcl_SetListObj (tclStubsPtr->tcl_SetListObj)
#define Tcl_SetMainLoop (tclStubsPtr->tcl_SetMainLoop)
#define Tcl_SetMaxBlockTime (tclStubsPtr->tcl_SetMaxBlockTime)
#define Tcl_SetMaxBlockTime2 (tclStubsPtr->tcl_SetMaxBlockTime2)
#define Tcl_SetNamespaceUnknownHandler (tclStubsPtr->tcl_SetNamespaceUnknownHandler)
#define Tcl_SetNotifier (tclStubsPtr->tcl_SetNotifier)
#define Tcl_SetObjErrorCode (tclStubsPtr->tcl_SetObjErrorCode)
#define Tcl_SetObjLength (tclStubsPtr->tcl_SetObjLength)
#define Tcl_SetObjResult (tclStubsPtr->tcl_SetObjResult)
#define Tcl_SetRecursionLimit (tclStubsPtr->tcl_SetRecursionLimit)
#define Tcl_SetReturnOptions (tclStubsPtr->tcl_SetReturnOptions)
#define Tcl_SetServiceMode (tclStubsPtr->tcl_SetServiceMode)
#define Tcl_SetStartupScript (tclStubsPtr->tcl_SetStartupScript)
#define Tcl_SetStdChannel (tclStubsPtr->tcl_SetStdChannel)
#define Tcl_SetStringObj (tclStubsPtr->tcl_SetStringObj)
#define Tcl_SetSystemEncoding (tclStubsPtr->tcl_SetSystemEncoding)
#define Tcl_SetTimeProc (tclStubsPtr->tcl_SetTimeProc)
#define Tcl_SetTimer (tclStubsPtr->tcl_SetTimer)
#define Tcl_SetTimer2 (tclStubsPtr->tcl_SetTimer2)
#define Tcl_SetUnicodeObj (tclStubsPtr->tcl_SetUnicodeObj)
#define Tcl_SetVar2 (tclStubsPtr->tcl_SetVar2)
#define Tcl_SetVar2Ex (tclStubsPtr->tcl_SetVar2Ex)
#define Tcl_SetWideIntObj (tclStubsPtr->tcl_SetWideIntObj)
#define Tcl_SetWideUIntObj (tclStubsPtr->tcl_SetWideUIntObj)
#define Tcl_SignalId (tclStubsPtr->tcl_SignalId)
#define Tcl_SignalMsg (tclStubsPtr->tcl_SignalMsg)
#define Tcl_Sleep (tclStubsPtr->tcl_Sleep)
#define Tcl_SleepMicroSeconds (tclStubsPtr->tcl_SleepMicroSeconds)
#define Tcl_SourceRCFile (tclStubsPtr->tcl_SourceRCFile)
#define Tcl_SpliceChannel (tclStubsPtr->tcl_SpliceChannel)
#define Tcl_SplitList (tclStubsPtr->tcl_SplitList)
#define Tcl_SplitPath (tclStubsPtr->tcl_SplitPath)
#define Tcl_StackChannel (tclStubsPtr->tcl_StackChannel)
#define Tcl_Stat (tclStubsPtr->tcl_Stat)
#define Tcl_StoreInternalRep (tclStubsPtr->tcl_StoreInternalRep)
#define Tcl_StringCaseMatch (tclStubsPtr->tcl_StringCaseMatch)
#define Tcl_SubstObj (tclStubsPtr->tcl_SubstObj)
#define Tcl_TakeBignumFromObj (tclStubsPtr->tcl_TakeBignumFromObj)
#define Tcl_Tell (tclStubsPtr->tcl_Tell)
#define Tcl_ThreadAlert (tclStubsPtr->tcl_ThreadAlert)
#define Tcl_ThreadQueueEvent (tclStubsPtr->tcl_ThreadQueueEvent)
#define Tcl_TraceCommand (tclStubsPtr->tcl_TraceCommand)
#define Tcl_TraceVar2 (tclStubsPtr->tcl_TraceVar2)
#define Tcl_TransferResult (tclStubsPtr->tcl_TransferResult)
#define Tcl_TranslateFileName (tclStubsPtr->tcl_TranslateFileName)
#define Tcl_TruncateChannel (tclStubsPtr->tcl_TruncateChannel)
#define Tcl_Ungets (tclStubsPtr->tcl_Ungets)
#define Tcl_UniCharAtIndex (tclStubsPtr->tcl_UniCharAtIndex)
#define Tcl_UniCharIsAlnum (tclStubsPtr->tcl_UniCharIsAlnum)
#define Tcl_UniCharIsAlpha (tclStubsPtr->tcl_UniCharIsAlpha)
#define Tcl_UniCharIsControl (tclStubsPtr->tcl_UniCharIsControl)
#define Tcl_UniCharIsDigit (tclStubsPtr->tcl_UniCharIsDigit)
#define Tcl_UniCharIsGraph (tclStubsPtr->tcl_UniCharIsGraph)
#define Tcl_UniCharIsLower (tclStubsPtr->tcl_UniCharIsLower)
#define Tcl_UniCharIsPrint (tclStubsPtr->tcl_UniCharIsPrint)
#define Tcl_UniCharIsPunct (tclStubsPtr->tcl_UniCharIsPunct)
#define Tcl_UniCharIsSpace (tclStubsPtr->tcl_UniCharIsSpace)
#define Tcl_UniCharIsUpper (tclStubsPtr->tcl_UniCharIsUpper)
#define Tcl_UniCharIsWordChar (tclStubsPtr->tcl_UniCharIsWordChar)
#define Tcl_UniCharLen (tclStubsPtr->tcl_UniCharLen)
#define Tcl_UniCharToLower (tclStubsPtr->tcl_UniCharToLower)
#define Tcl_UniCharToTitle (tclStubsPtr->tcl_UniCharToTitle)
#define Tcl_UniCharToUpper (tclStubsPtr->tcl_UniCharToUpper)
#define Tcl_UniCharToUtf (tclStubsPtr->tcl_UniCharToUtf)
#define Tcl_UniCharToUtfDString (tclStubsPtr->tcl_UniCharToUtfDString)
#define Tcl_UnlinkVar (tclStubsPtr->tcl_UnlinkVar)
#define Tcl_UnregisterChannel (tclStubsPtr->tcl_UnregisterChannel)
#define Tcl_UnregisterPostInitProc (tclStubsPtr->tcl_UnregisterPostInitProc)
#define Tcl_UnsetVar2 (tclStubsPtr->tcl_UnsetVar2)
#define Tcl_UnstackChannel (tclStubsPtr->tcl_UnstackChannel)
#define Tcl_UntraceCommand (tclStubsPtr->tcl_UntraceCommand)
#define Tcl_UntraceVar2 (tclStubsPtr->tcl_UntraceVar2)
#define Tcl_UpVar2 (tclStubsPtr->tcl_UpVar2)
#define Tcl_UpdateLinkedVar (tclStubsPtr->tcl_UpdateLinkedVar)
#define Tcl_UtfAtIndex (tclStubsPtr->tcl_UtfAtIndex)
#define Tcl_UtfBackslash (tclStubsPtr->tcl_UtfBackslash)
#define Tcl_UtfCharComplete (tclStubsPtr->tcl_UtfCharComplete)
#define Tcl_UtfFindFirst (tclStubsPtr->tcl_UtfFindFirst)
#define Tcl_UtfFindLast (tclStubsPtr->tcl_UtfFindLast)
#define Tcl_UtfNcasecmp (tclStubsPtr->tcl_UtfNcasecmp)
#define Tcl_UtfNcmp (tclStubsPtr->tcl_UtfNcmp)
#define Tcl_UtfNext (tclStubsPtr->tcl_UtfNext)
#define Tcl_UtfPrev (tclStubsPtr->tcl_UtfPrev)
#define Tcl_UtfToChar16 (tclStubsPtr->tcl_UtfToChar16)
#define Tcl_UtfToChar16DString (tclStubsPtr->tcl_UtfToChar16DString)
#define Tcl_UtfToExternal (tclStubsPtr->tcl_UtfToExternal)
#define Tcl_UtfToExternalDString (tclStubsPtr->tcl_UtfToExternalDString)
#define Tcl_UtfToExternalDStringEx (tclStubsPtr->tcl_UtfToExternalDStringEx)
#define Tcl_UtfToExternalEx (tclStubsPtr->tcl_UtfToExternalEx)
#define Tcl_UtfToLower (tclStubsPtr->tcl_UtfToLower)
#define Tcl_UtfToNormalized (tclStubsPtr->tcl_UtfToNormalized)
#define Tcl_UtfToNormalizedDString (tclStubsPtr->tcl_UtfToNormalizedDString)
#define Tcl_UtfToTitle (tclStubsPtr->tcl_UtfToTitle)
#define Tcl_UtfToUniChar (tclStubsPtr->tcl_UtfToUniChar)
#define Tcl_UtfToUniCharDString (tclStubsPtr->tcl_UtfToUniCharDString)
#define Tcl_UtfToUpper (tclStubsPtr->tcl_UtfToUpper)
#define Tcl_ValidateAllMemory (tclStubsPtr->tcl_ValidateAllMemory)
#define Tcl_VarEval (tclStubsPtr->tcl_VarEval)
#define Tcl_VarTraceInfo2 (tclStubsPtr->tcl_VarTraceInfo2)
#define Tcl_WaitForEvent (tclStubsPtr->tcl_WaitForEvent)
#define Tcl_WaitForEvent2 (tclStubsPtr->tcl_WaitForEvent2)
#define Tcl_WaitPid (tclStubsPtr->tcl_WaitPid)
#define Tcl_Write (tclStubsPtr->tcl_Write)
#define Tcl_WriteChars (tclStubsPtr->tcl_WriteChars)
#define Tcl_WriteObj (tclStubsPtr->tcl_WriteObj)
#define Tcl_WriteRaw (tclStubsPtr->tcl_WriteRaw)
#define Tcl_WrongNumArgs (tclStubsPtr->tcl_WrongNumArgs)
#define Tcl_ZlibAdler32 (tclStubsPtr->tcl_ZlibAdler32)
#define Tcl_ZlibCRC32 (tclStubsPtr->tcl_ZlibCRC32)
#define Tcl_ZlibDeflate (tclStubsPtr->tcl_ZlibDeflate)
#define Tcl_ZlibInflate (tclStubsPtr->tcl_ZlibInflate)
#define Tcl_ZlibStreamChecksum (tclStubsPtr->tcl_ZlibStreamChecksum)
#define Tcl_ZlibStreamClose (tclStubsPtr->tcl_ZlibStreamClose)
#define Tcl_ZlibStreamEof (tclStubsPtr->tcl_ZlibStreamEof)
#define Tcl_ZlibStreamGet (tclStubsPtr->tcl_ZlibStreamGet)
#define Tcl_ZlibStreamGetCommandName (tclStubsPtr->tcl_ZlibStreamGetCommandName)
#define Tcl_ZlibStreamInit (tclStubsPtr->tcl_ZlibStreamInit)
#define Tcl_ZlibStreamPut (tclStubsPtr->tcl_ZlibStreamPut)
#define Tcl_ZlibStreamReset (tclStubsPtr->tcl_ZlibStreamReset)
#define Tcl_ZlibStreamSetCompressionDictionary (tclStubsPtr->tcl_ZlibStreamSetCompressionDictionary)
/* Function-like compatibility macros aligned with Tcl 9.1 tclDecls.h */
#ifndef Tcl_Eval
#define Tcl_Eval(interp, objPtr) \
	Tcl_EvalEx(interp, objPtr, TCL_INDEX_NONE, 0)
#endif
#ifndef Tcl_GlobalEval
#define Tcl_GlobalEval(interp, objPtr) \
	Tcl_EvalEx(interp, objPtr, TCL_INDEX_NONE, TCL_EVAL_GLOBAL)
#endif
#ifndef Tcl_EvalObj
#define Tcl_EvalObj(interp, objPtr) \
	Tcl_EvalObjEx(interp, objPtr, 0)
#endif
#ifndef Tcl_GlobalEvalObj
#define Tcl_GlobalEvalObj(interp, objPtr) \
	Tcl_EvalObjEx(interp, objPtr, TCL_EVAL_GLOBAL)
#endif
#ifndef Tcl_GetString
#define Tcl_GetString(objPtr) \
	Tcl_GetStringFromObj(objPtr, (Tcl_Size *)NULL)
#endif
#ifndef Tcl_GetStringResult
#define Tcl_GetStringResult(interp) Tcl_GetString(Tcl_GetObjResult(interp))
#endif
#ifndef Tcl_SetResult
#define Tcl_SetResult(interp, result, freeProc) \
	do { \
	    const char *__result = result; \
	    Tcl_FreeProc *__freeProc = freeProc; \
	    Tcl_SetObjResult(interp, Tcl_NewStringObj(__result, -1)); \
	    if (__result != NULL && __freeProc != NULL && __freeProc != TCL_VOLATILE) { \
		if (__freeProc == TCL_DYNAMIC) { \
		    Tcl_Free((void *)__result); \
		} else { \
		    (*__freeProc)((void *)__result); \
		} \
	    } \
	} while (0)
#endif
#ifndef Tcl_PkgPresent
#define Tcl_PkgPresent(interp, name, version, exact) \
	Tcl_PkgPresentEx(interp, name, version, exact, NULL)
#endif
#ifndef Tcl_PkgProvide
#define Tcl_PkgProvide(interp, name, version) \
	Tcl_PkgProvideEx(interp, name, version, NULL)
#endif
#ifndef Tcl_PkgRequire
#define Tcl_PkgRequire(interp, name, version, exact) \
	Tcl_PkgRequireEx(interp, name, version, exact, NULL)
#endif
#ifndef Tcl_NewBooleanObj
#define Tcl_NewBooleanObj(intValue) \
	Tcl_NewWideIntObj((intValue)!=0)
#endif
#ifndef Tcl_NewIntObj
#define Tcl_NewIntObj(value) Tcl_NewWideIntObj((int)(value))
#endif
#ifndef Tcl_NewLongObj
#define Tcl_NewLongObj(value) Tcl_NewWideIntObj((long)(value))
#endif
#ifndef Tcl_SetIntObj
#define Tcl_SetIntObj(objPtr, value) Tcl_SetWideIntObj((objPtr), (int)(value))
#endif
#ifndef Tcl_SetLongObj
#define Tcl_SetLongObj(objPtr, value) Tcl_SetWideIntObj((objPtr), (long)(value))
#endif
#ifndef Tcl_GetVar
#define Tcl_GetVar(interp, varName, flags) \
	Tcl_GetVar2(interp, varName, NULL, flags)
#endif
#ifndef Tcl_SetVar
#define Tcl_SetVar(interp, varName, newValue, flags) \
	Tcl_SetVar2(interp, varName, NULL, newValue, flags)
#endif
/* width-dispatching index lookup macro over the stub table */
#undef Tcl_GetIndexFromObjStruct
#define Tcl_GetIndexFromObjStruct(interp, objPtr, tablePtr, offset, msg, flags, indexPtr) \
	(tclStubsPtr->tcl_GetIndexFromObjStruct((interp), (objPtr), (tablePtr), (offset), (msg), \
		(flags)|(int)(sizeof(*(indexPtr))<<1), (indexPtr)))
#endif /* RTCL_STUB_MACROS_INCLUDED */
#endif /* USE_TCL_STUBS */
#endif