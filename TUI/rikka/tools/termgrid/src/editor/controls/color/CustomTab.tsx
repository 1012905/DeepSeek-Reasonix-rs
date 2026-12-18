import { useRef } from 'react';
import { hexToRgb, rgbToHex } from '../../../themes';
import { clamp01, type Hsv } from '../../model/color';

// 自定义分区：色域面 + 色相条 + HEX / RGB 输入，编辑动作都回到 ColorPicker 的状态机
export interface ColorEditorModel {
  hsv: Hsv;
  hex: string;
  hexDraft: string;
  applyHsv: (next: Hsv, commit?: boolean) => void;
  applyHex: (raw: string, options?: { commit?: boolean; syncDraft?: boolean }) => void;
  commit: () => void;
  setHexDraft: (value: string) => void;
  setHexFocused: (focused: boolean) => void;
}

export function CustomTab({
  hsv,
  hex,
  hexDraft,
  applyHsv,
  applyHex,
  commit,
  setHexDraft,
  setHexFocused,
}: ColorEditorModel) {
  const svRef = useRef<HTMLDivElement>(null);
  const hueRef = useRef<HTMLDivElement>(null);
  const draggingSv = useRef(false);
  const draggingHue = useRef(false);

  const [r, g, b] = hexToRgb(hex);

  const updateSv = (event: React.PointerEvent<HTMLDivElement>) => {
    const rect = svRef.current?.getBoundingClientRect();
    if (!rect) return;
    const s = clamp01((event.clientX - rect.left) / rect.width);
    const v = 1 - clamp01((event.clientY - rect.top) / rect.height);
    applyHsv({ ...hsv, s, v });
  };

  const updateHue = (event: React.PointerEvent<HTMLDivElement>) => {
    const rect = hueRef.current?.getBoundingClientRect();
    if (!rect) return;
    const h = clamp01((event.clientY - rect.top) / rect.height) * 360;
    applyHsv({ ...hsv, h });
  };

  const applyChannel = (channel: 'r' | 'g' | 'b', next: number) => {
    const value255 = Math.max(0, Math.min(255, Math.round(next)));
    const rgb = { r, g, b, [channel]: value255 };
    applyHex(rgbToHex(rgb.r, rgb.g, rgb.b));
  };

  return (
    <>
      <div className="ed-cp-main">
        <div
          ref={svRef}
          className="ed-cp-sv"
          style={{ backgroundColor: `hsl(${hsv.h} 100% 50%)` }}
          onPointerDown={(e) => {
            e.preventDefault();
            e.currentTarget.setPointerCapture(e.pointerId);
            draggingSv.current = true;
            updateSv(e);
          }}
          onPointerMove={(e) => { if (draggingSv.current) updateSv(e); }}
          onPointerUp={(e) => {
            if (!draggingSv.current) return;
            draggingSv.current = false;
            if (e.currentTarget.hasPointerCapture(e.pointerId)) {
              e.currentTarget.releasePointerCapture(e.pointerId);
            }
            commit();
          }}
          onPointerCancel={() => {
            draggingSv.current = false;
            commit();
          }}
          onLostPointerCapture={() => {
            if (!draggingSv.current) return;
            draggingSv.current = false;
            commit();
          }}
        >
          <span
            className="ed-cp-sv-cursor"
            style={{
              left: `${hsv.s * 100}%`,
              top: `${(1 - hsv.v) * 100}%`,
              background: hex,
            }}
          />
        </div>
        <div
          ref={hueRef}
          className="ed-cp-hue"
          role="slider"
          tabIndex={0}
          aria-label="色相"
          aria-valuemin={0}
          aria-valuemax={360}
          aria-valuenow={Math.round(hsv.h)}
          onPointerDown={(e) => {
            e.preventDefault();
            e.currentTarget.setPointerCapture(e.pointerId);
            draggingHue.current = true;
            updateHue(e);
          }}
          onPointerMove={(e) => { if (draggingHue.current) updateHue(e); }}
          onPointerUp={(e) => {
            if (!draggingHue.current) return;
            draggingHue.current = false;
            if (e.currentTarget.hasPointerCapture(e.pointerId)) {
              e.currentTarget.releasePointerCapture(e.pointerId);
            }
            commit();
          }}
          onPointerCancel={() => {
            draggingHue.current = false;
            commit();
          }}
          onLostPointerCapture={() => {
            if (!draggingHue.current) return;
            draggingHue.current = false;
            commit();
          }}
          onKeyDown={(e) => {
            const step = e.shiftKey ? 10 : 1;
            if (e.key === 'ArrowDown' || e.key === 'ArrowRight') {
              e.preventDefault();
              applyHsv({ ...hsv, h: (hsv.h + step) % 360 }, true);
            } else if (e.key === 'ArrowUp' || e.key === 'ArrowLeft') {
              e.preventDefault();
              applyHsv({ ...hsv, h: (hsv.h - step + 360) % 360 }, true);
            }
          }}
        >
          <span className="ed-cp-hue-cursor" style={{ top: `${(hsv.h / 360) * 100}%` }} />
        </div>
      </div>

      <div className="ed-cp-value">
        <span className="ed-cp-preview" style={{ background: hex }} />
        <label className="ed-cp-hex">
          <span>HEX</span>
          <input
            value={hexDraft}
            spellCheck={false}
            placeholder="#RRGGBB"
            onFocus={() => { setHexFocused(true); }}
            onBlur={() => {
              setHexFocused(false);
              commit();
              setHexDraft(hex.toUpperCase());
            }}
            onKeyDown={(e) => {
              if (e.key !== 'Enter') return;
              e.preventDefault();
              applyHex(hexDraft, { commit: true });
              e.currentTarget.blur();
            }}
            onChange={(e) => {
              setHexDraft(e.target.value);
              applyHex(e.target.value, { syncDraft: false });
            }}
          />
        </label>
      </div>

      <div className="ed-cp-rgb">
        <label>
          <span>R</span>
          <input
            type="number"
            min={0}
            max={255}
            value={r}
            onChange={(e) => applyChannel('r', Number(e.target.value))}
            onKeyDown={(e) => {
              if (e.key !== 'Enter') return;
              e.preventDefault();
              commit();
              e.currentTarget.blur();
            }}
            onBlur={commit}
          />
        </label>
        <label>
          <span>G</span>
          <input
            type="number"
            min={0}
            max={255}
            value={g}
            onChange={(e) => applyChannel('g', Number(e.target.value))}
            onKeyDown={(e) => {
              if (e.key !== 'Enter') return;
              e.preventDefault();
              commit();
              e.currentTarget.blur();
            }}
            onBlur={commit}
          />
        </label>
        <label>
          <span>B</span>
          <input
            type="number"
            min={0}
            max={255}
            value={b}
            onChange={(e) => applyChannel('b', Number(e.target.value))}
            onKeyDown={(e) => {
              if (e.key !== 'Enter') return;
              e.preventDefault();
              commit();
              e.currentTarget.blur();
            }}
            onBlur={commit}
          />
        </label>
      </div>
    </>
  );
}
