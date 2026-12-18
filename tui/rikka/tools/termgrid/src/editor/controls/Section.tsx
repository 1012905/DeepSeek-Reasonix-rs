import type { ReactNode } from 'react';
import { ChevronDown, ChevronRight } from 'lucide-react';
import { useEditor, type EditorPanel } from '../store';
import { PaneResizer } from './PaneResizer';

// 右栏与左栏共用的一段：标题、折叠、段高拖拽
export const Section = ({
  pane,
  title,
  actions,
  children,
  className,
  collapsible = true,
  open = true,
  onToggle,
  resizable = true,
}: {
  pane: EditorPanel;
  title: string;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
  collapsible?: boolean;
  open?: boolean;
  onToggle?: () => void;
  resizable?: boolean;
}) => {
  const storedHeight = useEditor((s) => s.sectionHeights[pane] ?? null);
  const setSectionHeight = useEditor((s) => s.setSectionHeight);
  const height = open && resizable ? storedHeight : null;

  return (
    <section
      className={`ed-section${open ? '' : ' is-collapsed'}${className ? ` ${className}` : ''}`}
      style={height !== null ? { height } : undefined}
    >
      <header className="ed-section-head">
        <span className="ed-section-title">{title}</span>
        <div className="ed-section-right">
          {actions ? <div className="ed-section-actions">{actions}</div> : null}
          {collapsible ? (
            <button
              type="button"
              className="ed-section-fold"
              title={open ? '收起' : '展开'}
              aria-label={open ? '收起' : '展开'}
              aria-expanded={open}
              onClick={onToggle}
            >
              {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
            </button>
          ) : null}
        </div>
      </header>
      <div className="ed-section-body">{children}</div>
      {open && resizable ? (
        <PaneResizer onResize={(next) => setSectionHeight(pane, next)} />
      ) : null}
    </section>
  );
};
