// views/preview/WidgetPreview.tsx —— 组件 kind 的 SVG 缩略图（调色板/检视器预览）
//
// 参考 VB/Delphi/Qt Creator 的组件面板：每个控件有可识别的视觉预览，
// 而不是只有文字。纯 SVG，无外部资源。
import type { ReactNode } from 'react';

const S = { fill: 'none', stroke: '#8b8e89', strokeWidth: 1.4, strokeLinecap: 'round' as const, strokeLinejoin: 'round' as const };
const F = { fill: '#c9cbc7' };

export function WidgetPreview({ kind }: { kind: string }) {
  const k = kind.toLowerCase();
  let body: ReactNode;
  switch (k) {
    case 'surface':
      body = (
        <>
          <rect x="3" y="3" width="114" height="42" rx="3" {...S} />
          <line x1="3" y1="13" x2="117" y2="13" {...S} />
          <rect x="9" y="19" width="46" height="4" rx="2" {...F} />
          <rect x="9" y="28" width="70" height="4" rx="2" {...F} opacity="0.6" />
        </>
      );
      break;
    case 'row':
      body = (
        <>
          <rect x="5" y="14" width="30" height="20" rx="2" {...S} />
          <rect x="45" y="14" width="30" height="20" rx="2" {...S} />
          <rect x="85" y="14" width="30" height="20" rx="2" {...S} />
        </>
      );
      break;
    case 'column':
      body = (
        <>
          <rect x="30" y="3" width="60" height="11" rx="2" {...S} />
          <rect x="30" y="18" width="60" height="11" rx="2" {...S} />
          <rect x="30" y="33" width="60" height="11" rx="2" {...S} />
        </>
      );
      break;
    case 'card':
      body = (
        <>
          <rect x="14" y="5" width="92" height="38" rx="3" {...S} />
          <rect x="22" y="12" width="34" height="4" rx="2" {...F} />
          <rect x="22" y="21" width="60" height="3" rx="1.5" {...F} opacity="0.65" />
          <rect x="22" y="28" width="48" height="3" rx="1.5" {...F} opacity="0.65" />
        </>
      );
      break;
    case 'tabs':
      body = (
        <>
          <rect x="6" y="9" width="26" height="8" rx="2" {...S} />
          <rect x="34" y="9" width="26" height="8" rx="2" {...S} />
          <rect x="6" y="17" width="108" height="26" rx="2" {...S} />
        </>
      );
      break;
    case 'divider':
      body = <line x1="8" y1="24" x2="112" y2="24" {...S} />;
      break;
    case 'text':
      body = (
        <>
          <rect x="12" y="14" width="96" height="6" rx="3" {...F} />
          <rect x="12" y="26" width="66" height="4" rx="2" {...F} opacity="0.6" />
        </>
      );
      break;
    case 'image':
      body = (
        <>
          <rect x="18" y="6" width="84" height="36" rx="3" {...S} />
          <circle cx="40" cy="18" r="4" {...S} />
          <path d="M22 38 L50 22 L64 32 L76 24 L98 38" {...S} />
        </>
      );
      break;
    case 'icon':
      body = (
        <>
          <circle cx="60" cy="24" r="15" {...S} />
          <path d="M60 13 L64 21 L73 22 L66 28 L68 37 L60 32 L52 37 L54 28 L47 22 L56 21 Z" {...F} />
        </>
      );
      break;
    case 'button':
      body = (
        <>
          <rect x="24" y="13" width="72" height="22" rx="5" {...S} />
          <rect x="44" y="21" width="32" height="5" rx="2.5" {...F} />
        </>
      );
      break;
    case 'field':
      body = (
        <>
          <rect x="14" y="8" width="30" height="4" rx="2" {...F} opacity="0.6" />
          <rect x="14" y="17" width="92" height="22" rx="3" {...S} />
          <line x1="22" y1="28" x2="48" y2="28" {...S} />
        </>
      );
      break;
    case 'checkbox':
      body = (
        <>
          <rect x="16" y="17" width="14" height="14" rx="2" {...S} />
          <path d="M20 24 L24 28 L31 20" {...S} />
          <rect x="38" y="21" width="52" height="5" rx="2.5" {...F} opacity="0.7" />
        </>
      );
      break;
    case 'slider':
      body = (
        <>
          <line x1="14" y1="24" x2="106" y2="24" {...S} />
          <circle cx="48" cy="24" r="7" {...S} fill="#fff" />
        </>
      );
      break;
    case 'choice':
      body = (
        <>
          <rect x="18" y="14" width="84" height="20" rx="3" {...S} />
          <path d="M88 21 L92 26 L96 21" {...S} />
        </>
      );
      break;
    case 'datetime':
      body = (
        <>
          <rect x="18" y="8" width="84" height="34" rx="3" {...S} />
          <line x1="18" y1="17" x2="102" y2="17" {...S} />
          <path d="M28 12 V20 M48 12 V20 M68 12 V20 M88 12 V20" {...S} />
        </>
      );
      break;
    case 'table':
      body = (
        <>
          <rect x="6" y="6" width="108" height="36" rx="2" {...S} />
          <line x1="6" y1="16" x2="114" y2="16" {...S} />
          <line x1="6" y1="26" x2="114" y2="26" {...S} />
          <line x1="42" y1="6" x2="42" y2="42" {...S} opacity="0.6" />
          <line x1="78" y1="6" x2="78" y2="42" {...S} opacity="0.6" />
        </>
      );
      break;
    case 'chart':
      body = (
        <>
          <rect x="12" y="4" width="96" height="40" rx="2" {...S} />
          <path d="M20 36 L38 26 L54 30 L70 17 L88 22 L100 12" {...S} />
          <circle cx="70" cy="17" r="2.5" {...F} />
        </>
      );
      break;
    case 'log':
      body = (
        <>
          <rect x="8" y="6" width="104" height="36" rx="2" {...S} />
          <rect x="16" y="13" width="70" height="3" rx="1.5" {...F} />
          <rect x="16" y="21" width="88" height="3" rx="1.5" {...F} opacity="0.7" />
          <rect x="16" y="29" width="54" height="3" rx="1.5" {...F} opacity="0.55" />
        </>
      );
      break;
    case 'kv':
      body = (
        <>
          <rect x="12" y="6" width="96" height="36" rx="2" {...S} />
          <line x1="12" y1="18" x2="108" y2="18" {...S} />
          <line x1="12" y1="30" x2="108" y2="30" {...S} />
          <line x1="44" y1="6" x2="44" y2="42" {...S} opacity="0.6" />
        </>
      );
      break;
    case 'tree':
      body = (
        <>
          <rect x="10" y="9" width="10" height="4" rx="1" {...F} />
          <rect x="26" y="17" width="42" height="4" rx="1" {...F} opacity="0.75" />
          <rect x="26" y="25" width="34" height="4" rx="1" {...F} opacity="0.6" />
          <rect x="26" y="33" width="48" height="4" rx="1" {...F} opacity="0.5" />
        </>
      );
      break;
    case 'diff':
      body = (
        <>
          <rect x="8" y="6" width="50" height="36" rx="2" {...S} />
          <rect x="62" y="6" width="50" height="36" rx="2" {...S} />
          <path d="M60 24 H64" {...S} />
        </>
      );
      break;
    case 'confirm':
      body = (
        <>
          <rect x="20" y="6" width="80" height="36" rx="3" {...S} />
          <rect x="28" y="14" width="48" height="4" rx="2" {...F} />
          <rect x="56" y="30" width="18" height="7" rx="2" {...S} />
          <rect x="78" y="30" width="18" height="7" rx="2" {...S} />
        </>
      );
      break;
    case 'form':
      body = (
        <>
          <rect x="12" y="7" width="30" height="4" rx="2" {...F} opacity="0.6" />
          <rect x="12" y="15" width="96" height="9" rx="2" {...S} />
          <rect x="12" y="29" width="30" height="4" rx="2" {...F} opacity="0.6" />
          <rect x="12" y="36" width="96" height="7" rx="2" {...S} />
        </>
      );
      break;
    case 'trace':
      body = (
        <>
          <rect x="8" y="7" width="104" height="34" rx="2" {...S} />
          <rect x="18" y="13" width="42" height="5" rx="2" {...F} />
          <rect x="30" y="21" width="56" height="5" rx="2" {...F} opacity="0.7" />
          <rect x="22" y="29" width="66" height="5" rx="2" {...F} opacity="0.5" />
        </>
      );
      break;
    default:
      body = (
        <>
          <rect x="10" y="8" width="100" height="32" rx="3" strokeDasharray="4 3" {...S} />
          <text x="60" y="28" textAnchor="middle" fontSize="7" fill="#8b8e89">
            {kind}
          </text>
        </>
      );
  }
  return (
    <svg className="wprev" viewBox="0 0 120 48" role="img" aria-label={kind}>
      {body}
    </svg>
  );
}
