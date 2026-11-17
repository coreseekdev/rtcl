// shell/ToolIcon.tsx —— 折叠后的 64×64 工具图标瓦片（CDE 传统）
import type { ReactNode } from 'react';

export function ToolIcon({
  icon,
  label,
  title,
  onClick,
}: {
  icon: ReactNode;
  label: string;
  title: string;
  onClick: () => void;
}) {
  return (
    <button className="tool-icon panel" title={title} onClick={onClick}>
      {icon}
      <span>{label}</span>
    </button>
  );
}
