import { useCallback, useEffect, useRef, useState } from 'react';
import type { ColorRef, ColorSlot, PresetColor } from '../../../types';
import { colorRefKey, plainColorRef, withColorRefId } from '../../../types';
import type { Theme } from '../../../themes';
import { refFromHex, resolveColor, resolveRef } from '../../../themes';
import { useActiveTheme, useEditor } from '../../store';
import { activeColorId } from '../../store/presetColors';
import { ToolMenu } from '../../ui';
import { hexToHsv, hsvToHex, normalizeHex, type Hsv } from '../../model/color';
import { CustomTab } from './CustomTab';
import { PresetSection } from './PresetSection';
import { Swatches } from './Swatches';
import { asRef, slotKey, tabForSlot, type PickerTab } from './slot';

export interface ColorPickerProps {
  open: boolean;
  anchor: HTMLElement | null;
  value?: ColorSlot;
  fallback: string;
  theme?: Theme;
  placement?: 'side' | 'below';
  onChange: (value: ColorSlot) => void;
  onClose: () => void;
}

const TABS: { id: PickerTab; label: string }[] = [
  { id: 'theme', label: '16色' },
  { id: 'palette', label: '256色' },
  { id: 'custom', label: '自定义' },
];

// 预设磁贴的右键菜单优先收 Esc，取色器不跟着关
const presetMenuOpen = () => !!document.querySelector('.ed-preset-menu');

// 通用取色浮层：壳负责开合与写回，三个分区各自只画界面
export default function ColorPicker({
  open,
  anchor,
  value,
  fallback,
  theme: themeProp,
  placement = 'side',
  onChange,
  onClose,
}: ColorPickerProps) {
  const activeTheme = useActiveTheme();
  const theme = themeProp ?? activeTheme;
  const items = useEditor((s) => s.project.presets.colors);

  const hexFocused = useRef(false);
  const latestRef = useRef<ColorRef>(refFromHex(fallback, theme));
  // 打开时匹配上的槽值与条目，抬手 / 失焦时用它决定写回哪一条
  const boundBase = useRef<ColorSlot | undefined>(undefined);
  const customDirty = useRef(false);
  const lastEmittedHex = useRef(fallback.toLowerCase());
  const lastEmittedSlot = useRef('unset');
  const lastEmittedId = useRef('');

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [hsv, setHsv] = useState<Hsv>(() => hexToHsv(fallback));
  const [hexDraft, setHexDraft] = useState(fallback.toUpperCase());
  const [tab, setTab] = useState<PickerTab>('custom');

  const currentHex = resolveColor(value, theme, fallback) ?? fallback;
  const currentSlot = slotKey(value);
  const currentId = asRef(value)?.presetId ?? '';
  const currentHexRef = useRef(currentHex);
  const currentSlotRef = useRef(currentSlot);
  const currentValueRef = useRef(value);
  currentHexRef.current = currentHex;
  currentSlotRef.current = currentSlot;
  currentValueRef.current = value;

  const resetSelection = (slot: ColorSlot | undefined) => {
    const active = activeColorId(slot, useEditor.getState().project.presets.colors);
    setSelectedId(active);
    boundBase.current = active && typeof slot === 'object' ? slot : undefined;
  };

  // 点锚点色块本身只做开合，不算外部点击；回调保持稳定，避免浮层监听被反复摘挂
  const ignoreAnchor = useCallback(
    (target: EventTarget | null) => !!anchor && target instanceof Node && anchor.contains(target),
    [anchor],
  );

  useEffect(() => {
    if (!open) return;
    const hex = currentHexRef.current;
    const slot = currentValueRef.current;
    const ref = asRef(slot);
    resetSelection(slot);
    latestRef.current = ref ? plainColorRef(ref) : refFromHex(hex, theme);
    customDirty.current = false;
    lastEmittedHex.current = hex.toLowerCase();
    lastEmittedSlot.current = currentSlotRef.current;
    lastEmittedId.current = currentId;
    setHsv(hexToHsv(hex));
    setHexDraft(hex.toUpperCase());
    setTab(tabForSlot(slot));
    hexFocused.current = false;
    // 只在开合时重置；打开期间由外部值与本地操作分别同步
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const nextHex = currentHex.toLowerCase();
    if (
      currentSlot === lastEmittedSlot.current
      && nextHex === lastEmittedHex.current
      && currentId === lastEmittedId.current
    ) return;
    lastEmittedSlot.current = currentSlot;
    lastEmittedHex.current = nextHex;
    lastEmittedId.current = currentId;
    const ref = asRef(currentValueRef.current);
    resetSelection(currentValueRef.current);
    latestRef.current = ref ? plainColorRef(ref) : refFromHex(nextHex, theme);
    customDirty.current = false;
    setHsv(hexToHsv(nextHex));
    if (!hexFocused.current) setHexDraft(nextHex.toUpperCase());
    setTab(tabForSlot(value));
  }, [currentSlot, currentHex, currentId, open, value, theme]);

  if (!open || !anchor) return null;

  const selected = selectedId && items.some((item) => item.id === selectedId) ? selectedId : null;

  // 拖动与输入框先只改当前颜色，抬手 / 失焦时再决定写回哪一条，避免中途的类型跳变污染预置
  const commitCustom = () => {
    if (!customDirty.current) return;
    customDirty.current = false;
    const ref = latestRef.current;
    const base = boundBase.current;
    const resolved = base
      ? useEditor.getState().commitColorSlot(base, ref)
      : plainColorRef(ref);
    if (resolved.presetId) {
      setSelectedId(resolved.presetId);
      boundBase.current = resolved;
      lastEmittedId.current = resolved.presetId;
    } else {
      setSelectedId(null);
      boundBase.current = undefined;
      lastEmittedId.current = '';
      useEditor.getState().recordColorPreset(ref);
    }
    onChange(resolved);
  };

  const applyHsv = (next: Hsv, commit = false) => {
    setHsv(next);
    const hex = hsvToHex(next);
    const nextRef = plainColorRef(refFromHex(hex, theme));
    latestRef.current = nextRef;
    customDirty.current = true;
    lastEmittedHex.current = hex.toLowerCase();
    lastEmittedSlot.current = colorRefKey(nextRef);
    lastEmittedId.current = '';
    setHexDraft(hex.toUpperCase());
    onChange(nextRef);
    if (commit) commitCustom();
  };

  const applyHex = (raw: string, options?: { commit?: boolean; syncDraft?: boolean }) => {
    const hex = normalizeHex(raw);
    if (!hex) return;
    const nextHsv = hexToHsv(hex);
    setHsv(nextHsv);
    if (options?.syncDraft !== false) setHexDraft(hex.toUpperCase());
    const nextRef = plainColorRef(refFromHex(hex, theme));
    latestRef.current = nextRef;
    customDirty.current = true;
    lastEmittedHex.current = hex.toLowerCase();
    lastEmittedSlot.current = colorRefKey(nextRef);
    lastEmittedId.current = '';
    onChange(nextRef);
    if (options?.commit) commitCustom();
  };

  const setRef = (next: ColorRef, options?: { record?: boolean; fromItem?: boolean }) => {
    const plain = plainColorRef(next);
    let resolved: ColorRef = options?.fromItem ? next : plain;
    if (!options?.fromItem) {
      const base = boundBase.current;
      if (base) {
        resolved = useEditor.getState().commitColorSlot(base, plain);
        if (!resolved.presetId) {
          boundBase.current = undefined;
          setSelectedId(null);
          if (options?.record !== false) useEditor.getState().recordColorPreset(plain);
        } else {
          boundBase.current = resolved;
        }
      } else if (options?.record !== false) {
        useEditor.getState().recordColorPreset(plain);
      }
    }
    const hex = resolveRef(resolved, theme);
    const nextHsv = hexToHsv(hex);
    setHsv(nextHsv);
    latestRef.current = plain;
    customDirty.current = false;
    lastEmittedHex.current = hex.toLowerCase();
    lastEmittedSlot.current = colorRefKey(resolved);
    lastEmittedId.current = resolved.presetId ?? '';
    setHexDraft(hex.toUpperCase());
    onChange(resolved);
  };

  const selectPreset = (item: PresetColor) => {
    const ref = withColorRefId(item.ref, item.id);
    setSelectedId(item.id);
    boundBase.current = ref;
    setTab(tabForSlot(item.ref));
    setRef(ref, { record: false, fromItem: true });
  };

  // 点「自定义」只断关系，颜色本身保留；双击则把当前颜色加进预设，选中仍是自定义
  const detachCustom = () => {
    const ref = asRef(currentValueRef.current);
    setSelectedId(null);
    boundBase.current = undefined;
    customDirty.current = false;
    lastEmittedId.current = '';
    if (ref) onChange(plainColorRef(ref));
  };

  const addCustom = () => {
    const ref = asRef(currentValueRef.current) ?? (customDirty.current ? latestRef.current : null);
    if (ref) useEditor.getState().recordColorPreset(ref);
  };

  return (
    <ToolMenu
      anchor={anchor}
      onClose={onClose}
      label="颜色选择器"
      className="ed-cp"
      placement={placement}
      start={placement === 'below'}
      gap={8}
      margin={10}
      followScroll
      keepOpenOn="[data-preset-overlay]"
      ignore={ignoreAnchor}
      escapeUnless={presetMenuOpen}
    >
      <div className="ed-cp-tabs" role="tablist" aria-label="取色分区">
        {TABS.map(({ id, label }) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            className={`ed-cp-tab${tab === id ? ' is-active' : ''}`}
            onClick={() => setTab(id)}
          >
            {label}
          </button>
        ))}
      </div>

      {tab === 'custom' ? (
        <CustomTab
          hsv={hsv}
          hex={currentHex}
          hexDraft={hexDraft}
          applyHsv={applyHsv}
          applyHex={applyHex}
          commit={commitCustom}
          setHexDraft={setHexDraft}
          setHexFocused={(focused) => { hexFocused.current = focused; }}
        />
      ) : null}

      {tab === 'theme' || tab === 'palette' ? (
        <Swatches
          mode={tab}
          theme={theme}
          value={value}
          hex={currentHex}
          onPick={(index) => setRef({ kind: 'palette', index })}
        />
      ) : null}

      <PresetSection
        items={items}
        theme={theme}
        selectedId={selected}
        onPick={selectPreset}
        onCustom={detachCustom}
        onAdd={addCustom}
      />
    </ToolMenu>
  );
}
