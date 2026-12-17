import '@rikka-agentjs/chat-react/theme.css';

import { ChatPanel } from '@rikka-agentjs/chat-react';
import { useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';

import { clamp } from '../../core/geometry';
import { httpFetch } from '../../platform';
import { useEditor } from '../store';
import { AI_DEFAULT_WIDTH, AI_MAX_WIDTH, AI_MIN_WIDTH, STAGE_MIN_WIDTH } from '../store/types';
import { termgridAi } from './instance';

// AI 列占位，上限把左右栏与舞台最小宽度算进去；窗口过窄时优先保住对话宽度
const widthLimit = (sideWidths: number) => Math.max(
  AI_MIN_WIDTH,
  Math.min(AI_MAX_WIDTH, window.innerWidth - sideWidths - STAGE_MIN_WIDTH),
);

// AI 设计栏：独立于编辑器布局的全窗高列，贴窗口右缘，左缘手柄调宽；关闭时不占位
export default function AiPanel({ open }: { open: boolean }) {
  // AiPanel 常驻挂载；会话组是模块单例，StrictMode 卸载重挂也不会丢会话
  const [ai] = useState(termgridAi);
  const width = useEditor((st) => st.aiWidth);
  const setAiWidth = useEditor((st) => st.setAiWidth);
  const leftWidth = useEditor((st) => st.leftWidth);
  const rightWidth = useEditor((st) => st.rightWidth);
  const sideHidden = useEditor((st) => st.sideHidden);
  const [dragging, setDragging] = useState(false);
  const dragRef = useRef<{ startX: number; startWidth: number } | null>(null);
  const panelRef = useRef<HTMLElement>(null);
  const sideWidths = (sideHidden.left ? 0 : leftWidth) + (sideHidden.right ? 0 : rightWidth);

  const finishDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    dragRef.current = null;
    setDragging(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    document.body.classList.remove('ed-dragging-x');
  };

  const endDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!dragRef.current) return;
    finishDrag(event);
  };

  return (
    <aside
      ref={panelRef}
      className="ed-ai"
      data-open={open ? 'true' : 'false'}
      style={{ width }}
    >
      <div
        className={`ed-ai-handle${dragging ? ' is-dragging' : ''}`}
        role="separator"
        aria-orientation="vertical"
        aria-label="调整 AI 面板宽度"
        aria-valuenow={Math.round(width)}
        aria-valuemin={AI_MIN_WIDTH}
        aria-valuemax={AI_MAX_WIDTH}
        tabIndex={0}
        title="拖动调整宽度，双击恢复默认"
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          event.preventDefault();
          const panel = panelRef.current;
          if (!panel) return;
          event.currentTarget.setPointerCapture(event.pointerId);
          dragRef.current = {
            startX: event.clientX,
            startWidth: panel.getBoundingClientRect().width,
          };
          setDragging(true);
          document.body.classList.add('ed-dragging-x');
        }}
        onPointerMove={(event) => {
          const drag = dragRef.current;
          if (!drag) return;
          const raw = drag.startWidth - (event.clientX - drag.startX);
          setAiWidth(clamp(raw, AI_MIN_WIDTH, widthLimit(sideWidths)));
        }}
        onPointerUp={endDrag}
        onPointerCancel={endDrag}
        onLostPointerCapture={endDrag}
        onDoubleClick={() => setAiWidth(AI_DEFAULT_WIDTH)}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
          event.preventDefault();
          event.stopPropagation();
          const step = (event.key === 'ArrowLeft' ? 1 : -1) * (event.shiftKey ? 24 : 8);
          setAiWidth(clamp(width + step, AI_MIN_WIDTH, widthLimit(sideWidths)));
        }}
      />

      <div className="ed-ai-chat">
        <ChatPanel
          workspace={ai.workspace}
          theme="dark"
          fetchImpl={httpFetch}
          empty={(
            <div className="ed-ai-empty">
              <p>用一句话描述界面</p>
              <p>先在设置里填接口地址与模型；开启视觉后，AI 能看到自己请求的预览图</p>
            </div>
          )}
        />
      </div>
    </aside>
  );
}
