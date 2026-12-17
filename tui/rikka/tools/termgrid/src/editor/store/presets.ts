import type {
  AttrStyle,
  ColorRef,
  ColorSlot,
  PresetColor,
  PresetEntry,
  PresetLibrary,
  PresetStyle,
} from '../../types';
import {
  PRESET_LIMIT,
  PRESET_NAME_LIMIT,
  colorRefKey,
  colorRefOf,
  isBlankStyle,
  plainColorRef,
  stripStyle,
  styleKey,
  withColorRefId,
  withStyleRef,
  withoutStyleRef,
} from '../../types';
import type { EditorState, PresetActions, PresetKind } from './types';
import type { Runtime } from './runtime';
import { uid } from './runtime';
import { syncPresetColor, syncPresetStyle } from './presetSync';

const sameColor = (item: PresetColor, ref: ColorRef) => colorRefKey(item.ref) === colorRefKey(ref);
const sameStyle = (item: PresetStyle, style: AttrStyle) => styleKey(item.style) === styleKey(style);

const makeColor = (ref: ColorRef, id: string): PresetColor => ({
  id,
  ref: plainColorRef(ref),
  pinned: false,
  locked: false,
});

const makeStyle = (style: AttrStyle, id: string): PresetStyle => ({
  id,
  style: stripStyle(style),
  pinned: false,
  locked: false,
});

interface AddConfig<T extends PresetEntry, P> {
  sameAs: (item: T, payload: P) => boolean;
  make: (payload: P, id: string) => T;
}

// 收录语义：新项占最前面的非固定格，固定项位置不变；满额淘汰最旧的未固定且未锁定项
const addPreset = <T extends PresetEntry, P>(
  items: readonly T[],
  payload: P,
  config: AddConfig<T, P>,
): { items: T[]; id: string } | null => {
  if (items.some((item) => config.sameAs(item, payload))) return null;

  let evictedId: string | null = null;
  if (items.length >= PRESET_LIMIT) {
    for (let index = items.length - 1; index >= 0; index -= 1) {
      const item = items[index];
      if (!item.pinned && !item.locked) {
        evictedId = item.id;
        break;
      }
    }
    if (!evictedId) return null;
  }

  const item = config.make(payload, uid());
  const pinned = new Map<number, T>();
  items.forEach((existing, index) => {
    if (existing.pinned) pinned.set(index, existing);
  });
  const queue: T[] = [
    item,
    ...items.filter((existing) => !existing.pinned && existing.id !== evictedId),
  ];
  const total = items.length + (evictedId ? 0 : 1);
  const next: T[] = [];
  let cursor = 0;
  for (let index = 0; index < total; index += 1) {
    next.push(pinned.get(index) ?? queue[cursor++]);
  }
  return { items: next, id: item.id };
};

const moveItems = <T extends PresetEntry>(items: readonly T[], from: string, to: string, after: boolean) => {
  const fromIndex = items.findIndex((item) => item.id === from);
  const targetIndex = items.findIndex((item) => item.id === to);
  if (fromIndex < 0 || targetIndex < 0 || fromIndex === targetIndex) return null;

  let insertAt = after ? targetIndex + 1 : targetIndex;
  if (fromIndex < insertAt) insertAt -= 1;
  const next = [...items];
  const [moved] = next.splice(fromIndex, 1);
  next.splice(insertAt, 0, moved);
  return next;
};

// 连续落笔或逐格改样式时只收录停下来的那一份；不同来源各记各的，互不覆盖
const styleRecordTimers = new Map<string, number>();
const styleRecordSources = new Map<string, () => AttrStyle | null>();

// 撤销 / 重做 / 回滚会把文档整体换掉，待收录的那一笔已经不在画面里：
// 留着定时器会补出一条没人要的预设，还会把重做栈清掉
export const cancelStyleRecords = () => {
  for (const timer of styleRecordTimers.values()) window.clearTimeout(timer);
  styleRecordTimers.clear();
  styleRecordSources.clear();
};

export const createPresetActions = (rt: Runtime): PresetActions => {
  const { get } = rt;

  const library = (): PresetLibrary => get().project.presets;

  const setLibrary = (next: PresetLibrary) => {
    get().project.presets = next;
  };

  const setColors = (colors: PresetColor[]) => setLibrary({ ...library(), colors });
  const setStyles = (styles: PresetStyle[]) => setLibrary({ ...library(), styles });

  const finish = (patch?: Partial<EditorState>) => {
    if (patch && Object.keys(patch).length) rt.set(patch);
    rt.mark();
    rt.scheduleCommit();
  };

  const editColorPreset = (id: string, ref: ColorRef) => {
    const current = library().colors.find((item) => item.id === id);
    if (!current) return;
    const plain = plainColorRef(ref);
    const key = colorRefKey(plain);
    if (colorRefKey(current.ref) === key) return;

    get().begin();
    let colors = library().colors.map((item) => (
      item.id === id ? { ...item, ref: plain } : item
    ));
    // 值必须唯一；改出与另一条相同的值就合并掉另一条，引用按悬空处理
    const duplicate = colors.find((item) => item.id !== id && colorRefKey(item.ref) === key);
    if (duplicate) colors = colors.filter((item) => item.id !== duplicate.id);
    setColors(colors);
    finish(syncPresetColor(get(), id, plain) ?? undefined);
  };

  const editStylePreset = (id: string, style: AttrStyle) => {
    const current = library().styles.find((item) => item.id === id);
    if (!current) return;
    const plain = stripStyle(style);
    const key = styleKey(plain);
    if (styleKey(current.style) === key) return;

    get().begin();
    let styles = library().styles.map((item) => (
      item.id === id ? { ...item, style: plain } : item
    ));
    const duplicate = styles.find((item) => item.id !== id && styleKey(item.style) === key);
    if (duplicate) styles = styles.filter((item) => item.id !== duplicate.id);
    setStyles(styles);
    finish(syncPresetStyle(get(), id, plain) ?? undefined);
  };

  const recordColorPreset = (ref: ColorRef) => {
    const added = addPreset(library().colors, plainColorRef(ref), {
      sameAs: sameColor,
      make: makeColor,
    });
    if (!added) return null;
    get().begin();
    setColors(added.items);
    finish();
    return added.id;
  };

  const recordStylePreset = (style: AttrStyle) => {
    const plain = stripStyle(style);
    if (isBlankStyle(plain)) return null;
    const added = addPreset(library().styles, plain, {
      sameAs: sameStyle,
      make: makeStyle,
    });
    if (!added) return null;
    get().begin();
    setStyles(added.items);
    finish();
    return added.id;
  };

  const recordStyleSoon = (key: string, read: () => AttrStyle | null) => {
    const projectId = get().project.id;
    const previous = styleRecordTimers.get(key);
    if (previous !== undefined) window.clearTimeout(previous);
    styleRecordSources.set(key, read);
    styleRecordTimers.set(key, window.setTimeout(() => {
      styleRecordTimers.delete(key);
      const source = styleRecordSources.get(key);
      styleRecordSources.delete(key);
      // 延迟期间换过项目就丢弃，回调闭包里的值已经不属于这份文档
      if (get().project.id !== projectId) return;
      const style = source?.();
      if (style) recordStylePreset(style);
    }, 250));
  };

  // 继续调色时原地改当前引用的预设；锁定、悬空或值已经对不上就松手，按自定义处理
  const commitColorSlot = (current: ColorSlot | undefined, next: ColorRef): ColorRef => {
    const id = colorRefOf(current);
    const plain = plainColorRef(next);
    if (!id || typeof current !== 'object') return plain;
    const item = library().colors.find((entry) => entry.id === id);
    if (!item || item.locked || colorRefKey(item.ref) !== colorRefKey(current)) return plain;
    editColorPreset(id, plain);
    return withColorRefId(plain, id);
  };

  // 继续改属性时原地改当前引用的样式预设；整份样式平铺，不保留二级颜色引用
  const commitStyleSlot = (current: AttrStyle, next: AttrStyle): AttrStyle => {
    const id = current.presetId;
    if (!id) return withoutStyleRef(next);
    const item = library().styles.find((entry) => entry.id === id);
    if (!item || item.locked || styleKey(item.style) !== styleKey(current)) {
      return withoutStyleRef(next);
    }
    const plain = stripStyle(next);
    editStylePreset(id, plain);
    return withStyleRef(plain, id);
  };

  const removePreset = (kind: PresetKind, id: string) => {
    const lib = library();
    const items = kind === 'colors' ? lib.colors : lib.styles;
    if (!items.some((item) => item.id === id)) return;
    get().begin();
    if (kind === 'colors') setColors(lib.colors.filter((item) => item.id !== id));
    else setStyles(lib.styles.filter((item) => item.id !== id));
    finish();
  };

  const togglePresetPin = (kind: PresetKind, id: string) => {
    const lib = library();
    const items = kind === 'colors' ? lib.colors : lib.styles;
    if (!items.some((item) => item.id === id)) return;
    get().begin();
    if (kind === 'colors') {
      setColors(lib.colors.map((item) => item.id === id ? { ...item, pinned: !item.pinned } : item));
    } else {
      setStyles(lib.styles.map((item) => item.id === id ? { ...item, pinned: !item.pinned } : item));
    }
    finish();
  };

  const togglePresetLock = (kind: PresetKind, id: string) => {
    const lib = library();
    const items = kind === 'colors' ? lib.colors : lib.styles;
    if (!items.some((item) => item.id === id)) return;
    get().begin();
    if (kind === 'colors') {
      setColors(lib.colors.map((item) => item.id === id ? { ...item, locked: !item.locked } : item));
    } else {
      setStyles(lib.styles.map((item) => item.id === id ? { ...item, locked: !item.locked } : item));
    }
    finish();
  };

  const movePreset = (kind: PresetKind, from: string, to: string, after: boolean) => {
    const lib = library();
    if (kind === 'colors') {
      const next = moveItems(lib.colors, from, to, after);
      if (!next) return;
      get().begin();
      setColors(next);
    } else {
      const next = moveItems(lib.styles, from, to, after);
      if (!next) return;
      get().begin();
      setStyles(next);
    }
    finish();
  };

  // 空名字回到自动摘要
  const renameStylePreset = (id: string, name: string) => {
    const lib = library();
    if (!lib.styles.some((item) => item.id === id)) return;
    const trimmed = name.trim().slice(0, PRESET_NAME_LIMIT);
    get().begin();
    setStyles(lib.styles.map((item) => {
      if (item.id !== id) return item;
      const copy = { ...item };
      if (trimmed) copy.name = trimmed;
      else delete copy.name;
      return copy;
    }));
    finish();
  };

  return {
    recordColorPreset,
    recordStylePreset,
    recordStyleSoon,
    commitColorSlot,
    commitStyleSlot,
    removePreset,
    togglePresetPin,
    togglePresetLock,
    movePreset,
    renameStylePreset,
  };
};
