import { useRef, useState } from 'react';
import type {
  AttrStyle,
  BlinkMode,
  BoxMode,
  ScriptMode,
  SlotState,
  StyleFieldKey,
  UnderlineStyle,
} from '../../../types';
import { flagState, modeState } from '../../../types';
import { useActiveTheme } from '../../store';
import { AttrFlyout } from './AttrFlyout';
import { AttrPreview } from './AttrPreview';

type FlagKey = 'bold' | 'dim' | 'italic' | 'inverse' | 'conceal' | 'strikethrough' | 'overline';
type ModeKey = 'underline' | 'box' | 'blink' | 'script';

export interface AttrSpec {
  id: string;
  label: string;
  state: SlotState;
  // 选区内该属性不一致；显示「多」，点击统一写入具体值
  mixed: boolean;
  // 卡片上常显的示例值，不随三态变化
  sample: boolean | string;
  // 当前“开”写入的值；不设 / 关时是回退值
  onValue: boolean | string;
  variants?: Array<{ value: string; label: string }>;
  variantLabel?: string;
  setState: (state: SlotState) => void;
  setVariant?: (value: string) => void;
}

const STATE_NAME: Record<SlotState, string> = { unset: '不设', clear: '关', value: '开' };
const NEXT_STATE: Record<SlotState, SlotState> = { unset: 'value', value: 'clear', clear: 'unset' };

const UNDERLINE_VARIANTS: Array<{ value: UnderlineStyle; label: string }> = [
  { value: 'single', label: '单线' },
  { value: 'double', label: '双线' },
  { value: 'curly', label: '波浪' },
  { value: 'dotted', label: '点线' },
  { value: 'dashed', label: '虚线' },
];
const BOX_VARIANTS: Array<{ value: BoxMode; label: string }> = [
  { value: 'framed', label: '方框' },
  { value: 'encircled', label: '圆框' },
];
const BLINK_VARIANTS: Array<{ value: BlinkMode; label: string }> = [
  { value: 'slow', label: '慢闪' },
  { value: 'rapid', label: '快闪' },
];
const SCRIPT_VARIANTS: Array<{ value: ScriptMode; label: string }> = [
  { value: 'super', label: '上标' },
  { value: 'sub', label: '下标' },
];

const buildSpecs = (
  value: AttrStyle,
  onChange: (patch: Partial<AttrStyle>) => void,
  mixed?: ReadonlySet<StyleFieldKey>,
): AttrSpec[] => {
  const flag = (id: FlagKey, label: string): AttrSpec => ({
    id,
    label,
    state: flagState(value[id]),
    mixed: mixed?.has(id) ?? false,
    sample: true,
    onValue: true,
    setState: (state) => onChange({
      [id]: state === 'unset' ? undefined : state === 'value',
    } as Partial<AttrStyle>),
  });

  const mode = <T extends string>(
    id: ModeKey,
    label: string,
    raw: T | undefined,
    fallback: T,
    variants: Array<{ value: T; label: string }>,
    variantLabel: string,
  ): AttrSpec => {
    const current = raw ?? 'none';
    const active = current !== 'none' ? current : undefined;
    const onValue = active ?? fallback;
    return {
      id,
      label,
      state: modeState(raw),
      mixed: mixed?.has(id) ?? false,
      sample: onValue,
      onValue,
      variants,
      variantLabel,
      setState: (state) => onChange({
        [id]: state === 'unset' ? undefined : state === 'clear' ? 'none' : onValue,
      } as Partial<AttrStyle>),
      setVariant: (next) => onChange({ [id]: next } as Partial<AttrStyle>),
    };
  };

  return [
    flag('bold', '粗体'),
    flag('dim', '暗淡'),
    flag('italic', '斜体'),
    flag('inverse', '反显'),
    flag('conceal', '隐藏'),
    flag('strikethrough', '删除线'),
    flag('overline', '上划线'),
    mode('underline', '下划线', value.underline, 'single', UNDERLINE_VARIANTS, '线型'),
    mode('box', '边框', value.box, 'framed', BOX_VARIANTS, '形状'),
    mode('blink', '闪烁', value.blink, 'slow', BLINK_VARIANTS, '速度'),
    mode('script', '上下标', value.script, 'super', SCRIPT_VARIANTS, '位置'),
  ];
};

// 11 个属性压成 4 / 4 / 3 三行卡片；整卡三态，不设变暗、关打斜杠、开描边高亮，A 常显属性效果，多选型属性右下角三角角标，右键整卡开选型浮层
export function AttrCards({
  value,
  mixed,
  onChange,
}: {
  value: AttrStyle;
  mixed?: ReadonlySet<StyleFieldKey>;
  onChange: (patch: Partial<AttrStyle>) => void;
}) {
  const theme = useActiveTheme();
  const [openId, setOpenId] = useState<string | null>(null);
  const anchors = useRef(new Map<string, HTMLDivElement>());
  const specs = buildSpecs(value, onChange, mixed);
  const basePreview: AttrStyle = { fg: value.fg, underlineColor: value.underlineColor };
  const previewFor = (spec: AttrSpec): AttrStyle => (
    { ...basePreview, [spec.id]: spec.sample } as AttrStyle
  );
  const openSpec = specs.find((spec) => spec.id === openId) ?? null;

  return (
    <>
      <div className="ed-attr-grid">
        {specs.map((spec) => {
          const isOpen = spec.id === openId;
          const stateName = spec.mixed ? '多值' : STATE_NAME[spec.state];
          return (
            <div
              key={spec.id}
              className="ed-attr-cell"
              ref={(node) => {
                if (node) anchors.current.set(spec.id, node);
                else anchors.current.delete(spec.id);
              }}
            >
              <button
                type="button"
                className={`ed-attr-card ${spec.mixed ? 'is-mixed' : `is-${spec.state}`}${isOpen ? ' is-open' : ''}`}
                aria-label={spec.mixed
                  ? `${spec.label}：多值，点击统一设置${spec.variants ? `，右键选${spec.variantLabel}` : ''}`
                  : `${spec.label}：${stateName}，点击切换为${STATE_NAME[NEXT_STATE[spec.state]]}${spec.variants ? `，右键选${spec.variantLabel}` : ''}`}
                title={spec.mixed
                  ? `${spec.label} · 多值，点击统一设置${spec.variants ? `；右键选${spec.variantLabel}` : ''}`
                  : spec.variants
                    ? `${spec.label} · ${stateName}，点击切换；右键选${spec.variantLabel}`
                    : `${spec.label} · ${stateName}，点击切换`}
                onClick={() => spec.setState(spec.mixed ? 'value' : NEXT_STATE[spec.state])}
                onContextMenu={(event) => {
                  event.preventDefault();
                  if (spec.variants) setOpenId(spec.id);
                }}
              >
                <AttrPreview attrs={previewFor(spec)} theme={theme} />
                <span className="ed-attr-name">{spec.label}</span>
                {spec.mixed ? <span className="ed-attr-mixed" aria-hidden>多</span> : null}
                {spec.variants ? <span className="ed-attr-badge" aria-hidden /> : null}
              </button>
            </div>
          );
        })}
      </div>
      {openSpec && openSpec.variants ? (
        <AttrFlyout
          open
          anchor={anchors.current.get(openSpec.id) ?? null}
          spec={openSpec}
          onClose={() => setOpenId(null)}
        />
      ) : null}
    </>
  );
}
