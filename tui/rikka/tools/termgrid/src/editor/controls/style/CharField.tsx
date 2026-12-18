import { useState } from 'react';
import { Grid3X3 } from 'lucide-react';
import { sanitizeChar } from '../../../core/geometry';
import { charState, CLEAR_CHAR } from '../../../types';
import CharPicker from './CharPicker';
import { IconButton } from '../../ui';
import { StyleRow } from '../rows';

// 字符槽：[不设][空格] 加输入框，取字面板只写这一槽；多值时不点亮按钮，输入即统一写入
export function CharField({
  value,
  mixed = false,
  onChange,
}: {
  value?: string;
  mixed?: boolean;
  onChange: (ch?: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const state = charState(value);
  return (
    <StyleRow label="字符">
      {mixed ? <span className="ed-mixed-tag">多</span> : null}
      <span className="ed-tri">
        <button
          type="button"
          className={!mixed && state === 'unset' ? 'is-active' : ''}
          onClick={() => onChange(undefined)}
        >
          不设
        </button>
        <button
          type="button"
          className={!mixed && state === 'clear' ? 'is-active' : ''}
          onClick={() => onChange(CLEAR_CHAR)}
        >
          空格
        </button>
      </span>
      <input
        className="ed-style-char"
        value={value ?? ''}
        placeholder={mixed ? '多值' : '字符'}
        spellCheck={false}
        onKeyDown={(e) => e.stopPropagation()}
        onChange={(e) => onChange(sanitizeChar(e.target.value))}
      />
      <IconButton label="分类取字" onClick={() => setOpen(true)}>
        <Grid3X3 size={12} />
      </IconButton>
      {open ? (
        <CharPicker value={value} onPick={onChange} onClose={() => setOpen(false)} />
      ) : null}
    </StyleRow>
  );
}
