import { useEffect, useRef, useState } from 'react';
import { Plus, X } from 'lucide-react';
import type { ColorRef } from '../../types';
import { colorRefKey } from '../../types';
import { THEMES, getTheme } from '../../themes';
import { activeCanvasOf, useEditor } from '../store';
import { ColorField, ConfirmDialog, Modal } from '../controls';
import { shareCanvasToChat } from '../ai/share';

export default function CanvasTabs() {
  const s = useEditor();
  const canvas = activeCanvasOf(s.project);
  const [settingsId, setSettingsId] = useState<string | null>(null);
  const [menu, setMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  const [pendingDelete, setPendingDelete] = useState<{ id: string; name: string } | null>(null);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const renameInput = useRef<HTMLInputElement>(null);

  // 进入改名时全选旧名，双击即改
  useEffect(() => {
    if (renamingId) renameInput.current?.select();
  }, [renamingId]);

  return (
    <div className="ed-canvas-tabs">
      <div className="ed-tab-strip">
        {s.project.canvases.map((item) => (
          <div
            key={item.id}
            className={`ed-tab${item.id === canvas.id ? ' is-active' : ''}`}
            title={`${item.name} · ${item.cols} × ${item.rows} · ${item.fontSize}px`}
            onClick={() => s.setActiveCanvas(item.id)}
            onDoubleClick={() => setRenamingId(item.id)}
            onContextMenu={(e) => {
              e.preventDefault();
              s.setActiveCanvas(item.id);
              setMenu({ id: item.id, x: e.clientX, y: e.clientY });
            }}
          >
            {renamingId === item.id ? (
              <input
                className="ed-tab-rename"
                ref={renameInput}
                autoFocus
                defaultValue={item.name}
                title="回车确认，Esc 取消"
                onClick={(e) => e.stopPropagation()}
                onDoubleClick={(e) => e.stopPropagation()}
                onBlur={(e) => {
                  const name = e.target.value.trim();
                  if (name && name !== item.name) s.renameCanvas(item.id, name);
                  setRenamingId(null);
                }}
                onKeyDown={(e) => {
                  e.stopPropagation();
                  if (e.key === 'Enter') e.currentTarget.blur();
                  if (e.key === 'Escape') {
                    e.currentTarget.value = item.name;
                    e.currentTarget.blur();
                  }
                }}
              />
            ) : (
              <span className="ed-tab-name">{item.name}</span>
            )}
            <span className="ed-tab-size">{item.cols}×{item.rows}</span>
            {s.project.canvases.length > 1 ? (
              <button
                type="button"
                className="ed-tab-close"
                title="删除画布"
                aria-label="删除画布"
                onClick={(e) => {
                  e.stopPropagation();
                  setPendingDelete({ id: item.id, name: item.name });
                }}
                onDoubleClick={(e) => e.stopPropagation()}
              >
                <X size={11} />
              </button>
            ) : null}
          </div>
        ))}
        <button type="button" className="ed-tab-add" title="新建画布" aria-label="新建画布" onClick={() => s.addCanvas()}>
          <Plus size={13} />
        </button>
      </div>

      {menu ? (
        <>
          <div className="ed-menu-catcher" onPointerDown={() => setMenu(null)} onContextMenu={(e) => { e.preventDefault(); setMenu(null); }} />
          <div className="ed-canvas-menu" style={{ left: menu.x, top: menu.y }}>
            <button
              type="button"
              title="把画布信息插入 AI 输入框"
              onClick={() => {
                shareCanvasToChat(menu.id);
                setMenu(null);
              }}
            >
              添加到会话
            </button>
            <button type="button" onClick={() => { setSettingsId(menu.id); setMenu(null); }}>
              画布设置
            </button>
            <button
              type="button"
              disabled={s.project.canvases.length <= 1}
              onClick={() => {
                const target = s.project.canvases.find((item) => item.id === menu.id);
                setMenu(null);
                if (target) setPendingDelete({ id: target.id, name: target.name });
              }}
            >
              删除画布
            </button>
          </div>
        </>
      ) : null}

      {settingsId ? <CanvasSettingsDialog canvasId={settingsId} onClose={() => setSettingsId(null)} /> : null}

      {pendingDelete ? (
        <ConfirmDialog
          title="删除画布"
          message={`「${pendingDelete.name}」及画布上的所有图层都会删除`}
          confirmLabel="删除"
          onConfirm={() => {
            s.deleteCanvas(pendingDelete.id);
            setPendingDelete(null);
          }}
          onClose={() => setPendingDelete(null)}
        />
      ) : null}
    </div>
  );
}

function CanvasSettingsDialog({ canvasId, onClose }: { canvasId: string; onClose: () => void }) {
  const s = useEditor();
  const canvas = s.project.canvases.find((item) => item.id === canvasId);
  const [name, setName] = useState(canvas?.name ?? '');
  const [cols, setCols] = useState(canvas?.cols ?? 120);
  const [rows, setRows] = useState(canvas?.rows ?? 30);
  const [fontSize, setFontSize] = useState(canvas?.fontSize ?? 16);
  const [themeId, setThemeId] = useState(canvas?.theme ?? 'xterm');
  const [defaultFg, setDefaultFg] = useState<ColorRef | undefined>(canvas?.defaultFg);
  const [confirmDelete, setConfirmDelete] = useState(false);
  if (!canvas) return null;
  const pendingTheme = getTheme(themeId);

  const sameDefaultFg = (a?: ColorRef, b?: ColorRef) => {
    if (!a || !b) return a === b;
    return colorRefKey(a) === colorRefKey(b) && a.presetId === b.presetId;
  };

  const apply = () => {
    if (name.trim() && name !== canvas.name) s.renameCanvas(canvas.id, name.trim());
    if (themeId !== canvas.theme) s.setCanvasTheme(canvas.id, themeId);
    if (!sameDefaultFg(defaultFg, canvas.defaultFg)) s.setCanvasDefaultFg(canvas.id, defaultFg);
    if (cols !== canvas.cols || rows !== canvas.rows) s.setCanvasSize(canvas.id, cols, rows);
    if (fontSize !== canvas.fontSize) s.setCanvasFontSize(canvas.id, fontSize);
    onClose();
  };

  return (
    <>
      <Modal
        title="画布设置"
        className="ed-modal-sm"
        onClose={onClose}
        footer={
          <>
            <button
              type="button"
              className="ed-btn ed-btn-danger"
              disabled={s.project.canvases.length <= 1}
              onClick={() => setConfirmDelete(true)}
            >
              删除画布
            </button>
            <span className="ed-spacer" />
            <button type="button" className="ed-btn" onClick={onClose}>
              取消
            </button>
            <button type="button" className="ed-btn ed-btn-primary" onClick={apply}>
              应用
            </button>
          </>
        }
      >
        <label className="ed-field ed-field-wide">
          <span>名称</span>
          <input
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (e.key === 'Enter') (e.target as HTMLInputElement).blur();
            }}
          />
        </label>
        <label className="ed-field ed-field-wide">
          <span>主题</span>
          <select value={themeId} onChange={(e) => setThemeId(e.target.value)}>
            {THEMES.map((theme) => (
              <option key={theme.id} value={theme.id}>{theme.name}</option>
            ))}
          </select>
        </label>
        <ColorField
          label="默认前景"
          value={defaultFg}
          fallback={pendingTheme.fg}
          theme={pendingTheme}
          onChange={setDefaultFg}
        />
        <div className="ed-field-row">
          <label className="ed-field">
            <span>列</span>
            <input
              type="number"
              min={20}
              max={200}
              value={cols}
              onChange={(e) => setCols(Number(e.target.valueAsNumber) || cols)}
            />
          </label>
          <label className="ed-field">
            <span>行</span>
            <input
              type="number"
              min={10}
              max={80}
              value={rows}
              onChange={(e) => setRows(Number(e.target.valueAsNumber) || rows)}
            />
          </label>
          <label className="ed-field">
            <span>字号</span>
            <select
              value={fontSize}
              onChange={(e) => setFontSize(Number(e.target.value))}
            >
              {Array.from({ length: 11 }, (_, i) => 12 + i).map((size) => (
                <option key={size} value={size}>{size}px</option>
              ))}
            </select>
          </label>
        </div>
      </Modal>

      {confirmDelete ? (
        <ConfirmDialog
          title="删除画布"
          message={`「${canvas.name}」及画布上的所有图层都会删除`}
          confirmLabel="删除"
          onConfirm={() => {
            s.deleteCanvas(canvas.id);
            onClose();
          }}
          onClose={() => setConfirmDelete(false)}
        />
      ) : null}
    </>
  );
}
