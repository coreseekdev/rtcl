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
- 已实现原型 API：Tcl_CreateInterp/DeleteInterp、Tcl_Eval/EvalEx/EvalObj/
  EvalObjEx、Tcl_SetObjResult/GetObjResult/SetResult/GetStringResult/
  ResetResult、Tcl_NewObj/NewStringObj/NewIntObj/NewWideIntObj/NewDoubleObj/
  NewBooleanObj/NewListObj/DuplicateObj、Tcl_GetString/GetStringFromObj/
  InvalidateStringRep/GetInt/GetLong/GetWideInt/GetDouble/GetBoolean*、
  Tcl_ListObjLength/GetElements/AppendElement、Tcl_CreateObjCommand/
  DeleteCommand、Tcl_Get/SetVar*、Tcl_RegisterObjType/GetObjType、
  Tcl_InitStubs（原型返回 9.1）。

## 验证

- cargo test -p rtcl-capi：6 项通过（3 单元 + 3 集成）。
- crates/rtcl-capi/tests/c_abi_smoke.sh：编译独立 C .so 扩展与 C host，
  dlopen 加载 Sample_Init，验证 Tcl_Obj 48B / Tcl_ObjType 112B 布局、
  命令回调、Tcl_ObjType custom updateString/free、列表/变量/错误传播。
- 输出：C ABI smoke: all passed (Tcl_Obj=48, Tcl_ObjType=112)。

## 完整 tclStubs 表（2026-12-19 续）

- 从 Tcl 9.1 generic/tclDecls.h 生成完整 TclStubs 布局：703 个 slot（0..702）
  + magic + hooks；include/tclStubs.h 保留全部字段名与声明；Rust 侧
  src/stubs_generated.rs 同布局（magic/hooks/[slot;703]）。
- TCL_STUB_MAGIC 与 Tcl 9.1 一致（0xFCA3BACB + sizeof(void*)）；导出
  tclStubsPtr 全局指针；Tcl_InitStubs(interp, version, exact, magic)
  校验 magic 后挂载完整表并返回 9.1；header 提供 Tcl 9.1 同款
  Tcl_InitStubs(interp, version, exact) 宏编码 exact/magic。
- 表内已填充 60+ 槽位：内存/对象/ObjType、列表、求值、结果、命令、变量，
  含 legacy 41/45/47 槽（int 长度指针）与 Db* debug 槽；未实现槽保持
  null（明确不可用，不伪造实现）。
- 验证：cargo test -p rtcl-capi 7 项；C smoke 校验 sizeof(TclStubs)=5640、
  magic/hooks/字段偏移、tclStubsPtr 非空并通过表调用 Tcl_NewStringObj /
  Tcl_EvalEx / Tcl_GetObjResult / Tcl_GetStringFromObj 得到 42。

## 尚未覆盖（后续）

- tclPlatStubs/tclIntStubs hooks 未填充；完整 USE_TCL_STUBS 宏重定向与
  预编译扩展自带 libtclstub 的 Interp 内部 stubTable 布局兼容；
- 自定义 internalRep 跨 Tcl 变量持久化/对象身份保留（当前转 Value 走字符串；
  自定义 ObjType 可在 C 调用期保持，但存入引擎变量后降为字符串 Value）；
- Tcl_Channel/Tcl_Namespace/Tcl_Frame/Tcl_HashTable/Tcl_Event 等大部头 API；
- native .so/.dll 真实 loader（dlopen/LoadLibrary）与 RuntimeModule owner
  绑定/延迟 dlclose（当前 smoke 由 C host dlopen 验证 ABI）。
