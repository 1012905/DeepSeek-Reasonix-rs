import type { ReactNode } from 'react';
import type { SlotState } from '../../types';

// 样式行基础控件：一行一个属性槽，三态按钮加取值控件

export const StyleRow = ({ label, children, className }: { label: string; children: ReactNode; className?: string }) => (
  <div className={`ed-style-row${className ? ` ${className}` : ''}`}>
    <span className="ed-style-label">{label}</span>
    {children}
  </div>
);

// 颜色槽一行三个按钮：不设 / 默认 / 具体；多值时不点亮按钮
export const Tri = ({
  state,
  mixed = false,
  clearLabel = '关',
  valueLabel = '开',
  onChange,
}: {
  state: SlotState;
  mixed?: boolean;
  clearLabel?: string;
  valueLabel?: string;
  onChange: (state: SlotState) => void;
}) => (
  <>
    {mixed ? <span className="ed-mixed-tag">多</span> : null}
    <span className="ed-tri">
      {(['unset', 'clear', 'value'] as const).map((option) => (
        <button
          key={option}
          type="button"
          className={!mixed && state === option ? 'is-active' : ''}
          onClick={() => onChange(option)}
        >
          {option === 'unset' ? '不设' : option === 'clear' ? clearLabel : valueLabel}
        </button>
      ))}
    </span>
  </>
);
