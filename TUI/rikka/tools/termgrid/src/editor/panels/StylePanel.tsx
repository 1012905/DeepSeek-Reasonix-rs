import { useEditor } from '../store';
import { Section, StyleField } from '../controls';

// 常驻「样式」编辑器：固定编辑自定义笔，供画笔、新文本与新图形填充使用
export default function StylePanel() {
  const s = useEditor();

  return (
    <Section
      pane="style"
      title="样式"
      className="ed-section-style"
      resizable={false}
      open={s.panels.style}
      onToggle={() => s.togglePanel('style')}
    >
      <StyleField value={s.brush} section="style" onChange={s.setBrush} />
      {s.penMode === 'fill' ? (
        <p className="ed-style-hint">填充笔的颜色与笔头在第二栏</p>
      ) : s.penMode === 'shade' ? (
        <p className="ed-style-hint">阴影笔的颜色与字形在第二栏</p>
      ) : null}
    </Section>
  );
}
