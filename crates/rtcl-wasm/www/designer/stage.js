// stage.js — 中央画布：活体渲染 + 选中覆盖层（docs/UI-DESIGNER.md §5）
//
// 真 ui-runtime 接入（照 ui.html 先例）：_ui 桥 → applyOps，载入脚本
// 即在画布内渲染 surface。选中覆盖层 pointer-events:none 只画框；
// 命中检测走 data-ui-path（ui-runtime create 时已打标，零运行时改动）。
// 组件样式为运行时暗色主题（injectUiStyles 与 ui.html 共享）——画板
// 给深灰底诚实呈现真实观感；浅色主题化是后续批次候选。

import { createUiRuntime, registerDomRenderers, injectUiStyles } from '../ui-runtime.js?v=d-m42';
import { CONTAINER_KINDS as CONTAINERS } from './ir.js?v=d-m41';

// Tcl 双引号词转义（无损四替换，docs/UI-DSL.md §8.19）
const brace = (s) => '"' + String(s)
  .replace(/\\/g, '\\\\').replace(/"/g, '\\"')
  .replace(/\$/g, '\\$').replace(/\[/g, '\\[') + '"';

export function createStage({ scrollEl, viewportEl, canvasEl, labelEl }, rtcl, ir) {
  injectUiStyles();

  // 设计模式（默认开）：组件事件回灌挂门闩——画布点击只选中不触发
  // -command/model 回写（docs/UI-DESIGNER.md §5 设计模式纪律）。
  let designMode = true;

  const runtime = createUiRuntime(canvasEl, {
    fire: (path, event, detail) => {
      if (designMode) return;
      try {
        rtcl.dispatch_event(detail === undefined
          ? `::ui::fire ${path} ${event}`
          : `::ui::fire ${path} ${event} ${detail}`);
      } catch (e) { ir.emit('error', String(e && e.message || e)); }
    },
    commitModel: (path, value) => {
      if (designMode) return;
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

  // 命中检测：点击 → 最近的带路径祖先 → 选中总线（空白 = 取消）。
  // 插入模式（inserting 回调挂着）：点击目标 = 最近容器祖先。
  let inserting = null;   // {kind, onPick(path)} | null
  canvasEl.addEventListener('click', (ev) => {
    const el = ev.target.closest('[data-ui-path]');
    if (inserting) {
      const cb = inserting;
      setInserting(null);
      // 容器判定：点击元素自身是容器型 → 直接用；否则向上找最近容器
      let node = el;
      let picked = null;
      while (node) {
        const p = node.dataset?.uiPath;
        if (p && ir.byPath.get(p) && CONTAINERS.has(ir.byPath.get(p).kind)) { picked = p; break; }
        node = node.parentElement;
      }
      cb.onPick(picked);
      ev.stopPropagation();
      return;
    }
    ir.select(el ? el.dataset.uiPath : null);
  });
  // 插入模式视觉：画布光标 + 全部容器落点常亮虚线（空容器占位框
  // 同样命中——零高细线问题由 CSS :empty 占位解决）。
  function markDropTargets(on) {
    for (const el of canvasEl.querySelectorAll('[data-ui-path]')) {
      const w = ir.byPath.get(el.dataset.uiPath);
      el.classList.toggle('drop-target', !!on && !!w && CONTAINERS.has(w.kind));
    }
  }
  function setInserting(state) {
    inserting = state;
    canvasEl.classList.toggle('inserting', !!state);
    viewportEl.classList.toggle('inserting', !!state);
    markDropTargets(!!state);
    ir.emit('insertmode', state ? state.kind : null);
  }

  viewportEl.addEventListener('scroll', () => drawSelection(ir.selected));
  if (window.ResizeObserver) {
    new ResizeObserver(() => drawSelection(ir.selected)).observe(canvasEl);
  }
  ir.on('select', (ev) => drawSelection(ev.detail));
  ir.on('records', () => { if (inserting) markDropTargets(true); });

  return {
    runtime,
    // 载入：清理双通道（Tcl destroy 清 Tcl widgets dict + 大部分；
    // runtime.paths() 全清 JS 侧插入的 widget——Tcl 字典不知道它们，
    // 漏清重载撞 "already exists"，D-M3 undo 实锤）→ design_load
    // （捕获+eval 一体）→ IR 模型重建。载入即检查点（undo 栈归零）。
    load(script) {
      setInserting(null);
      rtcl.exec('foreach p [dict keys $::ui::widgets] { catch {ui::destroy $p} }');
      runtime.applyOps(runtime.paths().map((p) => ({ op: 'delete', path: p })));
      const json = rtcl.design_load(script);
      const records = JSON.parse(json);
      ir.setFrom(records, script);
      ir.select(null);
      return records;
    },
    // 编辑闭环：applyOps 直通（新增/配置/删除走活体 op 流）
    apply(ops) { runtime.applyOps(ops); },
    // 设计模式开关（默认开）：开 = 画布点击只选中不触发组件事件
    setDesignMode(on) { designMode = on; },
    getDesignMode() { return designMode; },
    // 插入模式：onPick(容器 path|null) 在画布点击时回调（null=空白）
    beginInsert(kind, onPick) { setInserting({ kind, onPick }); },
    cancelInsert() { setInserting(null); },
  };
}
