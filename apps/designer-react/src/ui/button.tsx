import * as React from 'react';
import { cn } from '@/ui/lib/utils';

type Variant = 'default' | 'primary' | 'outline' | 'ghost' | 'danger' | 'borderless';
type Size = 'sm' | 'md';

const variantClass: Record<Variant, string> = {
  default: 'bg-panel text-foreground border border-border-strong hover:bg-hover',
  primary: 'bg-primary text-primary-foreground border border-primary hover:opacity-90',
  outline: 'bg-transparent text-foreground border border-border-strong hover:bg-hover',
  ghost: 'bg-transparent text-foreground hover:bg-hover',
  danger: 'bg-transparent text-[#a3342d] border border-[#e3b7b3] hover:bg-[#fdf3f2]',
  borderless: 'bg-transparent text-[#2b6cb8] border border-transparent hover:bg-hover',
};

const sizeClass: Record<Size, string> = {
  sm: 'h-[22px] px-2 text-[10px] rounded-[10px]',
  md: 'h-[26px] px-3.5 text-[11px] rounded-[13px]',
};

export interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  size?: Size;
}

export const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(
  ({ className, variant = 'default', size = 'md', ...props }, ref) => (
    <button
      ref={ref}
      className={cn(
        'inline-flex items-center justify-center gap-1.5 font-medium whitespace-nowrap transition-colors disabled:opacity-40 disabled:pointer-events-none',
        variantClass[variant],
        sizeClass[size],
        className,
      )}
      {...props}
    />
  ),
);
Button.displayName = 'Button';
