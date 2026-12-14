# Probe: load/unload path 形错误面 vs tclsh9.1（逐字节，2026-12-15）。
# 双机制统一抽象的守卫面（dynmod.rs 模块头）：native dlopen stub 与
# wasm/embedded 组合的统一错误臂单源 dynmod::path_{load,unload}_unavailable
# ——本探针在 native 侧钉形（wasm 组合同一函数同一错误形，rtcl-wasm
# 构建面由 cargo check + wasm 产物测试覆盖）。
# 钉形（oracle inst tclsh9.1 逐字节）：
#   - prefix 猜测 = Tcl_FSSplitPath 末元素（尾分隔符不产生空末元素：
#     "/nonexistent/" 走到文件错误而非 WHATLIBRARY——修复前 rtcl 以
#     rsplit('/').next() 得空串误报 WHATLIBRARY）
#   - WHATLIBRARY（load -global / load / / load . / load ..so /
#     load /nonexistent/.so，errorCode TCL OPERATION LOAD WHATLIBRARY）
#   - couldn't load file（不存在文件；errorCode NONE）
#   - unload NEVERLOADED 文案 + errorCode TCL OPERATION UNLOAD
#     NEVERLOADED（修复前 rtcl errorCode = NONE）
#   - 静态臂 NOTSTATIC、arity WRONGARGS、未知选项
# 不钉（立案分歧面）：存在的非 .so 文件（oracle 真 dlopen 得平台
# dlerror 文本；rtcl 报 unsupported loader——DIVERGENCES 立案）。
foreach s {
    {load /nonexistent/foo.so}
    {load /nonexistent/foo.so tcl9}
    {load /nonexistent/libtcl9foo.so}
    {load /nonexistent/}
    {load /nonexistent//x.so}
    {load foo.so}
    {load /nonexistent/foo9x.so}
    {load /nonexistent/日本語.so}
    {load /nonexistent/.so}
    {load /nonexistent/_x.so}
    {load /nonexistent/a}
    {load /nonexistent/foo.txt}
    {load /}
    {load .}
    {load ..so}
    {load -global}
    {load -- -global}
    {load -bogus /x.so}
    {unload /nonexistent/foo.so}
    {unload /nonexistent/foo.so nosuchinterp}
    {unload -bogus /nonexistent/foo.so}
    {unload -keeplibrary}
    {unload -- /nonexistent/foo.so}
    {unload}
    {load {} nosuchprefix}
    {load}
    {load a b c d}
} {
    set code [catch $s r opts]
    set ec ""
    if {$code != 0} { set ec [dict get $opts -errorcode] }
    puts "$s => $code|[string map [list \n |] $r]|[string map [list \n |] $ec]"
}
