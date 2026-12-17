import type {
  AttrStyle,
  CellStyle,
  ColorRef,
  ColorSlot,
  Layer,
  PresetLibrary,
  ProjectDoc,
} from '../../types';
import {
  colorRefKey,
  plainColorRef,
  styleKey,
  withColorRefId,
  withoutStyleRef,
} from '../../types';
import type { EditorState } from './types';
import { clipboard } from './runtime';

// 预设是项目里的真实引用：改条目后把新值同步写进项目、界面偏好与进程内剪贴板，
// 渲染与导出仍然只看具体值，不需要在绘制路径上解析引用
type PresetPrefs = Pick<
  EditorState,
  'brush' | 'fillBrush' | 'frameBrush' | 'fillPen' | 'shadePen' | 'textPreset'
>;

const COLOR_SLOTS = ['fg', 'bg', 'underlineColor'] as const;

const syncColorSlot = (slot: ColorSlot | undefined, id: string, ref: ColorRef): ColorSlot | undefined => {
  if (!slot || typeof slot !== 'object' || slot.presetId !== id) return slot;
  const next = withColorRefId(ref, id);
  if (slot.presetId === next.presetId && colorRefKey(slot) === colorRefKey(next)) return slot;
  return next;
};

const syncStyleColors = <T extends CellStyle | AttrStyle>(
  style: T,
  id: string,
  ref: ColorRef,
): T => {
  let next: T | null = null;
  for (const field of COLOR_SLOTS) {
    const slot = style[field];
    const updated = syncColorSlot(slot, id, ref);
    if (updated !== slot) {
      if (!next) next = { ...style };
      next[field] = updated as ColorSlot | undefined;
    }
  }
  return next ?? style;
};

// 套用整份样式预设：替换属性槽，字符与预设引用保留
const applyStylePreset = <T extends CellStyle | AttrStyle>(
  current: T,
  style: AttrStyle,
  id: string,
): T => {
  const next = { ...style, presetId: id } as CellStyle;
  const ch = (current as CellStyle).ch;
  if (ch !== undefined) next.ch = ch;
  return next as T;
};

const syncLayerColor = (layer: Layer, id: string, ref: ColorRef): boolean => {
  let changed = false;
  if (layer.type === 'raster') {
    for (const key of Object.keys(layer.cells)) {
      const cell = layer.cells[key];
      const next = syncStyleColors(cell, id, ref);
      if (next !== cell) {
        layer.cells[key] = next;
        changed = true;
      }
    }
    return changed;
  }
  if (layer.type === 'text') {
    const style = syncStyleColors(layer.style, id, ref);
    if (style !== layer.style) {
      layer.style = style;
      changed = true;
    }
    const art = layer.art;
    if (art) {
      let nextArt = art;
      const fill = syncColorSlot(art.fill, id, ref) as ColorRef | undefined;
      if (fill !== art.fill) {
        nextArt = { ...nextArt, fill };
        changed = true;
      }
      const shadow = syncColorSlot(art.shadowColor, id, ref);
      if (shadow !== art.shadowColor) {
        nextArt = { ...nextArt, shadowColor: shadow };
        changed = true;
      }
      if (nextArt !== art) layer.art = nextArt;
    }
    return changed;
  }
  if (layer.type === 'shape') {
    if (layer.frame) {
      const frame = syncStyleColors(layer.frame, id, ref);
      if (frame !== layer.frame) {
        layer.frame = frame;
        changed = true;
      }
    }
    if (layer.fill) {
      const fill = syncStyleColors(layer.fill, id, ref);
      if (fill !== layer.fill) {
        layer.fill = fill;
        changed = true;
      }
    }
    return changed;
  }
  if (layer.type === 'line') {
    const style = syncStyleColors(layer.style, id, ref);
    if (style !== layer.style) {
      layer.style = style;
      changed = true;
    }
    return changed;
  }
  if (layer.type === 'group') {
    for (const child of layer.children) {
      if (syncLayerColor(child, id, ref)) changed = true;
    }
  }
  return changed;
};

const syncLayerStyle = (layer: Layer, id: string, style: AttrStyle): boolean => {
  let changed = false;
  if (layer.type === 'raster') {
    for (const key of Object.keys(layer.cells)) {
      const cell = layer.cells[key];
      if (cell.presetId !== id) continue;
      layer.cells[key] = applyStylePreset(cell, style, id);
      changed = true;
    }
    return changed;
  }
  if (layer.type === 'text') {
    if (layer.style.presetId === id) {
      layer.style = applyStylePreset(layer.style, style, id);
      changed = true;
    }
    return changed;
  }
  if (layer.type === 'shape') {
    if (layer.frame?.presetId === id) {
      layer.frame = applyStylePreset(layer.frame, style, id);
      changed = true;
    }
    if (layer.fill?.presetId === id) {
      layer.fill = applyStylePreset(layer.fill, style, id);
      changed = true;
    }
    return changed;
  }
  if (layer.type === 'line') {
    if (layer.style.presetId === id) {
      layer.style = applyStylePreset(layer.style, style, id);
      changed = true;
    }
    return changed;
  }
  if (layer.type === 'group') {
    for (const child of layer.children) {
      if (syncLayerStyle(child, id, style)) changed = true;
    }
  }
  return changed;
};

const syncProjectColor = (project: ProjectDoc, id: string, ref: ColorRef): boolean => {
  let changed = false;
  for (const canvas of project.canvases) {
    const fg = syncColorSlot(canvas.defaultFg, id, ref) as ColorRef | undefined;
    if (fg !== canvas.defaultFg) {
      canvas.defaultFg = fg;
      changed = true;
    }
    for (const layer of canvas.layers) {
      if (syncLayerColor(layer, id, ref)) changed = true;
    }
  }
  for (const def of project.components) {
    if (syncLayerColor(def.group, id, ref)) changed = true;
  }
  return changed;
};

const syncProjectStyle = (project: ProjectDoc, id: string, style: AttrStyle): boolean => {
  let changed = false;
  for (const canvas of project.canvases) {
    for (const layer of canvas.layers) {
      if (syncLayerStyle(layer, id, style)) changed = true;
    }
  }
  for (const def of project.components) {
    if (syncLayerStyle(def.group, id, style)) changed = true;
  }
  return changed;
};

const syncPrefsColor = (prefs: PresetPrefs, id: string, ref: ColorRef): Partial<PresetPrefs> => {
  const patch: Partial<PresetPrefs> = {};
  const brush = syncStyleColors(prefs.brush, id, ref);
  if (brush !== prefs.brush) patch.brush = brush;
  const fillBrush = syncStyleColors(prefs.fillBrush, id, ref);
  if (fillBrush !== prefs.fillBrush) patch.fillBrush = fillBrush;
  const frameBrush = syncStyleColors(prefs.frameBrush, id, ref);
  if (frameBrush !== prefs.frameBrush) patch.frameBrush = frameBrush;

  const fillColor = syncColorSlot(prefs.fillPen.color, id, ref) as ColorRef | undefined;
  if (fillColor !== prefs.fillPen.color) patch.fillPen = { ...prefs.fillPen, color: fillColor };
  const shadeColor = syncColorSlot(prefs.shadePen.color, id, ref) as ColorRef | undefined;
  if (shadeColor !== prefs.shadePen.color) patch.shadePen = { ...prefs.shadePen, color: shadeColor };
  const textFill = syncColorSlot(prefs.textPreset.fill, id, ref) as ColorRef | undefined;
  if (textFill !== prefs.textPreset.fill) patch.textPreset = { ...prefs.textPreset, fill: textFill };
  return patch;
};

const syncPrefsStyle = (prefs: PresetPrefs, id: string, style: AttrStyle): Partial<PresetPrefs> => {
  const patch: Partial<PresetPrefs> = {};
  if (prefs.brush.presetId === id) patch.brush = applyStylePreset(prefs.brush, style, id);
  if (prefs.fillBrush.presetId === id) patch.fillBrush = applyStylePreset(prefs.fillBrush, style, id);
  if (prefs.frameBrush.presetId === id) patch.frameBrush = applyStylePreset(prefs.frameBrush, style, id);
  return patch;
};

const syncClipboardColor = (id: string, ref: ColorRef): boolean => {
  let changed = false;
  for (const layer of clipboard.layers) {
    if (syncLayerColor(layer, id, ref)) changed = true;
  }
  const region = clipboard.region;
  if (region) {
    for (const key of Object.keys(region.cells)) {
      const cell = region.cells[key];
      const next = syncStyleColors(cell, id, ref);
      if (next !== cell) {
        region.cells[key] = next;
        changed = true;
      }
    }
  }
  return changed;
};

const syncClipboardStyle = (id: string, style: AttrStyle): boolean => {
  let changed = false;
  for (const layer of clipboard.layers) {
    if (syncLayerStyle(layer, id, style)) changed = true;
  }
  const region = clipboard.region;
  if (region) {
    for (const key of Object.keys(region.cells)) {
      const cell = region.cells[key];
      if (cell.presetId !== id) continue;
      region.cells[key] = applyStylePreset(cell, style, id);
      changed = true;
    }
  }
  return changed;
};

// 颜色条目改值后调用；返回需要合入 store 的偏好补丁
export const syncPresetColor = (
  state: EditorState,
  id: string,
  ref: ColorRef,
): Partial<EditorState> | null => {
  const projectChanged = syncProjectColor(state.project, id, ref);
  const prefsPatch = syncPrefsColor(state, id, ref);
  const clipboardChanged = syncClipboardColor(id, ref);
  if (!projectChanged && !clipboardChanged && !Object.keys(prefsPatch).length) return null;
  return prefsPatch;
};

// 样式条目改值后调用；返回需要合入 store 的偏好补丁
export const syncPresetStyle = (
  state: EditorState,
  id: string,
  style: AttrStyle,
): Partial<EditorState> | null => {
  const projectChanged = syncProjectStyle(state.project, id, style);
  const prefsPatch = syncPrefsStyle(state, id, style);
  const clipboardChanged = syncClipboardStyle(id, style);
  if (!projectChanged && !clipboardChanged && !Object.keys(prefsPatch).length) return null;
  return prefsPatch;
};

const findColor = (library: PresetLibrary, id: string) =>
  library.colors.find((item) => item.id === id);

const findStyle = (library: PresetLibrary, id: string) =>
  library.styles.find((item) => item.id === id);

const canonicalColorSlot = (
  slot: ColorSlot | undefined,
  library: PresetLibrary,
  rebind = true,
): ColorSlot | undefined => {
  if (!slot || typeof slot !== 'object') return slot;
  const id = slot.presetId;
  if (!id) return slot;
  const item = findColor(library, id);
  const next = item && (rebind || colorRefKey(item.ref) === colorRefKey(slot))
    ? withColorRefId(item.ref, id)
    : plainColorRef(slot);
  if (slot.presetId === next.presetId && colorRefKey(slot) === colorRefKey(next)) return slot;
  return next;
};

const canonicalStyle = <T extends CellStyle | AttrStyle>(
  style: T,
  library: PresetLibrary,
  rebind = true,
): T => {
  let next: T = style;
  const id = style.presetId;
  if (id) {
    const item = findStyle(library, id);
    next = item && (rebind || styleKey(item.style) === styleKey(style))
      ? applyStylePreset(style, item.style, id)
      : withoutStyleRef(style);
  }
  let colors: T | null = null;
  for (const field of COLOR_SLOTS) {
    const slot = next[field];
    const updated = canonicalColorSlot(slot, library, rebind);
    if (updated !== slot) {
      if (!colors) colors = { ...next };
      colors[field] = updated as ColorSlot | undefined;
    }
  }
  return colors ?? next;
};

const canonicalLayer = (layer: Layer, library: PresetLibrary, rebind = true) => {
  if (layer.type === 'raster') {
    for (const key of Object.keys(layer.cells)) {
      const cell = layer.cells[key];
      const next = canonicalStyle(cell, library, rebind);
      if (next !== cell) layer.cells[key] = next;
    }
    return;
  }
  if (layer.type === 'text') {
    layer.style = canonicalStyle(layer.style, library, rebind);
    if (layer.art) {
      const art = layer.art;
      let nextArt = art;
      if (art.fill) {
        const fill = canonicalColorSlot(art.fill, library, rebind) as ColorRef | undefined;
        if (fill !== art.fill) nextArt = { ...nextArt, fill };
      }
      if (art.shadowColor) {
        const shadow = canonicalColorSlot(art.shadowColor, library, rebind);
        if (shadow !== art.shadowColor) nextArt = { ...nextArt, shadowColor: shadow };
      }
      if (nextArt !== art) layer.art = nextArt;
    }
    return;
  }
  if (layer.type === 'shape') {
    if (layer.frame) layer.frame = canonicalStyle(layer.frame, library, rebind);
    if (layer.fill) layer.fill = canonicalStyle(layer.fill, library, rebind);
    return;
  }
  if (layer.type === 'line') {
    layer.style = canonicalStyle(layer.style, library, rebind);
    return;
  }
  if (layer.type === 'group') {
    for (const child of layer.children) canonicalLayer(child, library, rebind);
  }
};

const canonicalizeClipboard = (project: ProjectDoc, rebind: boolean): void => {
  const library = project.presets;
  for (const layer of clipboard.layers) canonicalLayer(layer, library, rebind);
  if (clipboard.region) {
    for (const key of Object.keys(clipboard.region.cells)) {
      const cell = clipboard.region.cells[key];
      clipboard.region.cells[key] = canonicalStyle(cell, library, rebind);
    }
  }
};

// 跨项目粘贴只接受值仍然一致的引用；同 ID 不同值必须断开，避免后续编辑污染旧数据
export const validateClipboardPresets = (project: ProjectDoc): void => {
  canonicalizeClipboard(project, false);
};

// 撤销、重做、导入或重置后，界面偏好与剪贴板不在项目快照里；
// 按当前项目预设重新对上值，项目里已经没有的引用直接剥掉，具体值保留
export const resyncEditorPresets = (
  project: ProjectDoc,
  prefs: PresetPrefs,
): Partial<EditorState> => {
  const library = project.presets;
  const patch: Partial<EditorState> = {};
  const brush = canonicalStyle(prefs.brush, library);
  if (brush !== prefs.brush) patch.brush = brush;
  const fillBrush = canonicalStyle(prefs.fillBrush, library);
  if (fillBrush !== prefs.fillBrush) patch.fillBrush = fillBrush;
  const frameBrush = canonicalStyle(prefs.frameBrush, library);
  if (frameBrush !== prefs.frameBrush) patch.frameBrush = frameBrush;

  const fillColor = canonicalColorSlot(prefs.fillPen.color, library) as ColorRef | undefined;
  if (fillColor !== prefs.fillPen.color) patch.fillPen = { ...prefs.fillPen, color: fillColor };
  const shadeColor = canonicalColorSlot(prefs.shadePen.color, library) as ColorRef | undefined;
  if (shadeColor !== prefs.shadePen.color) patch.shadePen = { ...prefs.shadePen, color: shadeColor };
  const textFill = canonicalColorSlot(prefs.textPreset.fill, library) as ColorRef | undefined;
  if (textFill !== prefs.textPreset.fill) patch.textPreset = { ...prefs.textPreset, fill: textFill };

  canonicalizeClipboard(project, true);
  return patch;
};
