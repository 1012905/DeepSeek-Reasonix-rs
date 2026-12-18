import type { ReactNode } from 'react';
import { ToolMenu } from '../ui';

interface PenTile {
  key: string;
  label: string;
  title: string;
  active: boolean;
  onPick: () => void;
  swatch: ReactNode;
}

// 笔头 / 字形磁贴浮层：填充与阴影共用，只管网格、选中态与开合
export function PenTilePanel({
  anchor,
  onClose,
  title,
  items,
  ignore,
}: {
  anchor: DOMRect;
  onClose: () => void;
  title: string;
  items: PenTile[];
  ignore?: (target: EventTarget | null) => boolean;
}) {
  return (
    <ToolMenu anchor={anchor} onClose={onClose} title={title} wide start ignore={ignore}>
      <div className="ed-pen-tile-grid" role="group" aria-label={title}>
        {items.map((item) => (
          <button
            key={item.key}
            type="button"
            className={`ed-pen-tile${item.active ? ' is-active' : ''}`}
            aria-pressed={item.active}
            title={item.title}
            onClick={item.onPick}
          >
            {item.swatch}
            <span>{item.label}</span>
          </button>
        ))}
      </div>
    </ToolMenu>
  );
}
