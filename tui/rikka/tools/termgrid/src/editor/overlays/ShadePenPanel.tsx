import { SHADE_GLYPHS, shadeLabel } from '../model/shade';
import { useActiveTheme, useEditor } from '../store';
import { ShadeSwatch } from '../ui';
import { PenTilePanel } from './PenTilePanel';

// 阴影笔浮层：只选四种整格阴影字，颜色与粗细在第二栏
export function ShadePenPanel({
  anchor,
  onClose,
  ignore,
}: {
  anchor: DOMRect;
  onClose: () => void;
  ignore?: (target: EventTarget | null) => boolean;
}) {
  const shadePen = useEditor((s) => s.shadePen);
  const setShadePen = useEditor((s) => s.setShadePen);
  const theme = useActiveTheme();

  return (
    <PenTilePanel
      anchor={anchor}
      onClose={onClose}
      title="阴影字形"
      ignore={ignore}
      items={SHADE_GLYPHS.map((glyph) => ({
        key: glyph,
        label: shadeLabel(glyph),
        title: `${glyph} ${shadeLabel(glyph)}`,
        active: glyph === shadePen.glyph,
        onPick: () => setShadePen({ glyph }),
        swatch: <ShadeSwatch glyph={glyph} color={shadePen.color} theme={theme} />,
      }))}
    />
  );
}
