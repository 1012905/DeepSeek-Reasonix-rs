import { useCallback, useMemo, useRef, useState } from 'react';
import {
  Boxes, ChevronDown, ChevronRight, ChevronUp, Circle, Eye, EyeOff, Layers, Lock,
  Merge, Plus, Square, Trash2, Triangle, Type, Unlock,
} from 'lucide-react';
import type { Layer } from '../../types';
import { flattenTree, groupSelectionPlan, isLocked, mergeSelectionPlan, selectionFlags } from '../model/tree';
import { activeCanvasOf, useEditor } from '../store';
import { lineIcon } from '../toolMeta';
import { IconButton } from '../controls';
import LayerContextMenu, { type LayerMenuAnchor } from './LayerContextMenu';

const typeIcon = (layer: Layer) => {
  switch (layer.type) {
    case 'raster':
      return <Layers size={13} />;
    case 'text':
      return <Type size={13} />;
    case 'shape':
      return layer.kind === 'ellipse' ? <Circle size={13} /> : layer.kind === 'triangle' ? <Triangle size={13} /> : <Square size={13} />;
    case 'line': {
      const Icon = lineIcon(layer.kind);
      return <Icon size={13} />;
    }
    case 'group':
      return <Boxes size={13} />;
  }
};

export function LayerActions() {
  const s = useEditor();
  const active = s.activeLayerId;
  const canvas = activeCanvasOf(s.project);
  const activeLocked = active ? isLocked(canvas, active) : false;
  const hasSelection = s.selectedIds.length > 0;
  const groupPlan = groupSelectionPlan(canvas, s.selectedIds);
  const mergePlan = mergeSelectionPlan(canvas, s.selectedIds);
  return (
    <>
      <IconButton label="新建栅格图层" onClick={() => s.addRasterLayer()}>
        <Plus size={14} />
      </IconButton>
      <IconButton
        label={activeLocked ? '锁定的图层不能调整层级' : '上移一层'}
        disabled={!active || activeLocked}
        onClick={() => active && !activeLocked && s.moveLayerOrder(active, 1)}
      >
        <ChevronUp size={14} />
      </IconButton>
      <IconButton
        label={activeLocked ? '锁定的图层不能调整层级' : '下移一层'}
        disabled={!active || activeLocked}
        onClick={() => active && !activeLocked && s.moveLayerOrder(active, -1)}
      >
        <ChevronDown size={14} />
      </IconButton>
      <IconButton label={groupPlan.ok ? '组合选中图层' : groupPlan.reason} disabled={!groupPlan.ok} onClick={() => s.groupSelection()}>
        <Boxes size={14} />
      </IconButton>
      <IconButton label={mergePlan.ok ? '合并选中图层' : mergePlan.reason} disabled={!mergePlan.ok} onClick={() => s.mergeLayers()}>
        <Merge size={14} />
      </IconButton>
      <IconButton label="删除选中图层" disabled={!hasSelection} onClick={() => s.deleteSelected()}>
        <Trash2 size={14} />
      </IconButton>
    </>
  );
}

type DropPosition = 'above' | 'below' | 'inside';

export default function LayerList() {
  const s = useEditor();
  const layers = activeCanvasOf(s.project).layers;
  const expanded = useMemo(() => new Set(s.expandedGroupIds), [s.expandedGroupIds]);
  const rows = useMemo(() => flattenTree(layers, expanded), [layers, expanded, s.rev]);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ id: string; position: DropPosition } | null>(null);
  const [menu, setMenu] = useState<LayerMenuAnchor | null>(null);
  const anchorRef = useRef<string | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  const renameFromMenu = useCallback((id: string) => {
    setMenu(null);
    setEditingId(id);
  }, []);

  if (!layers.length) {
    return <p className="ed-empty-hint">还没有图层，用工具在画布上绘制，或点击上方 + 新建栅格图层</p>;
  }

  const selectRow = (layer: Layer, e: React.PointerEvent) => {
    anchorRef.current = anchorRef.current ?? layer.id;
    if (e.shiftKey && anchorRef.current) {
      const anchorIndex = rows.findIndex((row) => row.layer.id === anchorRef.current);
      const index = rows.findIndex((row) => row.layer.id === layer.id);
      if (anchorIndex >= 0 && index >= 0) {
        const start = Math.min(anchorIndex, index);
        const end = Math.max(anchorIndex, index);
        s.setSelection(rows.slice(start, end + 1).map((row) => row.layer.id), layer.id);
        return;
      }
    }
    if (e.ctrlKey || e.metaKey) {
      s.toggleSelection(layer.id);
      anchorRef.current = layer.id;
      return;
    }
    s.selectLayer(layer.id);
    anchorRef.current = layer.id;
  };

  const dropPositionAt = (e: React.DragEvent, layer: Layer): DropPosition => {
    const rect = e.currentTarget.getBoundingClientRect();
    const y = e.clientY - rect.top;
    if (layer.type === 'group') {
      if (y < rect.height * 0.3) return 'above';
      if (y > rect.height * 0.7) return 'below';
      return 'inside';
    }
    return y < rect.height / 2 ? 'above' : 'below';
  };

  return (
    <div className="ed-layer-list" onContextMenu={(e) => e.preventDefault()}>
      {rows.map(({ layer, depth }) => {
        const active = s.selectedIds.includes(layer.id);
        const primary = s.activeLayerId === layer.id;
        const hovered = s.hoverLayerId === layer.id;
        const dropping = drop?.id === layer.id;
        const isExpanded = layer.type === 'group' && expanded.has(layer.id);
        const flags = selectionFlags(activeCanvasOf(s.project), layer.id);
        const inheritedHidden = layer.visible && !flags.visible;
        const inheritedLock = !layer.locked && flags.locked;
        return (
          <div
            key={layer.id}
            className={[
              'ed-layer',
              active ? 'is-active' : '',
              primary ? 'is-primary' : '',
              hovered ? 'is-hover' : '',
              dropping && drop.position === 'above' ? 'is-drop-above' : '',
              dropping && drop.position === 'below' ? 'is-drop-below' : '',
              dropping && drop.position === 'inside' ? 'is-drop-inside' : '',
            ].filter(Boolean).join(' ')}
            style={{ paddingLeft: 5 + depth * 12 }}
            onPointerDown={(e) => {
              if (e.button !== 0) return;
              selectRow(layer, e);
            }}
            onContextMenu={(e) => {
              e.preventDefault();
              e.stopPropagation();
              if (!s.selectedIds.includes(layer.id)) {
                s.selectLayer(layer.id);
                anchorRef.current = layer.id;
              }
              setMenu({ x: e.clientX, y: e.clientY, layerId: layer.id });
            }}
            onPointerEnter={() => {
              if (!dragId) s.setHoverLayer(layer.id);
            }}
            onPointerLeave={() => {
              if (s.hoverLayerId === layer.id) s.setHoverLayer(null);
            }}
            onDoubleClick={() => setEditingId(layer.id)}
            draggable={editingId !== layer.id && !flags.locked}
            onDragStart={(e) => {
              if (editingId === layer.id || flags.locked) {
                e.preventDefault();
                return;
              }
              if (!s.selectedIds.includes(layer.id)) s.selectLayer(layer.id);
              setDragId(layer.id);
              e.dataTransfer.effectAllowed = 'move';
              e.dataTransfer.setData('text/plain', layer.id);
            }}
            onDragOver={(e) => {
              if (!dragId || dragId === layer.id) return;
              e.preventDefault();
              e.dataTransfer.dropEffect = 'move';
              setDrop({ id: layer.id, position: dropPositionAt(e, layer) });
            }}
            onDrop={(e) => {
              e.preventDefault();
              if (dragId && dragId !== layer.id) {
                const position = dropPositionAt(e, layer);
                s.reorderLayer(dragId, layer.id, position);
                if (position === 'inside' && layer.type === 'group') s.expandGroup(layer.id);
              }
              setDragId(null);
              setDrop(null);
            }}
            onDragEnd={() => {
              setDragId(null);
              setDrop(null);
            }}
          >
            {layer.type === 'group' ? (
              <button
                type="button"
                className="ed-layer-caret"
                title={isExpanded ? '收起' : '展开'}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={() => s.toggleGroupExpanded(layer.id)}
              >
                {isExpanded ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
              </button>
            ) : <span className="ed-layer-caret" />}
            <button
              type="button"
              className={`ed-layer-eye${inheritedHidden ? ' is-inherited' : ''}`}
              title={inheritedHidden ? '父组已隐藏' : layer.visible ? '隐藏' : '显示'}
              onPointerDown={(e) => e.stopPropagation()}
              onClick={() => s.toggleVisible(layer.id)}
            >
              {layer.visible ? <Eye size={13} /> : <EyeOff size={13} />}
            </button>
            <button
              type="button"
              className={`ed-layer-lock${layer.locked ? ' is-on' : ''}${inheritedLock ? ' is-inherited' : ''}`}
              title={inheritedLock ? '父组已锁定' : layer.locked ? '解锁' : '锁定'}
              onPointerDown={(e) => e.stopPropagation()}
              onClick={() => s.toggleLock(layer.id)}
            >
              {layer.locked ? <Lock size={12} /> : <Unlock size={12} />}
            </button>
            <span className="ed-layer-type">{typeIcon(layer)}</span>
            {editingId === layer.id ? (
              <input
                className="ed-layer-rename"
                autoFocus
                defaultValue={layer.name}
                onBlur={(e) => {
                  const name = e.target.value.trim();
                  if (name && name !== layer.name) s.renameLayer(layer.id, name);
                  setEditingId(null);
                }}
                onKeyDown={(e) => {
                  e.stopPropagation();
                  if (e.key === 'Enter') e.currentTarget.blur();
                  if (e.key === 'Escape') {
                    e.currentTarget.value = layer.name;
                    e.currentTarget.blur();
                  }
                }}
              />
            ) : (
              <>
                <span className={`ed-layer-name${layer.visible ? '' : ' is-hidden'}`}>{layer.name}</span>
                {layer.type === 'group' ? (
                  <span className="ed-layer-count">{layer.children.length}</span>
                ) : null}
              </>
            )}
          </div>
        );
      })}
      {menu ? (
        <LayerContextMenu
          key={`${menu.layerId}:${menu.x}:${menu.y}`}
          anchor={menu}
          onClose={closeMenu}
          onRename={renameFromMenu}
        />
      ) : null}
    </div>
  );
}
