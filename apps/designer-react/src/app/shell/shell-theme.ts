// app/shell/shell-theme.ts —— 壳层浅色主题（覆盖 ui-runtime demo 暗色样式）
// 对齐真实设计器观感：白面板/浅色控件/深色文字。
export const SHELL_THEME_CSS = `
.shell-host [data-ui-path] { pointer-events: auto; }
.shell-host .rui-row .rui-text { white-space: nowrap; }
.shell-host .rui-btn { background: #fbfdfa; color: #292b28; border: 1px solid #d8dad7; border-radius: 6px; padding: 4px 12px; font: inherit; font-size: 13px; cursor: pointer; white-space: nowrap; }
.shell-host .rui-btn:hover { background: #f0f2ef; }
.shell-host .rui-text { color: #292b28; }
.shell-host .rui-text[data-variant="h2"] { font-size: 17px; font-weight: 600; }
.shell-host .rui-text[data-variant="h3"] { font-size: 15px; font-weight: 600; white-space: nowrap; }
.shell-host .rui-text[data-variant="caption"] { font-size: 11px; color: #8b8e89; white-space: nowrap; }
.shell-host .rui-tree { background: #fbfdfa; border: 1px solid #e4e6e3; border-radius: 6px; padding: 4px; font-size: 12px; color: #292b28; }
.shell-host .rui-kv { background: #fff; border: 1px solid #e4e6e3; border-radius: 6px; overflow: hidden; }
.shell-host .rui-kv-row { display: flex; border-bottom: 1px solid #e7e9e6; }
.shell-host .rui-kv-row:last-child { border-bottom: none; }
.shell-host .rui-kv-k { flex: 0 0 38%; padding: 5px 10px; color: #8b8e89; font-family: ui-monospace, monospace; font-size: 11px; background: #fbfdfa; }
.shell-host .rui-kv-v { flex: 1; padding: 5px 10px; font-family: ui-monospace, monospace; font-size: 11px; color: #292b28; }
.shell-host .rui-kv-empty { padding: 12px; color: #8b8e89; font-size: 12px; text-align: center; }
.shell-host .rui-log { background: #fbfdfa; border: 1px solid #e4e6e3; border-radius: 6px; padding: 6px 10px; font-family: ui-monospace, monospace; font-size: 12px; line-height: 20px; color: #292b28; overflow: auto; }
.shell-host .rui-log-line { white-space: pre-wrap; }
.shell-host .rui-log-info { color: #292b28; }
.shell-host .rui-log-warn { color: #8a6d1f; }
.shell-host .rui-log-error { color: #a3342d; }
.shell-host .rui-form { display: flex; flex-direction: column; gap: 8px; }
.shell-host .rui-confirm { border: 1px solid #d8dad7; border-radius: 8px; background: #fff; padding: 10px; display: flex; flex-direction: column; gap: 8px; }
.shell-host .rui-confirm-preview { font-size: 12px; color: #292b28; white-space: pre-wrap; font-family: ui-monospace, monospace; }
.shell-host .rui-field { display: flex; flex-direction: column; gap: 3px; font-size: 12px; color: #8b8e89; }
.shell-host .rui-field-input, .shell-host input[type="text"], .shell-host input[type="number"] { border: 1px solid #d8dad7; border-radius: 5px; padding: 4px 8px; font: inherit; background: #fff; color: #292b28; min-width: 0; }
.shell-host input[type="checkbox"] { accent-color: #292b28; }
.shell-host select { border: 1px solid #d8dad7; border-radius: 5px; padding: 4px 8px; font: inherit; background: #fff; color: #292b28; }
.shell-host hr { border: none; border-top: 1px solid #e4e6e3; width: 100%; margin: 0; align-self: center; }
/* Table */
.shell-host .rui-table { background: #fff; border: 1px solid #e4e6e3; border-radius: 6px; font-size: 12px; color: #292b28; border-collapse: collapse; width: 100%; }
.shell-host .rui-table th { text-align: left; background: #fbfdfa; color: #8b8e89; font-weight: 600; border-bottom: 1px solid var(--border); padding: 5px 10px; }
.shell-host .rui-table td { border-bottom: 1px solid #e7e9e6; padding: 5px 10px; }
.shell-host .rui-table .row-action { border: 1px solid #d8dad7; background: #fbfdfa; color: #292b28; border-radius: 4px; padding: 2px 8px; margin-left: 4px; cursor: pointer; font: inherit; font-size: 11px; }
/* Trace */
.shell-host .rui-trace { background: #fbfdfa; border: 1px solid #e4e6e3; border-radius: 6px; padding: 6px; font-family: ui-monospace, monospace; font-size: 11px; color: #292b28; }
.shell-host .rui-trace-row { display: flex; align-items: center; gap: 6px; padding: 2px 0; }
.shell-host .rui-trace-name { flex: 0 0 120px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.shell-host .rui-trace-track { flex: 1; height: 14px; background: #eef0ed; border-radius: 3px; position: relative; }
.shell-host .rui-trace-bar { position: absolute; height: 10px; background: #7aa7d8; border-radius: 2px; top: 2px; }
/* Chart */
.shell-host .rui-chart { background: #fbfdfa; border: 1px solid #e4e6e3; border-radius: 6px; min-height: 80px; }
.shell-host .rui-chart-plot { position: relative; }
.shell-host .rui-chart-grid { position: absolute; left: 0; right: 0; border-top: 1px solid #eef0ed; }
.shell-host .rui-chart-ytick { position: absolute; right: 4px; transform: translateY(-50%); font-size: 10px; color: #8b8e89; font-family: ui-monospace, monospace; }
.shell-host .rui-chart-xtick { position: absolute; bottom: 2px; transform: translateX(-50%); font-size: 10px; color: #8b8e89; }
.shell-host .rui-chart-bar { position: absolute; bottom: 0; background: #7aa7d8; border-radius: 2px 2px 0 0; }
.shell-host .rui-chart-dot { position: absolute; width: 6px; height: 6px; border-radius: 50%; background: #7aa7d8; transform: translate(-50%, -50%); }
.shell-host .rui-chart-svg { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; }
.shell-host .rui-chart-svg polyline { fill: none; stroke: #7aa7d8; stroke-width: 1.5; vector-effect: non-scaling-stroke; }
.shell-host .rui-chart-svg polygon { fill: rgba(122,167,216,0.2); }
.shell-host .rui-chart-empty { color: #8b8e89; font-size: 12px; text-align: center; padding: 20px; }
/* Tree 行样式补充 */
.shell-host .rui-tree-row { border: 0; background: transparent; font: inherit; font-size: 12px; color: #292b28; padding: 2px 6px; border-radius: 4px; }
.shell-host .rui-tree-toggle:hover { background: #f0f2ef; }
.shell-host .rui-tree-k { color: #2b4a6b; font-family: ui-monospace, monospace; font-size: 11px; }
.shell-host .rui-tree-v { color: #8b8e89; font-size: 11px; }
.shell-host .rui-tree-preview { color: #8b8e89; font-size: 11px; }
/* Form/Confirm 补充 */
.shell-host .rui-form-label { font-size: 12px; color: #8b8e89; }
.shell-host .rui-form-input { border: 1px solid #d8dad7; border-radius: 5px; padding: 4px 8px; font: inherit; background: #fff; color: #292b28; min-width: 0; }
.shell-host .rui-confirm { border: 1px solid #d8dad7; border-radius: 8px; background: #fff; padding: 10px; }
.shell-host .rui-confirm-preview { font-size: 12px; color: #292b28; white-space: pre-wrap; font-family: ui-monospace, monospace; }
.shell-host .rui-btn-primary { background: #292b28; color: #fff; border-color: #292b28; }
/* Field/Checkbox */
.shell-host .rui-field { display: flex; flex-direction: column; gap: 3px; }
.shell-host .rui-field-label { font-size: 12px; color: #8b8e89; }
.shell-host .rui-field-input { border: 1px solid #d8dad7; border-radius: 5px; padding: 4px 8px; font: inherit; background: #fff; color: #292b28; min-width: 0; }
.shell-host .rui-check { display: flex; gap: 6px; align-items: center; font-size: 13px; color: #292b28; }
.shell-host .rui-check input { accent-color: #292b28; }
.shell-host input[type="text"], .shell-host input[type="number"] { border: 1px solid #d8dad7; border-radius: 5px; padding: 4px 8px; font: inherit; background: #fff; color: #292b28; min-width: 0; }
.shell-host input[type="checkbox"] { accent-color: #292b28; }
.shell-host select { border: 1px solid #d8dad7; border-radius: 5px; padding: 4px 8px; font: inherit; background: #fff; color: #292b28; }
.shell-host hr { border: none; border-top: 1px solid #e4e6e3; width: 100%; margin: 0; align-self: center; }
`;
