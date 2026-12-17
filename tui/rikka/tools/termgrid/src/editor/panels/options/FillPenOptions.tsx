import { nibLabel } from '../../model/fillPen';
import { useActiveTheme, useEditor } from '../../store';
import { NibGlyph } from '../../controls';
import { FillPenPanel } from '../../overlays/FillPenPanel';
import { PenOptionsGroup } from './PenOptionsGroup';

// 第二栏：笔头摘要开浮层选八种笔头，填充色块直接开取色器
export function FillPenOptions() {
  const fillPen = useEditor((s) => s.fillPen);
  const setFillPen = useEditor((s) => s.setFillPen);
  const theme = useActiveTheme();

  return (
    <PenOptionsGroup
      label="填充笔"
      summary={(
        <>
          <NibGlyph nib={fillPen.nib} color={fillPen.color} theme={theme} />
          <span className="ed-options-value">{nibLabel(fillPen.nib)}</span>
        </>
      )}
      summaryLabel={`填充笔头，${nibLabel(fillPen.nib)}，点击编辑`}
      summaryTitle="填充笔头"
      colorLabel="填充色"
      color={fillPen.color}
      theme={theme}
      onColorChange={(color) => setFillPen({ color })}
      renderPanel={(anchor, close, ignore) => <FillPenPanel anchor={anchor} onClose={close} ignore={ignore} />}
    />
  );
}
