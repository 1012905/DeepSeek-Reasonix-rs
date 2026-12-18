import type { StyleFieldKey } from '../../../types';
import { STYLE_FIELDS } from '../../../types';
import { useEditor } from '../../store';

const FIELD_LABEL: Record<StyleFieldKey, string> = {
  ch: '字符',
  fg: '前景',
  bg: '背景',
  bold: '粗体',
  dim: '暗淡',
  italic: '斜体',
  inverse: '反显',
  conceal: '隐藏',
  strikethrough: '删除线',
  overline: '上划线',
  box: '边框',
  blink: '闪烁',
  underline: '下划线',
  underlineColor: '下划线色',
  script: '上下标',
};

// 颜色与风格属性带组标题，点标题整组开关；字符只有一枚芯片，跟相邻芯片同样式
const GROUPS: Array<{ title?: string; fields: StyleFieldKey[] }> = [
  { title: '颜色', fields: ['fg', 'bg', 'underlineColor'] },
  { fields: ['ch'] },
  {
    title: '风格属性',
    fields: [
      'bold', 'italic', 'dim', 'conceal', 'inverse',
      'strikethrough', 'overline', 'blink', 'underline', 'box', 'script',
    ],
  },
];

// 吸管吸取范围：第二栏常驻开关，一枚芯片对应一个属性
export function PickerOptions() {
  const pickFields = useEditor((s) => s.pickFields);
  const setPickField = useEditor((s) => s.setPickField);

  const allOn = STYLE_FIELDS.every((field) => pickFields[field]);
  const toggleAll = () => {
    for (const field of STYLE_FIELDS) setPickField(field, !allOn);
  };
  const toggleGroup = (fields: StyleFieldKey[]) => {
    const all = fields.every((field) => pickFields[field]);
    for (const field of fields) setPickField(field, !all);
  };

  return (
    <>
      <span className="ed-options-sep" aria-hidden />
      <button type="button" className="ed-options-action" onClick={toggleAll}>
        {allOn ? '清空' : '全选'}
      </button>
      {GROUPS.map((group) => {
        const all = group.fields.every((field) => pickFields[field]);
        const none = group.fields.every((field) => !pickFields[field]);
        const key = group.title ?? group.fields[0];
        // 整组关闭时子芯片锁死：灰框加斜线的禁用态，只能点组标题恢复整组
        const locked = !!group.title && none;
        return (
          <span key={key} className="ed-options-group">
            {group.title ? (
              <button
                type="button"
                className={`ed-options-group-toggle${none ? ' is-off' : ''}`}
                aria-pressed={all}
                aria-label={none ? `${group.title}组已关闭，点按恢复整组` : `${group.title}组，点按整组开关`}
                title={none ? `${group.title}组已关闭 · 点按恢复整组` : `${group.title}组 · 点按整组开关`}
                onClick={() => toggleGroup(group.fields)}
              >
                {group.title}
              </button>
            ) : null}
            <span className="ed-opt-chips">
              {group.fields.map((field) => {
                const on = pickFields[field];
                return (
                  <button
                    key={field}
                    type="button"
                    className={`ed-opt-chip ${on ? 'is-on' : locked ? 'is-group-off' : 'is-off'}`}
                    disabled={locked}
                    aria-pressed={on}
                    aria-label={locked
                      ? `${FIELD_LABEL[field]}，${group.title}组已关闭，点「${group.title}」恢复整组`
                      : `吸取${FIELD_LABEL[field]}${on ? '，点按排除' : '，点按恢复'}`}
                    title={locked
                      ? `${FIELD_LABEL[field]} · ${group.title}组已关闭`
                      : `${FIELD_LABEL[field]} · ${on ? '点按排除' : '点按恢复'}`}
                    onClick={() => setPickField(field, !on)}
                  >
                    {FIELD_LABEL[field]}
                  </button>
                );
              })}
            </span>
          </span>
        );
      })}
    </>
  );
}
