// core/__tests__/world.test.ts —— bundle/画框/相机纯函数
import { describe, expect, it } from 'vitest';
import {
  contentBounds,
  normalizeFrame,
  parseBundle,
  pruneFrames,
  reconcileFrames,
  screenToWorld,
  serializeBundle,
  snap,
  worldToScreen,
  zoomAt,
  WORLD_GRID,
} from '../world';

describe('world 网格与画框', () => {
  it('snap：8px 网格取整', () => {
    expect(snap(0)).toBe(0);
    expect(snap(11)).toBe(8);
    expect(snap(13)).toBe(16);
    expect(snap(-3)).toBe(0);
    expect(snap(11, 4)).toBe(12);
  });

  it('normalizeFrame：四边吸附 + 最小 64', () => {
    const f = normalizeFrame({ x: 13, y: 5, w: 100, h: 3 });
    expect(f).toEqual({ x: 16, y: 8, w: 104, h: 64 });
  });

  it('reconcileFrames：新增画框放在现有内容右侧、保留旧画框', () => {
    const frames = reconcileFrames(['.s', '.s2'], {}, WORLD_GRID);
    expect(frames['.s']).toEqual({ x: 0, y: 0, w: 480, h: 480, ws: 0 });
    expect(frames['.s2'].x).toBe(480 + 24);
    expect(frames['.s2'].x % WORLD_GRID).toBe(0);
    // 已有位置不被覆盖
    const kept = reconcileFrames(['.s'], frames, WORLD_GRID);
    expect(kept['.s'].x).toBe(0);
    // 已删除 surface 的旧画框保留（undo 位置不丢）
    expect(kept['.s2']).toBeDefined();
  });

  it('contentBounds：多画框包围盒', () => {
    const b = contentBounds({
      '.a': { x: 0, y: 0, w: 100, h: 50 },
      '.b': { x: 200, y: 100, w: 100, h: 50 },
    });
    expect(b).toEqual({ x: 0, y: 0, w: 300, h: 150 });
    expect(contentBounds({})).toBeNull();
  });
});

describe('相机变换', () => {
  it('screenToWorld / worldToScreen 互逆', () => {
    const cam = { x: 40, y: -20, zoom: 1.5 };
    const s = worldToScreen(cam, 120, 80);
    const w = screenToWorld(cam, s.x, s.y);
    expect(w.x).toBeCloseTo(120);
    expect(w.y).toBeCloseTo(80);
  });

  it('zoomAt：锚点下的世界坐标不动', () => {
    const cam = { x: 0, y: 0, zoom: 1 };
    const before = screenToWorld(cam, 300, 200);
    const next = zoomAt(cam, 300, 200, 2);
    const after = screenToWorld(next, 300, 200);
    expect(after.x).toBeCloseTo(before.x);
    expect(after.y).toBeCloseTo(before.y);
    expect(next.zoom).toBe(2);
  });
});

describe('bundle.json', () => {
  it('parseBundle：非法 JSON → 默认值', () => {
    const b = parseBundle('{oops');
    expect(b.version).toBe(1);
    expect(b.world.grid).toBe(8);
    expect(b.world.workspaces).toHaveLength(4);
    expect(b.world.activeWorkspace).toBe(0);
    expect(b.world.bg).toBe('#494c47');
    expect(b.chrome.left.w).toBe(320);
    expect(b.script).toBe('');
  });

  it('parseBundle：画布背景色（hex 校验）', () => {
    const ok = parseBundle(JSON.stringify({ world: { bg: '#f3f5f2' } }));
    const bad = parseBundle(JSON.stringify({ world: { bg: 'red' } }));
    expect(ok.world.bg).toBe('#f3f5f2');
    expect(bad.world.bg).toBe('#494c47');
  });

  it('parseBundle：旧 world.camera 迁移到工作区 1；ws/collapsed 保留', () => {
    const b = parseBundle(
      JSON.stringify({
        world: {
          camera: { x: 12, y: 34, zoom: 2 },
          surfaces: { '.s': { x: 0, y: 0, w: 100, h: 100, ws: 2, collapsed: true } },
        },
      }),
    );
    expect(b.world.workspaces).toHaveLength(4);
    expect(b.world.workspaces[0].camera).toEqual({ x: 12, y: 34, zoom: 2 });
    expect(b.world.camera).toEqual({ x: 12, y: 34, zoom: 2 });
    expect(b.world.surfaces['.s'].ws).toBe(2);
    expect(b.world.surfaces['.s'].collapsed).toBe(true);
  });

  it('parseBundle：工作区相机/激活工作区', () => {
    const b = parseBundle(
      JSON.stringify({
        world: {
          activeWorkspace: 2,
          workspaces: [
            { camera: { x: 1, y: 2, zoom: 0.5 } },
            { camera: { x: 3, y: 4, zoom: 1 } },
            { camera: { x: 5, y: 6, zoom: 1.5 } },
          ],
        },
      }),
    );
    expect(b.world.activeWorkspace).toBe(2);
    expect(b.world.workspaces[2].camera).toEqual({ x: 5, y: 6, zoom: 1.5 });
    expect(b.world.camera).toEqual({ x: 5, y: 6, zoom: 1.5 });
  });

  it('parseBundle：旧版裸脚本迁移', () => {
    const b = parseBundle(JSON.stringify('ui::surface .s'));
    expect(b.script).toBe('ui::surface .s');
    expect(b.world.surfaces).toEqual({});
  });

  it('parseBundle：部分字段容错 + 画框归一化', () => {
    const b = parseBundle(
      JSON.stringify({
        version: 1,
        script: 'x',
        world: { grid: 8, camera: { zoom: 99 }, surfaces: { '.s': { x: 3, y: 5, w: 100, h: 100 } } },
        chrome: { left: { width: 9999 } },
      }),
    );
    expect(b.world.camera.zoom).toBe(4); // clamp
    expect(b.world.surfaces['.s']).toEqual({ x: 0, y: 8, w: 104, h: 104 });
    expect(b.chrome.left.w).toBe(1600); // clamp
    expect(b.chrome.bottom.h).toBe(224);
    expect(b.chrome.minimap.collapsed).toBe(false);
    expect(b.chrome.inspector.collapsed).toBe(false);
    expect(b.chrome.opacity).toBe(1); // 默认
  });

  it('parseBundle：面板透明度 clamp 0.5–1', () => {
    const lo = parseBundle(JSON.stringify({ chrome: { opacity: 0.1 } }));
    const hi = parseBundle(JSON.stringify({ chrome: { opacity: 9 } }));
    expect(lo.chrome.opacity).toBe(0.5);
    expect(hi.chrome.opacity).toBe(1);
  });

  it('parseBundle：旧 right.collapsed 迁移为鸟瞰图/监视器双收起', () => {
    const b = parseBundle(JSON.stringify({ chrome: { right: { collapsed: true, width: 200 } } }));
    expect(b.chrome.minimap.collapsed).toBe(true);
    expect(b.chrome.inspector.collapsed).toBe(true);
  });

  it('serializeBundle：画框按网格归一化后写回', () => {
    const b = parseBundle(null);
    b.script = 'ui::surface .s';
    b.world.surfaces['.s'] = { x: 3, y: 3, w: 100, h: 100 };
    const out = JSON.parse(serializeBundle(b));
    expect(out.script).toBe('ui::surface .s');
    expect(out.world.surfaces['.s']).toEqual({ x: 0, y: 0, w: 104, h: 104 });
    expect(out.world.grid).toBe(8);
  });

  it('pruneFrames：删除的 surface 不留 stale 画框（fitContent 包围盒）', () => {
    const frames = {
      '.a': { x: 0, y: 0, w: 100, h: 100 },
      '.s': { x: 200, y: 0, w: 100, h: 100 },
      '.s2': { x: 5000, y: 0, w: 480, h: 480 },
    };
    const kept = pruneFrames(['.a'], frames);
    expect(Object.keys(kept)).toEqual(['.a']);
    // 完全覆盖时保持对象身份（避免无谓 state 更新）
    const same = pruneFrames(['.a', '.s', '.s2'], frames);
    expect(same).toBe(frames);
  });
});
