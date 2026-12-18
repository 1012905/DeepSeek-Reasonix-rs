import { activeCanvasOf, fontSizeOf, layerLabel, selectedLayersOf, useEditor } from '../store';
import { layerBounds } from '../../core/composite';
import { metricsFor, unionRect } from '../../core/geometry';
import { findLayer } from '../model/tree';
import { toolDisplay } from '../toolMeta';

const ZOOMS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4];

export default function StatusBar() {
  const s = useEditor();
  const canvas = activeCanvasOf(s.project);
  const metrics = metricsFor(fontSizeOf(s.project));
  const selected = selectedLayersOf(canvas, s.selectedIds);
  const bounds = unionRect(selected.map((layer) => layerBounds(layer, fontSizeOf(s.project))));
  const active = selected[selected.length - 1];

  const selectionText = (() => {
    if (selected.length === 1 && bounds && active) {
      return `${layerLabel(active)} · ${active.name} · ${bounds.w} × ${bounds.h} @ ${bounds.x},${bounds.y}`;
    }
    if (selected.length > 1 && bounds) {
      return `${selected.length} 个图层 · ${bounds.w} × ${bounds.h} @ ${bounds.x},${bounds.y}`;
    }
    if (s.region) return `选区 ${s.region.w} × ${s.region.h}`;
    return '未选中';
  })();

  return (
    <footer className="ed-status">
      <span className="ed-status-tool">{toolDisplay(s.tool, s.shapeKind, s.lineKind)}</span>
      <span className="ed-status-sep" />
      <span>{s.hover ? `列 ${s.hover.x} · 行 ${s.hover.y}` : '—'}</span>
      <span className="ed-status-sep" />
      <span className="ed-status-selection">{selectionText}</span>
      {s.groupPath.length ? (
        <>
          <span className="ed-status-sep" />
          <span className="ed-status-path" title="当前进入的组合">
            组：{s.groupPath.map((id) => findLayer(canvas.layers, id)?.name ?? '组').join(' › ')}
          </span>
        </>
      ) : null}
      <span className="ed-status-sep" />
      <span
        className={`ed-status-status${s.saveError || s.aiStorageError ? ' is-error' : ''}`}
        title={s.saveError ? undefined : (s.aiStorageError ?? undefined)}
      >
        {s.saveError
          ? '自动保存失败：无法写入本机存档，请先导出项目文件'
          : (s.aiStorageError ?? s.status)}
      </span>
      <span className="ed-status-spacer" />
      <span>{canvas.cols} × {canvas.rows} 格</span>
      <span className="ed-status-sep" />
      <span>cell {metrics.cellW} × {metrics.cellH}</span>
      <span className="ed-status-sep" />
      <label className="ed-status-zoom" title="缩放">
        <select value={s.zoom} onChange={(e) => s.setZoom(Number(e.target.value))}>
          {!ZOOMS.includes(s.zoom) ? (
            <option value={s.zoom}>{Math.round(s.zoom * 100)}%</option>
          ) : null}
          {ZOOMS.map((z) => (
            <option key={z} value={z}>
              {Math.round(z * 100)}%
            </option>
          ))}
        </select>
      </label>
      <span className="ed-status-sep" />
      <span>{metrics.fontSize}px</span>
    </footer>
  );
}
