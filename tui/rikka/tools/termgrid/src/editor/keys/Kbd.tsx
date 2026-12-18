import { chordText, chordsOf, findShortcut, type ShortcutId } from './shortcuts';

// 菜单与帮助面板统一用这里出按键文案，避免同一组合在多处手写
export function Kbd({ id, short }: { id: ShortcutId; short?: boolean }) {
  const shortcut = findShortcut(id);
  return <span className="ed-kbd">{chordText(chordsOf(shortcut)[0], short)}</span>;
}
