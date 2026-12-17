import { useState } from 'react';
import type { LineKind, ShapeKind } from '../../types';
import { LINE_KINDS, LINE_TOOL_LABEL } from '../../core/line';
import { SHAPE_KIND_LABEL } from '../../core/shape';
import { useEditor } from '../store';
import { lineIcon, shapeIcon, toolDisplay, TOOLS } from '../toolMeta';
import { ToolKindMenu, type ToolKindItem } from '../overlays/ToolKindMenu';

type MenuState = { anchor: DOMRect; tool: 'shape' | 'line' } | null;

const SHAPE_KINDS: ShapeKind[] = ['rect', 'ellipse', 'triangle'];

const SHAPE_ITEMS: ToolKindItem<ShapeKind>[] = SHAPE_KINDS.map((kind) => ({
  value: kind,
  label: SHAPE_KIND_LABEL[kind],
  icon: shapeIcon(kind),
}));

const LINE_ITEMS: ToolKindItem<LineKind>[] = LINE_KINDS.map((kind) => ({
  value: kind,
  label: LINE_TOOL_LABEL[kind],
  icon: lineIcon(kind),
}));

// 顶栏工具条：左键切工具；图形 / 线的种类只在右键菜单里换，其余参数在第二栏
export default function Toolbar() {
  const s = useEditor();
  const [menu, setMenu] = useState<MenuState>(null);

  const pickShape = (kind: ShapeKind) => {
    s.setShapeKind(kind);
    s.setTool('shape');
    setMenu(null);
  };

  const pickLine = (kind: LineKind) => {
    s.setLineKind(kind);
    s.setTool('line');
    setMenu(null);
  };

  return (
    <div className="ed-toolbar">
      <div className="ed-toolbar-tools" role="toolbar" aria-label="工具">
        {TOOLS.map((tool) => {
          const Icon = tool.id === 'shape'
            ? shapeIcon(s.shapeKind)
            : tool.id === 'line'
              ? lineIcon(s.lineKind)
              : tool.icon;
          const label = `${toolDisplay(tool.id, s.shapeKind, s.lineKind)} (${tool.key})`;
          return (
            <button
              key={tool.id}
              type="button"
              className={`ed-tool${s.tool === tool.id ? ' is-active' : ''}`}
              title={label}
              aria-label={label}
              onClick={() => s.setTool(tool.id)}
              onContextMenu={(event) => {
                event.preventDefault();
                if (tool.id === 'shape' || tool.id === 'line') {
                  setMenu({ anchor: event.currentTarget.getBoundingClientRect(), tool: tool.id });
                }
              }}
            >
              <Icon size={17} strokeWidth={1.6} />
            </button>
          );
        })}
      </div>
      {menu?.tool === 'shape' ? (
        <ToolKindMenu
          anchor={menu.anchor}
          current={s.shapeKind}
          items={SHAPE_ITEMS}
          title="图形种类"
          onPick={pickShape}
          onClose={() => setMenu(null)}
        />
      ) : null}
      {menu?.tool === 'line' ? (
        <ToolKindMenu
          anchor={menu.anchor}
          current={s.lineKind}
          items={LINE_ITEMS}
          title="线条种类"
          onPick={pickLine}
          onClose={() => setMenu(null)}
        />
      ) : null}
    </div>
  );
}
