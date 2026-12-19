# Tcl C API / Tcl_Obj 兼容层原型（2026-12-19）

> 状态：原型已落地（crates/rtcl-capi），覆盖 Tcl_Obj 布局、ObjType、
> 常用对象/列表/变量/求值/命令注册 API，以及真实 C 共享库跨边界 smoke。

## 目标

为 native .so / .dll Tcl C 扩展提供 Tcl 9.1 兼容 C ABI 的起点：
Tcl_Interp 不透明、Tcl_Obj / Tcl_ObjType 公开布局与 Tcl 9.1 头文件一致，
引擎内部继续使用紧凑 Value；只在 C 边界进行投影。

## 结构

- crates/rtcl-capi/include/tcl.h：Tcl 9.1 兼容子集头文件。
- crates/rtcl-capi/src/lib.rs：
  - repr(C) TclObj（48B / 64-bit：refCount/bytes/length/typePtr/internalRep）
  - repr(C) TclObjType（112B，含 version 与 8 个 abstract-list 槽位）
  - TclObjInternalRep union 与 Tcl 9.1 同布局
  - TclObjBox 适配器：C 可见 Tcl_Obj 头 + Rust 侧 owned_bytes 元数据；
    Tcl_Obj* 指向 box 首字段，释放时调用 ObjType.freeIntRepProc 并回收
  - 引用计数语义：refCount 0 新对象；Tcl_SetObjResult 对结果 IncrRefCount；
    DecrRefCount 归零走 TclFreeObj
  - 自定义 Tcl_ObjType：updateStringProc 在字符串 rep 失效时物化；
    freeIntRepProc 在对象释放时调用；dupIntRepProc 在复制时调用
  - C 命令回调：Tcl_CreateObjCommand 的 clientData/deleteProc 经 Rust
    命令表 trampoline 保留；objv 投影为临时 Tcl_Obj 数组（引用计数受保护）
  - Tcl_Alloc/Tcl_Free/Tcl_Realloc 统一引擎分配器；bytes 只由引擎释放
- 已实现原型 API：
  - 解释器/求值/结果：Tcl_CreateInterp/DeleteInterp、Tcl_Eval/EvalEx/
    EvalObj/EvalObjv/EvalObjEx/EvalFile/FSEvalFile、Tcl_ExprBoolean/
    ExprBooleanObj/ExprDouble/ExprDoubleObj/ExprLong/ExprLongObj/ExprObj/
    ExprString、Tcl_GetVersion、Tcl_CommandComplete、Tcl_SetObjResult/
    GetObjResult/SetResult/GetStringResult/ResetResult。
  - 对象：Tcl_NewObj/NewStringObj/NewIntObj/NewWideIntObj/NewDoubleObj/
    NewBooleanObj/NewListObj/NewDictObj/DuplicateObj、Tcl_GetString/
    GetStringFromObj/GetBytesFromObj/InvalidateStringRep、Tcl_GetInt/
    GetLong/GetWideInt/GetDouble/GetBoolean*、Tcl_GetBool/GetBoolFromObj
    （Tcl 9.1 size-dispatch 语义）、Tcl_SetStringObj/SetDoubleObj/
    SetWideIntObj/SetListObj/SetObjLength/AppendToObj/AppendObjToObj/
    ConcatObj、Tcl_IsEmpty/GetCharLength/GetRange/GetUniChar、Tcl_Alloc/
    Free/Realloc/Db*、Tcl_UtfToUniChar/UniCharToUtf/NumUtfChars/UtfAtIndex。
  - 列表/字典/字符串/动态串：Tcl_ListObjAppendList/AppendElement/Index/
    Length/GetElements/Replace、Tcl_DictObjGet/Put/Remove/Size、
    Tcl_DStringInit/Append/AppendElement/Free/SetLength/Result/GetResult、
    Tcl_SplitList/Merge、Tcl_StringMatch/StringCaseMatch、
    Tcl_GetIndexFromObj/GetIndexFromObjStruct（width-dispatch 宏与唯一缩写）。
  - 命令/变量：Tcl_CreateObjCommand/DeleteCommand、Tcl_CreateCommand
    （legacy Tcl_CmdProc 回调）、Tcl_Get/SetVar*、Tcl_ObjGetVar2/
    ObjSetVar2、Tcl_UnsetVar2、Tcl_RegisterObjType/GetObjType、
    Tcl_StoreInternalRep/FetchInternalRep/HasStringRep、
    Tcl_PkgProvideEx/PkgRequireEx/PkgPresentEx、Tcl_InitStubs。

## 验证

- cargo test -p rtcl-capi：11 项通过（5 单元 + 6 集成）。
- crates/rtcl-capi/tests/c_abi_smoke.sh：编译独立 C .so 扩展（-DUSE_TCL_STUBS）
  与 C host，dlopen 加载 Sample_Init，验证 Tcl_Obj 48B / Tcl_ObjType 112B
  布局、完整 TclStubs 表布局与初始化、命令回调、Tcl_ObjType custom
  updateString/free、列表/变量/字典/动态串/UTF/命令/变量/包接口；扩展动态
  符号仅依赖 Tcl_InitStubs、tclStubsPtr、tclIntStubsPtr、tclPlatStubsPtr。
- 输出：C ABI smoke: all passed (Tcl_Obj=48, Tcl_ObjType=112)。

## 完整 tclStubs 表（2026-12-19 续）

- 从 Tcl 9.1 generic/tclDecls.h 生成完整 TclStubs 布局：703 个 slot（0..702）
  + magic + hooks；include/tclStubs.h 保留全部字段名与声明；Rust 侧
  src/stubs_generated.rs 同布局（magic/hooks/[slot;703]）。
- TCL_STUB_MAGIC 与 Tcl 9.1 一致（0xFCA3BACB + sizeof(void*)）；导出
  tclStubsPtr 全局指针；Tcl_InitStubs(interp, version, exact, magic)
  校验 magic 后挂载完整表并返回 9.1；header 提供 Tcl 9.1 同款
  Tcl_InitStubs(interp, version, exact) 宏编码 exact/magic。
- 表内已填充 117 槽位：内存/对象/ObjType、列表/字典、动态串、字符串匹配、
  index 查找、UTF、求值/表达式、结果、命令（含 legacy Tcl_CmdProc）、变量、
  包接口，含 legacy 41/45/47 槽（int 长度指针）与 Db* debug 槽；未实现槽
  保持 null（明确不可用，不伪造实现）；槽位映射经脚本对照 Tcl 9.1
  tclDecls.h 字段名逐项校验 0 mismatch。
- USE_TCL_STUBS 重定向：include/tclStubs.h 含全部 703 槽对象宏与
  Tcl_GetIndexFromObjStruct width 注入宏；不提供 Tcl 9.1 兼容专用包装
  （Tcl_Eval/Tcl_GetString/Tcl_SetResult/Tcl_NewIntObj/Tcl_GetVar*/
  Tcl_SetVar*/Tcl_GetBoolean* 等）。
- 验证：cargo test -p rtcl-capi 10 项；C smoke 校验 sizeof(TclStubs)=5640、
  magic/hooks/字段偏移、tclStubsPtr 非空，并通过表/宏调用覆盖上述新 API。

## TclIntStubs / TclPlatStubs（2026-12-19 续2）

- 新增 include/tclIntStubs.h：完整 Tcl 9.1 TclIntStubs 布局（magic、hooks
  + 262 个槽位 0..261）、extern const TclIntStubs *tclIntStubsPtr 与
  USE_TCL_STUBS 宏重定向；include/tclPlatStubs.h：完整 TclPlatStubs
  （magic、hooks + 4 槽位，MacOSX/Win 平台槽）。两者由 tclStubs.h 引入。
- Rust src/substubs.rs：同布局 TclPlatStubs（48B）、TclIntStubs（2112B）；
  TclStubHooks 不再为空——tclPlatStubs/tclIntStubs 指向完整表
  （tclIntPlatStubs 暂留 null），导出 tclPlatStubsPtr/tclIntStubsPtr
  全局并在 Tcl_InitStubs 从 hooks 挂载。
- 已填充槽位：Plat 3 个（slot 1 MacOSXOpenVersionedBundleResources 返回
  TCL_ERROR、slot 2 MacOSXNotifierAddRunLoopMode no-op、slot 3
  WinConvertError no-op）；Int 40 个：3 AllocateFreeObjects、7
  CopyAndCollapse、16 ExprFloatError、24 FormatInt、31 GetExtension、
  42 pGetUserHome、45 HideUnsafeCommands、46 InExit、51 InterpInit、
  60 NeedSpace、62 ObjCommandComplete、64 ObjInvoke、69/74/81
  pAlloc/pFree/pRealloc、75/76 pGetClicks/pGetSeconds、98 ServiceIdle、
  102 SetupEnv、110 SockMinimumBuffers、138 GetEnv、141 pGetCwd、
  146-149 Handle*、165 pSetInitialEncodings、166 ListObjSetElement、
  169 pUtfNcmp2、172 InThreadExit、173 UniCharMatch、215/216
  StackAlloc/Free、222 ListObjValidate、223 GetCStackPtr、224 GetPlatform、
  226 ObjBeingDeleted、232 EvalObjEx、258 MSB、261 UnusedStubEntry。
  其余引擎内部不可实现槽保持 null（owner 表结构无法伪造，不填假函数）。
- 删除 Tcl 9.1 兼容专用 API（不实现旧 8.x/兼容包装）：legacy
  TclGetStringFromObj/TclListObjGetElements/TclListObjLength 实现与
  槽 41/45/47 填充、Tcl_Eval/Tcl_EvalObj/Tcl_GetString/
  Tcl_SetResult/Tcl_GetStringResult/Tcl_GetVar/Tcl_SetVar/
  Tcl_GetBooleanFromObj/Tcl_GetBoolean/Tcl_NewIntObj/Tcl_NewBooleanObj
  导出符号与宏；测试改用 Tcl 9.1 原生 API（EvalEx/EvalObjEx/
  GetStringFromObj/SetObjResult/GetBoolFromObj/NewWideIntObj/GetVar2/
  SetVar2 等）。
- 验证：cargo test -p rtcl-capi 5 单元 + 6 集成通过；C smoke 校验
  sizeof(TclPlatStubs)=48、sizeof(TclIntStubs)=2112、字段偏移、hooks
  三表指针等于全局 tclPlatStubsPtr/tclIntStubsPtr、经表/宏调用
  TclFormatInt/TclGetExtension/TclMSB/TclGetPlatform/TclpUtfNcmp2/
  TclUniCharMatch/TclpGetCwd 等；扩展动态符号仅
  Tcl_InitStubs、tclStubsPtr、tclIntStubsPtr、tclPlatStubsPtr。

## 尚未覆盖（后续）

- tclIntPlatStubs hook 仍未填充（当前保持 null）；预编译扩展自带
  libtclstub 的 Interp 内部 stubTable 布局兼容；
- 自定义 internalRep 跨 Tcl 变量持久化/对象身份保留（当前转 Value 走字符串；
  自定义 ObjType 可在 C 调用期保持，但存入引擎变量后降为字符串 Value）；
- Tcl_Channel/Tcl_Namespace/Tcl_Frame/Tcl_HashTable/Tcl_Event 等大部头 API；
- native .so/.dll 真实 loader（dlopen/LoadLibrary）与 RuntimeModule owner
  绑定/延迟 dlclose（当前 smoke 由 C host dlopen 验证 ABI）。
