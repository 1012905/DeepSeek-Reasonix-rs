import { useRef, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import { ART_FACE_LABEL, artPreview } from '../../core/artText';
import type { TextFace } from '../../types';
import { useActiveTheme } from '../store';
import { CellPreview } from '../ui/CellPreview';
import { ArtFacePanel } from '../overlays/ArtFacePanel';

// 字体样式入口：第二栏与属性面板共用；样张就是真实艺术字，不拿 CSS 假造
export function TextFaceField({
  face,
  onPick,
  disabled = false,
  showLabel = true,
  className = '',
}: {
  face: TextFace;
  onPick: (face: TextFace) => void;
  disabled?: boolean;
  showLabel?: boolean;
  className?: string;
}) {
  const theme = useActiveTheme();
  const [anchor, setAnchor] = useState<DOMRect | null>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const sample = artPreview(face);

  return (
    <>
      <div className={`ed-text-face-field${className ? ` ${className}` : ''}`}>
        {showLabel ? <span className="ed-options-label">字体样式</span> : null}
        <button
          ref={buttonRef}
          type="button"
          className={`ed-text-face-button${anchor ? ' is-open' : ''}`}
          disabled={disabled}
          aria-haspopup="dialog"
          aria-expanded={Boolean(anchor)}
          onClick={() => {
            if (disabled) return;
            setAnchor(buttonRef.current?.getBoundingClientRect() ?? null);
          }}
        >
          <span className="ed-text-face-thumb">
            <CellPreview
              cells={sample.cells}
              cols={sample.cols}
              rows={sample.rows}
              theme={theme}
              fontSize={16}
              zoom={
                face === 'terminal'
                  ? 1
                  : face === 'shadow'
                    ? 0.17
                    : face === 'extrude'
                      ? 0.15
                      : 0.19
              }
            />
          </span>
          <span className="ed-text-face-name">{ART_FACE_LABEL[face]}</span>
          <ChevronDown size={12} />
        </button>
      </div>
      {anchor ? (
        <ArtFacePanel
          anchor={anchor}
          current={face}
          theme={theme}
          onPick={(next) => {
            setAnchor(null);
            onPick(next);
          }}
          onClose={() => setAnchor(null)}
        />
      ) : null}
    </>
  );
}
