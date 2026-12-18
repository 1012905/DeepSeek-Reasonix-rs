import { useEditor } from '../../store';
import { CLEAR_CHAR } from '../../../types';
import { Modal } from '../../ui';

const CATEGORIES: Array<{ id: string; name: string; chars: string[] }> = [
  {
    id: 'blocks',
    name: '块元素',
    chars: '█ ▓ ▒ ░ ▀ ▄ ▌ ▐ ▔ ▁ ▂ ▃ ▅ ▆ ▇ ▉ ▊ ▋ ▍ ▎ ▏ ■ □ ▪ ▫'.split(' '),
  },
  {
    id: 'quadrants',
    name: '象限',
    chars: '▘ ▝ ▖ ▗ ▚ ▞ ▛ ▜ ▙ ▟'.split(' '),
  },
  {
    id: 'box',
    name: '框线',
    chars: '─ │ ┌ ┐ └ ┘ ├ ┤ ┬ ┴ ┼ ╭ ╮ ╰ ╯ ═ ║ ╔ ╗ ╚ ╝ ╠ ╣ ╦ ╩ ╬ ╱ ╲ ╳'.split(' '),
  },
  {
    id: 'arrows',
    name: '箭头',
    chars: '← → ↑ ↓ ↔ ↕ ⇐ ⇒ ⇑ ⇓ ⇔ ⇕ ◀ ▶ ▲ ▼ ◄ ► ↖ ↗ ↘ ↙'.split(' '),
  },
  {
    id: 'shapes',
    name: '几何',
    chars: '● ○ ◉ ◎ ◍ ◐ ◑ ◒ ◓ ◆ ◇ ◈ ▲ △ ▼ ▽ ■ □ ▰ ▱ ◢ ◣ ◤ ◥'.split(' '),
  },
  {
    id: 'marks',
    name: '标记',
    chars: '· • ‥ … ※ ★ ☆ ✓ ✔ ✗ ✘ ⚠ ⚡ ☀ ☁ ☂ ☰ ☷ ⌂ ⌘ ⌥ ⌫ ⏎'.split(' '),
  },
  {
    id: 'braille',
    name: '盲文',
    chars: '⠁ ⠂ ⠄ ⡀ ⢀ ⠈ ⠐ ⠠ ⢄ ⣀ ⣤ ⣶ ⣿'.split(' '),
  },
  {
    id: 'misc',
    name: '其他',
    chars: '§ ¶ † ‡ ° ± × ÷ ≈ ≠ ≤ ≥ ∞ ∅ ∆ Ω π ☺ ☻ ♠ ♣ ♥ ♦ ♪ ♫'.split(' '),
  },
];

export default function CharPicker({
  value,
  onPick,
  onClose,
}: {
  value?: string;
  onPick: (ch: string) => void;
  onClose: () => void;
}) {
  const tab = useEditor((s) => s.charTab);
  const setTab = useEditor((s) => s.setCharTab);

  const active = CATEGORIES.find((item) => item.id === tab) ?? CATEGORIES[0];

  return (
    <Modal
      title="分类取字"
      className="ed-modal-chars"
      onClose={onClose}
      footer={
        <>
          <span className="ed-hint">盲文、块元素与框线都按单元格逐格渲染</span>
          <span className="ed-spacer" />
          <button type="button" className="ed-btn" onClick={onClose}>关闭</button>
        </>
      }
    >
      <div className="ed-char-current">
        当前字符 <code>{value === undefined ? '不设' : value === CLEAR_CHAR ? '空格' : value}</code>
        <span className="ed-hint">点击下方字符写入当前字符槽</span>
      </div>
      <div className="ed-char-tabs">
        {CATEGORIES.map((item) => (
          <button
            key={item.id}
            type="button"
            className={item.id === active.id ? 'is-active' : ''}
            onClick={() => setTab(item.id)}
          >
            {item.name}
          </button>
        ))}
      </div>
      <div className="ed-char-grid">
        {active.chars.map((ch, index) => (
          <button
            key={`${active.id}-${index}`}
            type="button"
            className={ch === value ? 'is-active' : ''}
            title={ch}
            onClick={() => {
              onPick(ch);
              onClose();
            }}
          >
            {ch}
          </button>
        ))}
      </div>
    </Modal>
  );
}
