import { useMemo } from 'react';
import { activeLayerOf, useEditor } from '../store';
import { aggregateRegionStyle } from '../model/regionStyle';
import { Section, StyleField } from '../controls';

// 选区样式：与画笔同款面板，读写主选栅格图层，按选区聚合显示一致值或多值
export default function RegionStylePanel() {
  const s = useEditor();
  const region = s.region;
  const layer = activeLayerOf(s.project, s.activeLayerId);
  const target = layer?.type === 'raster' ? layer : null;
  const aggregated = useMemo(
    () => aggregateRegionStyle(target, region),
    [target, region, s.rev],
  );

  if (!region) return null;

  return (
    <Section
      pane="region"
      title="选区样式"
      className="ed-section-region"
      actions={<span className="ed-type-chip">{region.w} × {region.h}</span>}
      open={s.panels.region}
      onToggle={() => s.togglePanel('region')}
    >
      {!target ? (
        <p className="ed-hint">选区样式只写主选栅格图层；先切到栅格图层，再重新框选</p>
      ) : target.locked ? (
        <p className="ed-hint">主选图层「{target.name}」已锁定，解锁后才能改样式</p>
      ) : (
        <StyleField
          value={aggregated.value}
          mixed={aggregated.mixed}
          section="region"
          onChange={s.patchRegionStyle}
        />
      )}
    </Section>
  );
}
