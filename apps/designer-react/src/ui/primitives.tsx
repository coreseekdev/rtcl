import * as React from 'react';
import { cn } from '@/ui/lib/utils';

export const Input = React.forwardRef<HTMLInputElement, React.InputHTMLAttributes<HTMLInputElement>>(
  ({ className, ...props }, ref) => (
    <input
      ref={ref}
      className={cn(
        'h-[22px] w-full rounded-[5px] border border-border-strong bg-white px-1.5 text-[11px] text-foreground outline-none focus:border-border-strong',
        className,
      )}
      {...props}
    />
  ),
);
Input.displayName = 'Input';

export const Textarea = React.forwardRef<HTMLTextAreaElement, React.TextareaHTMLAttributes<HTMLTextAreaElement>>(
  ({ className, ...props }, ref) => (
    <textarea
      ref={ref}
      className={cn(
        'w-full resize-y rounded-[5px] border border-border-strong bg-white px-1.5 py-1 font-mono text-[11px] text-foreground outline-none focus:border-border-strong',
        className,
      )}
      {...props}
    />
  ),
);
Textarea.displayName = 'Textarea';

export const Select = React.forwardRef<HTMLSelectElement, React.SelectHTMLAttributes<HTMLSelectElement>>(
  ({ className, ...props }, ref) => (
    <select
      ref={ref}
      className={cn(
        'h-[22px] w-full rounded-[5px] border border-border-strong bg-white px-1 text-[11px] text-foreground outline-none',
        className,
      )}
      {...props}
    />
  ),
);
Select.displayName = 'Select';

export const Checkbox = React.forwardRef<HTMLInputElement, React.InputHTMLAttributes<HTMLInputElement>>(
  ({ className, ...props }, ref) => (
    <input
      ref={ref}
      type="checkbox"
      className={cn('h-3.5 w-3.5 accent-primary', className)}
      {...props}
    />
  ),
);
Checkbox.displayName = 'Checkbox';

export const Slider = React.forwardRef<HTMLInputElement, React.InputHTMLAttributes<HTMLInputElement>>(
  ({ className, ...props }, ref) => (
    <input
      ref={ref}
      type="range"
      className={cn('h-1.5 flex-1 accent-primary', className)}
      {...props}
    />
  ),
);
Slider.displayName = 'Slider';

export const Separator = ({ className }: { className?: string }) => (
  <hr className={cn('border-0 border-t border-border', className)} />
);
