// dynmod-bridge.js — rtcl 的 wasm `load`/`unload` 扩展模块桥（零 JS 直调表槽 ABI）。
//
// 约定：
//   1. JS 宿主先把侧 wasm 模块实例化好（WebAssembly.instantiate 是异步的，
//      而 Tcl 的 load 是同步命令——所以走"宿主预实例化 + 注册表挂线"）。
//   2. 宿主为模块申请一个 wasm 表槽（`allocWasmSlot`）、把模块导出的
//      `rtcl_mod_call` 写入 `rawExports.__indirect_function_table` 对应槽位，
//      再用 `registerWasmModule(name, slot, { '::name::cmd': opId })` 注册
//      包装命令；Tcl `load name` 装载后命令直接 call_indirect 进模块，
//      参数/结果经 guest 导入 `rtcl_arg_*`/`rtcl_out_*` 流式收发，无 JS
//      回调参与分派。
//   3. `unload name` 解除包装；`unregisterRuntimeModule(name)` 连注册表
//      与表槽一起释放。
//
// 端到端示例（浏览器主线程或 worker 均可）：

const fnv1a32 = (str) => {
  let h = 0x811c9dc5;
  for (const b of new TextEncoder().encode(str)) {
    h ^= b;
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h >>> 0;
};

export async function installDynmod(rtclHandle, moduleUrl, rawExports) {
  // ① 实例化侧模块（wasm32-unknown-unknown 的 no_std Rust crate 产物，
  //    导入 rtcl guest 流函数）。
  const { instance } = await WebAssembly.instantiateStreaming(
    fetch(moduleUrl),
    {
      rtcl: {
        rtcl_arg_count: rawExports.rtcl_dynmod_arg_count,
        rtcl_arg_len: rawExports.rtcl_dynmod_arg_len,
        rtcl_arg_byte: rawExports.rtcl_dynmod_arg_byte,
        rtcl_out_byte: rawExports.rtcl_dynmod_out_byte,
      },
    },
  );
  const ex = instance.exports;

  // ② 申请表槽并写入模块的 rtcl_mod_call。
  const slot = rtclHandle.allocWasmSlot();
  const idx = Number(rawExports.rtcl_dynmod_slot_index(slot));
  if (!Number.isInteger(idx) || idx < 0 || idx >= rawExports.__indirect_function_table.length) {
    throw new Error(`bad wasm module slot: ${slot} -> ${idx}`);
  }
  rawExports.__indirect_function_table.set(idx, ex.rtcl_mod_call);

  // ③ 登记：此后 Tcl 侧 `load myext` / `myext::add 20 22` / `unload myext`。
  rtclHandle.registerWasmModule('myext', slot, {
    '::myext::add': fnv1a32('add'),
    '::myext::version': fnv1a32('version'),
  });
  return slot;
}
