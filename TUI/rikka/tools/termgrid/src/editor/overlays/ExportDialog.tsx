import { Download } from 'lucide-react';
import { themeOf } from '../../themes';
import { pngFile } from '../../core/export';
import { saveFiles, type ExportFile } from '../../platform';
import { cellHeight, cellWidth } from '../../core/geometry';
import { activeCanvasOf, useEditor } from '../store';
import { Modal } from '../ui';

export default function ExportDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const s = useEditor();
  const prefs = s.exportPrefs;
  const { scale, transparent, scanlines, scope } = prefs;

  if (!open) return null;
  const canvas = activeCanvasOf(s.project);
  const targets = scope === 'current' ? [canvas] : s.project.canvases;

  const start = async () => {
    onClose();
    const files: ExportFile[] = [];
    for (const item of targets) {
      // 逐张让出事件循环，全部画布导出时不至于卡住界面
      const file = await pngFile(item, themeOf(item), item.fontSize, scale, transparent, scanlines);
      if (!file) {
        s.setStatus('PNG 编码失败');
        return;
      }
      files.push(file);
    }
    const ok = await saveFiles(files);
    s.setStatus(ok ? `已导出 ${files.length} 张 PNG · ${scale}x` : '导出失败，请重试');
  };

  return (
    <Modal
      title="导出 PNG"
      onClose={onClose}
      footer={
        <>
          <span className="ed-spacer" />
          <button type="button" className="ed-btn" onClick={onClose}>取消</button>
          <button type="button" className="ed-btn ed-btn-primary" onClick={start}>
            <Download size={14} /> 导出
          </button>
        </>
      }
    >
      <div className="ed-modal-label">范围</div>
      <div className="ed-seg ed-seg-wide">
        <button type="button" className={scope === 'current' ? 'is-active' : ''} onClick={() => s.setExportPrefs({ scope: 'current' })}>
          当前画布
        </button>
        <button type="button" className={scope === 'all' ? 'is-active' : ''} onClick={() => s.setExportPrefs({ scope: 'all' })}>
          全部画布（{s.project.canvases.length}）
        </button>
      </div>

      <div className="ed-modal-label">倍率</div>
      <div className="ed-seg ed-seg-wide">
        {[1, 2, 4].map((value) => (
          <button key={value} type="button" className={scale === value ? 'is-active' : ''} onClick={() => s.setExportPrefs({ scale: value })}>
            {value}x
          </button>
        ))}
      </div>

      <label className="ed-check">
        <input type="checkbox" checked={transparent} onChange={(e) => s.setExportPrefs({ transparent: e.target.checked })} />
        <span>透明背景</span>
      </label>
      <label className="ed-check">
        <input type="checkbox" checked={scanlines} onChange={(e) => s.setExportPrefs({ scanlines: e.target.checked })} />
        <span>叠加扫描线</span>
      </label>

      <div className="ed-export-size">
        {targets.map((item) => {
          const w = Math.round(item.cols * cellWidth(item.fontSize) * scale);
          const h = Math.round(item.rows * cellHeight(item.fontSize) * scale);
          return (
            <div key={item.id}>
              <span>{item.name}</span>
              <code>{w} × {h} px</code>
            </div>
          );
        })}
      </div>
    </Modal>
  );
}
