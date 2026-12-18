import { CellPreview } from '../ui/CellPreview';
import { ToolMenu } from '../ui/ToolMenu';
import { ART_FACE_LABEL, artPreview } from '../../core/artText';
import { TEXT_FACES, type TextFace } from '../../types';
import type { Theme } from '../../themes';

// 字体样式面板：终端字与六个艺术字预设共用，样张用真实艺术字排版绘制
export function ArtFacePanel({
  anchor,
  current,
  theme,
  onPick,
  onClose,
  label = '字体样式',
}: {
  anchor: DOMRect;
  current: TextFace;
  theme: Theme;
  onPick: (face: TextFace) => void;
  onClose: () => void;
  label?: string;
}) {
  return (
    <ToolMenu anchor={anchor} onClose={onClose} title={label} wide start>
      <div className="ed-art-face-grid">
        {TEXT_FACES.map((face) => {
          const sample = artPreview(face);
          return (
            <button
              key={face}
              type="button"
              className={`ed-art-face-tile${face === current ? ' is-active' : ''}`}
              onClick={() => onPick(face)}
            >
              <span className="ed-art-face-preview">
                <CellPreview
                  cells={sample.cells}
                  cols={sample.cols}
                  rows={sample.rows}
                  theme={theme}
                  fontSize={16}
                  zoom={face === 'terminal' ? 0.9 : 0.42}
                />
              </span>
              <span className="ed-art-face-name">{ART_FACE_LABEL[face]}</span>
            </button>
          );
        })}
      </div>
    </ToolMenu>
  );
}
