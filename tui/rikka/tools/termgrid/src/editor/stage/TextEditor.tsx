import { useEffect, useRef } from 'react';
import { activeCanvasOf, fontSizeOf, useEditor } from '../store';
import { metricsFor, MONO_STACK } from '../../core/geometry';
import { lineWidth, wrapText } from '../../core/text';
import { measureChar, type TerminalMetrics } from '../../term/metrics';

import { findLayer } from '../model/tree';

// 输入层只负责光标与输入，字形由画布按格绘制；字号按 ASCII 与全角字宽反推，
// 让原生折行、对齐与光标位置落在同一套字符列上
const inputMetrics = (metrics: TerminalMetrics, zoom: number) => {
  const ascii = measureChar('M', metrics);
  const wide = measureChar('中', metrics);
  const cell = metrics.cellW * zoom;
  const fontSize = wide <= ascii
    ? metrics.fontSize * zoom
    : cell / ((wide - ascii) / metrics.fontSize);
  // 浏览器按字号把步进取整，16px 量到的线性比例换到目标字号就不成立了；
  // 必须按目标字号重新量半角步进，字距补足整格，原生选区才不会在行尾少覆盖一截
  const asciiAt = measureChar('M', { ...metrics, fontSize });
  return { fontSize, letterSpacing: cell - asciiAt };
};

// 文本图层的就地输入层：透明字形叠在画布已排好的文本上，尺寸与折行按当前格度量
export default function TextEditor({ zoom }: { zoom: number }) {
  const s = useEditor();
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const canvas = activeCanvasOf(s.project);
  const layer = s.editingTextId ? findLayer(canvas.layers, s.editingTextId) : null;

  useEffect(() => {
    textareaRef.current?.focus();
    if (textareaRef.current && layer?.type === 'text') {
      const len = layer.text.length;
      textareaRef.current.setSelectionRange(len, len);
    }
  }, [s.editingTextId]);

  if (!layer || layer.type !== 'text' || layer.art) return null;
  const fontSize = fontSizeOf(s.project);
  const metrics = metricsFor(fontSize);
  const wraps = layer.wrap && layer.w > 0;
  const lines = wraps
    ? layer.text.split('\n').reduce((sum, line) => sum + Math.max(1, wrapText(line, layer.w, fontSize).length), 0)
    : layer.text.split('\n').length;
  const contentWidth = Math.max(
    ...layer.text.split('\n').map((line) => lineWidth(line, fontSize)),
    1,
  );
  // 自动宽度贴内容；固定宽度折行时严格按折行宽度，不折行时盖住溢出的内容
  const boxWidth = wraps ? layer.w : Math.max(layer.w, contentWidth);
  const width = Math.min(Math.max(boxWidth, 1), Math.max(1, canvas.cols - layer.x));
  const rows = Math.max(1, Math.min(Math.max(1, lines), canvas.rows - layer.y));
  const height = rows * metrics.cellH;
  const input = inputMetrics(metrics, zoom);

  return (
    <textarea
      ref={textareaRef}
      className="ed-text-editor"
      value={layer.text}
      spellCheck={false}
      style={{
        left: layer.x * metrics.cellW * zoom,
        top: layer.y * metrics.cellH * zoom,
        width: width * metrics.cellW * zoom,
        height: Math.max(height, metrics.cellH) * zoom,
        fontSize: input.fontSize,
        lineHeight: `${metrics.cellH * zoom}px`,
        letterSpacing: `${input.letterSpacing}px`,
        fontFamily: MONO_STACK,
        textAlign: layer.align,
        whiteSpace: wraps ? 'pre-wrap' : 'pre',
        wordBreak: wraps ? 'break-all' : 'normal',
        overflowWrap: wraps ? 'anywhere' : 'normal',
        color: 'transparent',
        background: 'transparent',
        caretColor: '#2d8cf0',
      }}
      onChange={(e) => s.setTextValue(layer.id, e.target.value)}
      onBlur={() => s.endTextEdit()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          textareaRef.current?.blur();
        }
      }}
    />
  );
}
