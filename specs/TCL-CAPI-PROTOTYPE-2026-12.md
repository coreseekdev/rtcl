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

- cargo test -p rtcl-capi：14 项通过（8 单元 + 6 集成）。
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
- 表内已填充 179 槽位：内存/对象/ObjType、列表/字典、动态串、字符串匹配、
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
  （tclIntPlatStubs 见下节，已补齐），导出 tclPlatStubsPtr/tclIntStubsPtr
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

## TclIntPlatStubs（2026-12-19 续3）

- 新增 include/tclIntPlatStubs.h：完整 Tcl 9.1 TclIntPlatStubs 布局
  （magic、hooks + 31 槽位 0..30）、extern const TclIntPlatStubs
  *tclIntPlatStubsPtr 与 USE_TCL_STUBS 宏重定向；由 tclStubs.h 引入。
- Rust src/int_plat.rs：同布局 TclIntPlatStubs（16 + 31*8 = 264B），
  TclStubHooks 第三个指针 tclIntPlatStubs 已指向该表，导出
  tclIntPlatStubsPtr 并在 Tcl_InitStubs 挂载。
- 填充全部 18 个非保留槽位（0/10/12/13/14/18/19/21/22/23/25/26/28 为保留槽）：
  - 文件/管道：1 TclpCloseFile、3 TclpCreatePipe（Unix pipe + Rust File 句柄）、
    7 TclpOpenFile（unix open(2) 透传 mode）、9 TclpCreateTempFile、
    17 TclUnixCopyFile（std::fs::copy）、30 TclUnixOpenTemporaryFile；
  - 进程/终端/平台：8 TclpGetPid（指针转 Tcl_Size）、16 TclpIsAtty
    （unix isatty / win _isatty）、5 TclUnixWaitForFile（Unix poll(2) 映射
    TCL_READABLE/WRITABLE/EXCEPTION）、29 TclWinCPUID（x86/x86_64 cpuid）、
    24 TclWinNoBackslash（反斜杠转斜杠）、4 TclWinGetTclInstance（null）、
    20 TclWinAddProcess/27 TclWinFlushDirtyChannels/11 TclGetAndDetachPids（no-op）；
  - 通道/进程创建：2 TclpCreateCommandChannel、6 TclpMakeFile 返回 null
    （C 桥未暴露 Tcl channel 句柄）；15 TclpCreateProcess 返回 TCL_ERROR
    并在 interp 设置“process creation is not supported by this host”
    （当前桥不创建子进程；不伪造成功）。
- 验证：cargo test -p rtcl-capi 6 单元 + 6 集成通过；C smoke 校验
  sizeof(TclIntPlatStubs)=264、字段偏移（slot1/15/30）、hooks->tclIntPlatStubs
  与全局指针一致、18 个非保留槽非空，并通过宏/表调用 TclpIsAtty、
  TclpGetPid、TclWinNoBackslash、TclpCreateTempFile/TclpCloseFile、
  TclpOpenFile、TclpCreatePipe、TclWinCPUID 等。

## 扩展公共 C API（2026-12-19 续4）

- 公共 TclStubs 表已填充槽位 117 -> 169（新增 56 个，去重 1 个槽位重复写入）。
- 新增 Rust src/extras.rs（crate 根 pub use）并补齐 tcl.h 声明：
  - 时间/进程工具：Tcl_Sleep、Tcl_SleepMicroSeconds、Tcl_GetDayTime、
    Tcl_GetMonotonicTime、Tcl_GetTime（新增公开 Tcl_Time 结构体布局：
    long long sec + long usec，移除原 opaque typedef）、Tcl_GetHostName、
    Tcl_GetNameOfExecutable、Tcl_PutEnv、Tcl_GetCwd、Tcl_Chdir、Tcl_Access、
    Tcl_Concat、Tcl_AppendElement。
  - 动态串：Tcl_DStringStartSublist/EndSublist、Tcl_DStringToObj。
  - ByteArray：Tcl_NewByteArrayObj、Tcl_DbNewByteArrayObj、
    Tcl_SetByteArrayObj、Tcl_SetByteArrayLength（复用 StringRep 字节存储，
    与 Tcl_GetBytesFromObj 互通）。
  - UTF/Unicode：TclUtfAtIndex/Tcl_UtfAtIndex、TclUtfCharComplete/
    Tcl_UtfCharComplete、TclUtfNext/Tcl_UtfNext、TclUtfPrev/Tcl_UtfPrev、
    Tcl_UtfBackslash、Tcl_UtfFindFirst/Last、Tcl_UtfToLower/Upper/Title、
    Tcl_UtfNcmp/Ncasecmp 与 TclUtfNcmp/Ncasecmp、Tcl_UniCharAtIndex、
    Tcl_UniCharToLower/Upper/Title、Tcl_UniCharLen、
    Tcl_UniCharToUtfDString、Tcl_UtfToUniCharDString、
    Tcl_UniCharIsAlnum/Alpha/Digit/Lower/Space/Upper/WordChar/
    Control/Graph/Print/Punct（按 Rust char Unicode 分类）。
- 验证：cargo test -p rtcl-capi 7 单元 + 6 集成通过；C smoke 新增
  Tcl_GetTime/Tcl_SleepMicroSeconds/Tcl_UtfToUpper/Tcl_UniCharIsDigit/
  Tcl_NewByteArrayObj/Tcl_GetBytesFromObj/Tcl_GetHostName/Tcl_GetCwd 及
  上述槽位非空与直接表调用检查，仍输出
  C ABI smoke: all passed (Tcl_Obj=48, Tcl_ObjType=112)。

## Tcl_HashTable 公共 API（2026-12-19 续5）

- 新增 Rust src/hash.rs，并在 tcl.h 定义与 Tcl 9.1 一致的公开 ABI 结构：
  - Tcl_HashKeyType（version/flags/hash/compare/alloc/free 回调，size 32B）
  - Tcl_HashEntry（nextPtr/tablePtr/hash/clientData/key 联合，size 40B，
    key offset 32）
  - Tcl_HashTable（buckets/staticBuckets[4]/numBuckets/numEntries/
    rebuildSize/mask/downShift/keyType/findProc/createProc/typePtr，size 104B）
  - Tcl_HashSearch（24B）；宏 Tcl_GetHashValue/SetHashValue/GetHashKey/
    FindHashEntry（走 table->createProc sentinel -1）/AttemptCreateHashEntry。
  - 移除 tclStubs.h 中对应 opaque typedef。
- 填充 10 个槽位：108 DeleteHashEntry、109 DeleteHashTable、
  145 FirstHashEntry、181 InitHashTable、193 NextHashEntry、269 HashStats、
  421 DbCreateHashEntry、422 CreateHashEntry、423 InitCustomHashTable、
  424 InitObjHashTable（公共表已填 169 -> 179）。
- 行为：支持字符串键（inline 存储在 entry 尾部）、one-word/自定义指针键、
  多 word 整数键、自定义 Tcl_HashKeyType（hash/compare/alloc/free）与
  Tcl_InitObjHashTable（字符串值比较 + Obj 引用计数）；首个桶表使用
  staticBuckets，不扩容仅链式查找；find/create 共用 createProc（newPtr==-1
  只查不建）。
- 验证：cargo test -p rtcl-capi 12 单元 + 6 集成通过；C smoke 校验
  sizeof/offsetof（40/32、104/0/8/40/64/76/80/88/96、24）、10 槽非空，
  并在 C 扩展里走宏/函数完整 create/find/iterate/stats/delete 以及 one-word
  表路径；进一步覆盖：
  - 删除当前迭代项后继续 First/Next 遍历，删除后重新插入 isNew=1；
  - 多 int 键（stored key 字节值与按值查找/删除）、NULL one-word 键、
    Tcl_DbCreateHashEntry（new/existing）、Tcl_AttemptCreateHashEntry
    （existing/new）；
  - 自定义 Tcl_HashKeyType 的 hash/compare/alloc/free 回调计数、inline key
    存储、Tcl_FindHashEntry 纯查找不触发 alloc、删除释放回调；
  - TCL_CUSTOM_PTR_KEYS 指针身份查找；
  - Tcl_InitObjHashTable 等值 key 命中且不额外保留新对象、插入/删除/销毁
    对存储 key 的引用计数增减（C 与 Rust 双侧断言）。
  仍输出 C ABI smoke: all passed (Tcl_Obj=48, Tcl_ObjType=112)。

## 字典迭代与嵌套键路径（2026-12-19 续6）

- 修正 Tcl_DictSearch 公开 ABI 布局与 Tcl 9.1 一致（非 opaque）：
  typedef struct { void *next; size_t epoch; Tcl_Dict dictionaryPtr; }
  Tcl_DictSearch（24B，字段偏移 0/8/16），新增 opaque typedef Tcl_Dict；
  移除 tclStubs.h 中旧 typedef void *Tcl_DictSearch；tcl.h 补齐
  Tcl_DictObjFirst/Next/Done、Tcl_DictObjPutKeyList/RemoveKeyList 声明。
- 新增 Rust src/dict.rs：
  - Tcl_DictObjFirst/Next/Done：基于字典列表值快照迭代，返回的 key/value
    对象由解释器 scratch 持有；done=1 时输出为 NULL 并自动清理搜索态，
    Tcl_DictObjDone 可提前终止且幂等；空字典 done=1；奇数列表报错。
    First 入口先清零 Tcl_DictSearch，错误路径也保证后续 Done/Next 安全；
    活动搜索态用 epoch 魔数标记，避免误释放脏栈数据。
  - 迭代边界测试覆盖：单键字典、空串/纯空白字典、brace/quote/空 key/value、
    多个并发搜索独立推进、NULL 输出/search/done 指针、完成后重复 Next/Done、
    First 失败后脏 search 结构清零，以及 NULL interp 错误路径。
  - 字典重复键遵循 Tcl 语义：唯一键数、键保持首次出现顺序、值取最后一次出现；
    Get/Size/First 读取不改写原字符串，Put、Remove（存在键时）与
    RemoveKeyList（含缺失叶）将字符串规范化为唯一键形式；直接
    Tcl_DictObjRemove 缺失键不改写原串（与 Tcl 9.1 源码/dict unset 对照一致），
    嵌套字典路径同样规范化；Get/Size/Remove 对 NULL 参数返回 TCL_ERROR。
  - Tcl_DictObjPutKeyList/RemoveKeyList：按嵌套键路径创建/替换/删除，
    缺失中间路径在 Put 自动建空字典、Remove 报错；缺失叶删除为 no-op；
    空键路径/NULL 参数返回 Tcl 错误而非 panic。
- 填充公共 TclStubs 槽位 498/499/500/501/502（公共表 179 -> 184）。
- 验证：cargo test -p rtcl-capi 17 单元 + 6 集成通过；C smoke 校验
  sizeof(Tcl_DictSearch)=24 与偏移、5 槽非空，并在 C 扩展中覆盖
  dict 迭代/提前 Done/空字典/奇数错误/嵌套 Put/Replace/Remove/错误边界；
  仍输出 C ABI smoke: all passed (Tcl_Obj=48, Tcl_ObjType=112)。

## 语义对齐批次（2026-12-19 续7）

- 变量 flags 与错误/返回选项：
  - Tcl_GetVar2Ex/SetVar2Ex/GetVar2/SetVar2/UnsetVar2/ObjGetVar2/ObjSetVar2
    支持 TCL_APPEND_VALUE、TCL_LIST_ELEMENT、TCL_LEAVE_ERR_MSG；缺变量错误
    仅在 LEAVE_ERR_MSG 时写入结果，顶部全局变量上下文下 GLOBAL/NAMESPACE flag
    为无命名空间框架的兼容无操作。
  - 新增 src/errors.rs，填充 TclStubs 槽位 228 SetErrorCode、234
    SetObjErrorCode、538 SetReturnOptions、539 GetReturnOptions、574
    AppendObjToErrorInfo、605 GetErrorLine、606 SetErrorLine（公共表 184->191）。
  - Tcl_EvalEx/EvalObjEx     返回 TCL_RETURN/BREAK/CONTINUE 及自定义完成码；
    C 命令回调返回值映射到引擎 ControlFlow；errorCode/errorInfo/errorLine/
    return options 状态建模（含 Tcl_ResetResult 清理）；回调设置的错误对象
    与自定义结果对象在字符串匹配时保留原 Tcl_Obj*（已加 identity/internalRep
    保持断言）。
- 命令 token 与自省：
  - 新增 src/commands.rs，唯一 Tcl_Command token（按 interp 维护 token/name 表，
    CreateObjCommand/CreateCommand 返回 token；替换命令生成新 token 并调用旧
    deleteProc）；Tcl_DeleteCommand/DeleteCommandFromToken 可删除 C 注册命令、
    脚本 proc 与内建命令。
  - 填充槽位 104 DeleteCommandFromToken、159 GetCommandInfo、160
    GetCommandName、226 SetCommandInfo、484/485 Get/SetCommandInfoFromToken、
    515 FindCommand、516 GetCommandFromObj、517 GetCommandFullName（公共表
    191->200）；tcl.h 定义 Tcl_CmdInfo（80B 布局）与 Tcl_ObjCmdProc2。
- 身份与 internalRep：
  - TclObjBox 新增 list_elems/dict_entries/dict_epoch/list_export_array 缓存：
    list/dict 元素与键值保存原始 Tcl_Obj* 并增减引用计数；GetElements/Index/
    DictObjGet/First/Next 返回原对象指针；DuplicateObj 共享元素/键值并保留
    类型/internalRep；SetStringObj/Append 等字符串变更使 list/dict 缓存失效；
    InvalidateStringRep 后按缓存重生成字符串；DictObj 迭代与嵌套路径按 Tcl
    语义维护缓存并同步字符串。
  - TclInterp 变量绑定缓存保存原始 Tcl_Obj*：SetVar2Ex 存储传入对象，
    GetVar2Ex 返回同指针；C 侧对象字符串变更在下一次 GetVar/Eval 前同步到
    引擎；脚本改写变量后缓存自动刷新。list/dict/variable C API 边界保持
    Tcl_Obj 身份、类型指针与 internalRep。
  - Tcl_NewDictObj 采用 NULL string rep + 空 dict 缓存；Tcl_GetObjType 识别
    boolean/bytearray/dict/double/int/list/string 内置类型。
- 字节安全：
  - 新增 bytes_to_value_string/value_string_to_bytes 无损转义编解码（PUA
    标记 + 非法字节到 PUA 范围映射，冲突字符转义），用于 obj<->Value 边界；
    字符串 Set/Append/SetObjLength/Duplicate/GetStringFromObj、ByteArray、
    list/dict 同步与解析、变量同步、EvalEx/EvalObjEx、Merge/SplitList、
    DStringResult/GetResult 全链路保留任意字节。
- 字典安全偏差（显式固化，不 panic）：
  - Tcl_DictObjPut/Remove/PutKeyList/RemoveKeyList 对 shared object 返回
    TCL_ERROR 且不改写（Tcl 9.1 panic）；First 不再 pin dict 的 Tcl_Obj
    refcount；搜索期间字典被改写时 Next 以 done=1 终止并安全清理（Tcl 9.1
    panic）。嵌套/重复键语义保持 Tcl 一致。
- 哈希表：
  - 实现 Tcl RebuildTable 等价扩容（初始 rebuildSize=12，>= 时 4 倍扩容、
    mask/downShift 更新、重哈希现有条目）；Tcl_HashStats 输出完整桶直方图、
    overflow 与 average search distance。
- 验证：cargo test -p rtcl-capi 27 单元 + 6 集成通过（含
  eval_preserves_callback_result_object、list_export_array_recycled_and_
  cache_invalidation、variable_flags_and_leave_err_msg 的 GLOBAL_ONLY/
  NAMESPACE_ONLY 顶层等价格断言）；C smoke 覆盖 variable
  append/list/LEAVE、错误/返回选项、原始字节字符串/script/list/dict 变量、
  list/dict/variable 指针身份、dict shared/epoch、命令 token/info/delete
  token 与脚本命令删除、Tcl_CmdInfo 80B 布局及新增槽非空；仍输出
  C ABI smoke: all passed (Tcl_Obj=48, Tcl_ObjType=112)。

## 已补齐（2026-12-20 续8）

- **预编译扩展 stubTable 布局**：`TclInterp` 前 32 字节按 Tcl 9.1
  `Interp` 前缀布局（legacyResult@0 / legacyFreeProc@8 / errorLine@16 /
  pad@20 / **stubTable@24**），`Tcl_CreateInterp` 填入 ABI v2.1 stub 表。
  静态链接 tclStubLib.c 的预编译扩展可直接 `((Interp*)interp)->stubTable`
  读取；`c_host.c` 以 offset 24 断言 + magic/slot 检查钉形。
- **真实原生 loader**：rtcl-vm 新增进程级 `ExtensionLoader/Unloader`
  接缝；`rtcl-capi::loader` 在 `Tcl_CreateInterp` 注册 dlopen 实现。
  `load` 命令优先走真实装载（`<Pkg>_Init`，prefix 或文件名推导），
  `unload` 立即 dlclose；句柄按解释器记账，`Tcl_DeleteInterp` 关闭该
  解释器全部库。错误形保留 `couldn't load file ...`。C smoke 覆盖
  `load`/`unload`/reload 并执行装载后的命令。
- **Tcl_Namespace 子集**：Create/Delete/GetCurrent/GetGlobal/Find +
  AppendExportList/Export/Import/ForgetImport（stub 槽 506..514）。
  语义经 `namespace` 命令面承载，句柄按 (interp, canonical name) 去重、
  删除触发 `Tcl_NamespaceDeleteProc`；解释器销毁统一 teardown。
  单测覆盖创建/相对查找/身份/export/删除/teardown 回调。
- **自定义通道后端**：`Tcl_ChannelType` 完整结构 + 驱动 typedef 进
  `tcl.h`；`Tcl_CreateChannel` 把 C 驱动桥到 rtcl `Channel` trait
  （input/output/wide_seek/close2/flush/eof/mask），并导出
  `Tcl_GetChannelType/GetChannelInstanceData/GetChannelHandle/ChannelName`
  （槽 88/153/154/158/398）。C smoke 与单测用内存驱动验证读写/seek/
  closeProc；`Tcl_CreateCloseHandler/DeleteCloseHandler`（槽 90/102）
  在 close/teardown 触发。
- **Tcl_DoOneEvent**：单步事件泵（`commands::event::do_one_event`，
  `process_events(stop_on_hit=true)`），槽 115；单测与 C smoke 用
  `after 0` 定时器验证。`CreateEventSource`/`QueueEvent`/`SetMaxBlockTime`
  等可插拔 notifier 面仍不导出（rtcl 泵为内建实现）。
- **Tcl_Channel 核心子集**：OpenFileChannel/GetChannel/GetStdChannel/
  GetChannelName/GetChannelMode/CloseEx/Read/Write/Flush/Eof/Gets/Seek/
  Tell/SetChannelOption/GetChannelOption + InputBuffered/InputBlocked/
  Get|SetChannelBufferSize/RegisterChannel/UnregisterChannel
  （槽 126/146/151/152/155/156/157/169/173/182/183/198/206/210/224/
  225/252/263/491/492/624）。通道状态仍归解释器通道表，
  句柄按 (interp, name) 去重；`close` 释放句柄，`DeleteInterp` 统一
  teardown。C smoke 与单测覆盖文件读写、seek/tell/eof/gets、std 通道。

## 尚未覆盖（后续）

- 引擎脚本对变量的改写通过字符串刷新 C 缓存；跨引擎脚本保持 Tcl_Obj 身份/
  自定义 internalRep 仍需 Value 层原生对象引用（C API 调用链内已保持）。
  这是 **Value 层**改动，不在 C API 层伪造。
- `Tcl_StackChannel` / reflected 通道：未实现；槽保持 null。
- `Tcl_Frame` / `Tcl_Event` / notifier：rtcl 无事件循环/帧对象模型，
  保持 null；`info frame` 走 Tcl 命令面。
## Windows 端口（2026-12-20）

- `cargo check --workspace --target x86_64-pc-windows-gnu` **EXIT=0**；
  `cargo check -p rtcl-capi --target x86_64-pc-windows-msvc` **EXIT=0**
  （workspace MSVC 受 `ring` 的 MSVC 工具链缺失阻塞，非源码问题）。
- rtcl-vm 的 unix-only 面已按 `cfg(unix)` 收敛：`exec_cmd`（exec/
  process/wait 命令族）、pipe 通道、OsStdin 的 poll/watch、`wait_process`
  的 unix 实现均在 Windows 不编译；`os::wait` 走非 unix 的
  “not fully supported” 错误臂（不伪造）。
- `rtcl-capi::loader` 增 Windows `LoadLibraryA/GetProcAddress/FreeLibrary`
  后端；`load` 的命令钩子门从 unix 扩到 `any(unix, windows)`。
- 说明：Windows 当前是 **check 级端口**——exec/子进程命令族尚未提供
  （缺 Windows 进程模型与测试），不是静默降级。
