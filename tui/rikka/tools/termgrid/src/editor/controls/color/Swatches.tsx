import type { ColorSlot } from '../../../types';
import type { Theme } from '../../../themes';
import { paletteFor } from '../../../themes';

// 16 色与 256 色两个色板分区
export function Swatches({
  mode,
  theme,
  value,
  hex,
  onPick,
}: {
  mode: 'theme' | 'palette';
  theme: Theme;
  value?: ColorSlot;
  hex: string;
  onPick: (index: number) => void;
}) {
  const isActive = (item: string, index: number) => {
    if (typeof value !== 'object') return false;
    if (value.kind === 'palette') return value.index === index;
    return hex.toLowerCase() === item.toLowerCase();
  };

  if (mode === 'theme') {
    return (
      <div className="ed-cp-swatches is-theme">
        {theme.ansi.map((item, index) => (
          <button
            key={`${index}-${item}`}
            type="button"
            className={`ed-cp-swatch${isActive(item, index) ? ' is-active' : ''}`}
            style={{ background: item }}
            title={`${index} · ${item.toUpperCase()}`}
            aria-label={`主题色 ${index} · ${item.toUpperCase()}`}
            onClick={() => onPick(index)}
          />
        ))}
      </div>
    );
  }

  return (
    <div className="ed-cp-cube">
      {paletteFor(theme).map((item, index) => (
        <button
          key={`${index}-${item}`}
          type="button"
          className={isActive(item, index) ? 'is-active' : ''}
          style={{ background: item }}
          title={`${index} · ${item.toUpperCase()}`}
          aria-label={`256 色 ${index} · ${item.toUpperCase()}`}
          onClick={() => onPick(index)}
        />
      ))}
    </div>
  );
}
