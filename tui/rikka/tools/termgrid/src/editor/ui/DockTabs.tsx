import type { ReactNode } from 'react';

export function DockTabs({
  tabs,
  active,
  onChange,
  actions,
  children,
  className,
  onBlankPointerDown,
}: {
  tabs: Array<{ id: string; label: string }>;
  active: string;
  onChange: (id: string) => void;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
  onBlankPointerDown?: () => void;
}) {
  return (
    <section className={`ed-dock${className ? ` ${className}` : ''}`}>
      <header className="ed-dock-head">
        <div className="ed-dock-tabs">
          {tabs.map((tab) => (
            <button
              key={tab.id}
              type="button"
              className={tab.id === active ? 'is-active' : ''}
              onClick={() => onChange(tab.id)}
            >
              {tab.label}
            </button>
          ))}
        </div>
        {actions ? <div className="ed-section-actions">{actions}</div> : null}
      </header>
      <div
        className="ed-dock-body"
        onPointerDown={(event) => {
          if (event.target === event.currentTarget) onBlankPointerDown?.();
        }}
      >
        {children}
      </div>
    </section>
  );
}
