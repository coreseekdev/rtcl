// stage.js — 中央画布：活体渲染 + 选中覆盖层（docs/UI-DESIGNER.md §5）
//
// 真 ui-runtime 接入（照 ui.html 先例）：_ui 桥 → applyOps，载入脚本
// 即在画布内渲染 surface。选中覆盖层 pointer-events:none 只画框；
// 命中检测走 data-ui-path（ui-runtime create 时已打标，零运行时改动）。
// 组件样式为运行时暗色主题（injectUiStyles 与 ui.html 共享）——画板
// 给深灰底诚实呈现真实观感；浅色主题化是后续批次候选。

import { createUiRuntime, registerDomRenderers, injectUiStyles } from '../ui-runtime.js?v=d-m2b2';

// Tcl 双引号词转义（无损四替换，docs/UI-DSL.md §8.19）
const brace = (s) => '"' + String(s)
  .replace(/\\/g, '\\\\').replace(/"/g, '\\"')
  .replace(/\$/g, '\\$').replace(/\[/g, '\\[') + '"';

export function createStage({ scrollEl, viewportEl, canvasEl, labelEl }, rtcl, ir) {
  injectUiStyles();

  const runtime = createUiRuntime(canvasEl, {
    // 组件事件回灌（契约 §2.4）——设计模式下冻结是 C 棒的事，本批
    // 画布即真实预览（点 button 真触发 -command）
    fire: (path, event, detail) => {
      try {
        rtcl.dispatch_event(detail === undefined
          ? `::ui::fire ${path} ${event}`
          : `::ui::fire ${path} ${event} ${detail}`);
      } catch (e) { ir.emit('error', String(e && e.message || e)); }
    },
    commitModel: (path, value) => {
      try { rtcl.dispatch_event(`ui::model set ${path} ${brace(JSON.stringify(value))}`); }
      catch (e) { ir.emit('error', String(e && e.message || e)); }
    },
    onError: (m) => ir.emit('error', m),
  });
  registerDomRenderers(runtime);

  // _ui 是唯一桥命令（契约 §3）
  rtcl.register_command('_ui', (opsJson) => {
    runtime.applyOps(JSON.parse(opsJson));
    return '';
  });

  // 覆盖层（选中框 + 名称标签）
  const overlay = document.createElement('div');
  overlay.className = 'stage-overlay';
  const box = document.createElement('div');
  box.className = 'sel-box';
  box.hidden = true;
  const tag = document.createElement('div');
  tag.className = 'sel-name';
  box.appendChild(tag);
  overlay.appendChild(box);
  scrollEl.appendChild(overlay);

  function drawSelection(path) {
    if (!path) { box.hidden = true; return; }
    const el = canvasEl.querySelector(`[data-ui-path="${path}"]`);
    if (!el) { box.hidden = true; return; }
    const r = el.getBoundingClientRect();
    // 坐标系 = overlay 自身（inset 40/12/12 与画板对齐），不是 scrollEl
    // ——否则 overlay 的偏移会双重计入，框整体漂移（D-M2b 实测 38px）。
    const o = overlay.getBoundingClientRect();
    box.style.left = (r.left - o.left - 2) + 'px';
    box.style.top = (r.top - o.top - 2) + 'px';
    box.style.width = (r.width + 4) + 'px';
    box.style.height = (r.height + 4) + 'px';
    tag.textContent = path;
    box.hidden = false;
  }

  // 命中检测：点击 → 最近的带路径祖先 → 选中总线（空白 = 取消）
  canvasEl.addEventListener('click', (ev) => {
    const el = ev.target.closest('[data-ui-path]');
    ir.select(el ? el.dataset.uiPath : null);
  });
  viewportEl.addEventListener('scroll', () => drawSelection(ir.selected));
  if (window.ResizeObserver) {
    new ResizeObserver(() => drawSelection(ir.selected)).observe(canvasEl);
  }
  ir.on('select', (ev) => drawSelection(ev.detail));

  return {
    runtime,
    // 载入：清旧 widget（Tcl 侧 destroy → op → runtime delete；注册表
    // 跨 design_load 持久，重载前必须清）→ design_load（捕获+eval 一体）
    // → IR 模型重建。
    load(script) {
      rtcl.exec('foreach p [dict keys $::ui::widgets] { catch {ui::destroy $p} }');
      const json = rtcl.design_load(script);
      const records = JSON.parse(json);
      ir.setFrom(records, script);
      ir.select(null);
      return records;
    },
    // C 棒编辑用：applyOps 直通（新增/配置/删除走活体 op 流）
    apply(ops) { runtime.applyOps(ops); },
  };
}
