import { FILL_NIBS, nibKey, nibLabel } from '../model/fillPen';
import { useActiveTheme, useEditor } from '../store';
import { NibGlyph } from '../ui';
import { PenTilePanel } from './PenTilePanel';

// 填充笔浮层：只选八种笔头；填充色在第二栏的色块上直接开取色器
export function FillPenPanel({
  anchor,
  onClose,
  ignore,
}: {
  anchor: DOMRect;
  onClose: () => void;
  ignore?: (target: EventTarget | null) => boolean;
}) {
  const fillPen = useEditor((s) => s.fillPen);
  const setFillPen = useEditor((s) => s.setFillPen);
  const theme = useActiveTheme();
  const current = nibKey(fillPen.nib);

  return (
    <PenTilePanel
      anchor={anchor}
      onClose={onClose}
      title="填充笔头"
      ignore={ignore}
      items={FILL_NIBS.map((nib) => {
        const key = nibKey(nib);
        return {
          key,
          label: nibLabel(nib),
          title: nib.kind === 'square' ? `${nib.size}×${nib.size} 整格` : nibLabel(nib),
          active: key === current,
          onPick: () => setFillPen({ nib }),
          swatch: <NibGlyph nib={nib} color={fillPen.color} theme={theme} />,
        };
      })}
    />
  );
}
