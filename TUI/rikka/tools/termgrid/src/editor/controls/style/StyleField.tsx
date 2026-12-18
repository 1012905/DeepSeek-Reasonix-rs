import type { CellStyle, StyleFieldKey } from '../../../types';
import { attrsOf } from '../../../types';
import type { AttrPanel } from '../../store';
import { AttrField } from './AttrField';
import { CharField } from './CharField';

// 整份样式：字符槽 + 属性槽，字符槽常显，属性由 AttrField 收折
export function StyleField({
  value,
  onChange,
  mixed,
  section,
}: {
  value: CellStyle;
  onChange: (patch: Partial<CellStyle>) => void;
  mixed?: ReadonlySet<StyleFieldKey>;
  section: AttrPanel;
}) {
  return (
    <div className="ed-style-field">
      <CharField
        value={value.ch}
        mixed={mixed?.has('ch')}
        onChange={(ch) => onChange({ ch })}
      />
      <AttrField
        value={attrsOf(value)}
        mixed={mixed}
        onChange={onChange}
        section={section}
      />
    </div>
  );
}
