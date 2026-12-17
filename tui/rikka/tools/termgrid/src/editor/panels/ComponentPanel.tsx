import { useState } from 'react';
import { Box, Plus, Trash2 } from 'lucide-react';
import { fontSizeOf, useEditor } from '../store';
import { layerBounds } from '../../core/composite';
import { ConfirmDialog, IconButton, Modal } from '../controls';

export default function ComponentPanel() {
  const s = useEditor();
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState('');
  const [pendingDelete, setPendingDelete] = useState<{ id: string; name: string } | null>(null);
  const fontSize = fontSizeOf(s.project);

  const openCreate = () => {
    setName(`组件 ${s.project.components.length + 1}`);
    setCreating(true);
  };

  const create = () => {
    s.createComponentFromSelection(name);
    setCreating(false);
  };

  return (
    <>
      <div className="ed-comp-panel">
        <div className="ed-comp-list-wrap">
          {s.project.components.length ? (
            <div className="ed-comp-list">
              {s.project.components.map((def) => {
                const size = layerBounds(def.group, fontSize);
                return (
                  <div key={def.id} className="ed-comp-row">
                    <span className="ed-comp-icon"><Box size={13} /></span>
                    <span className="ed-comp-meta">
                      <span className="ed-comp-name" title={def.name}>{def.name}</span>
                      <span className="ed-comp-size">{size.w} × {size.h} · {def.group.children.length} 个成员</span>
                    </span>
                    <span className="ed-comp-actions">
                      <IconButton label="插入到画布" onClick={() => s.insertComponent(def.id)}><Plus size={13} /></IconButton>
                      <IconButton
                        label="删除组件"
                        onClick={() => setPendingDelete({ id: def.id, name: def.name })}
                      >
                        <Trash2 size={13} />
                      </IconButton>
                    </span>
                  </div>
                );
              })}
            </div>
          ) : (
            <p className="ed-comp-empty">选中图层或组，存为可复用的组合</p>
          )}
        </div>

        <button
          type="button"
          className="ed-btn ed-btn-mini ed-comp-create"
          disabled={!s.selectedIds.length}
          onClick={openCreate}
        >
          <Plus size={13} /> 存为组件
        </button>
      </div>

      {creating ? (
        <Modal
          title="新建组件"
          className="ed-modal-sm"
          onClose={() => setCreating(false)}
          footer={
            <>
              <span className="ed-spacer" />
              <button type="button" className="ed-btn" onClick={() => setCreating(false)}>取消</button>
              <button type="button" className="ed-btn ed-btn-primary" onClick={create}>创建</button>
            </>
          }
        >
          <label className="ed-field ed-field-wide">
            <span>名称</span>
            <input
              autoFocus
              value={name}
              onChange={(e) => setName(e.target.value)}
              onKeyDown={(e) => {
                e.stopPropagation();
                if (e.key === 'Enter') create();
              }}
            />
          </label>
        </Modal>
      ) : null}

      {pendingDelete ? (
        <ConfirmDialog
          title="删除组件"
          message={`「${pendingDelete.name}」将从组件库移除，已插入画布的副本不受影响`}
          confirmLabel="删除"
          onConfirm={() => {
            s.deleteComponent(pendingDelete.id);
            setPendingDelete(null);
          }}
          onClose={() => setPendingDelete(null)}
        />
      ) : null}
    </>
  );
}
