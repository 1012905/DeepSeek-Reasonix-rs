import { shadeLabel } from '../../model/shade';
import { useActiveTheme, useEditor } from '../../store';
import { ShadeSwatch } from '../../controls';
import { ShadePenPanel } from '../../overlays/ShadePenPanel';
import { PenOptionsGroup } from './PenOptionsGroup';
import { BrushSizeField } from './BrushSizeField';

// 第二栏：字形摘要开浮层选四种阴影字，色块开取色器，粗细与自定义笔共用
export function ShadeOptions() {
  const shadePen = useEditor((s) => s.shadePen);
  const setShadePen = useEditor((s) => s.setShadePen);
  const theme = useActiveTheme();

  return (
    <>
      <PenOptionsGroup
        label="阴影笔"
        summary={(
          <>
            <ShadeSwatch glyph={shadePen.glyph} color={shadePen.color} theme={theme} />
            <span className="ed-options-value">{shadeLabel(shadePen.glyph)}</span>
          </>
        )}
        summaryLabel={`阴影字形，${shadeLabel(shadePen.glyph)}，点击编辑`}
        summaryTitle="阴影字形"
        colorLabel="阴影色"
        color={shadePen.color}
        theme={theme}
        onColorChange={(color) => setShadePen({ color })}
        renderPanel={(anchor, close, ignore) => <ShadePenPanel anchor={anchor} onClose={close} ignore={ignore} />}
      />
      <BrushSizeField title="N×N 每格铺同一阴影字" />
    </>
  );
}
