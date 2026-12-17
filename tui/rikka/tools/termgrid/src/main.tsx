import React from 'react';
import ReactDOM from 'react-dom/client';
import { bootPlatform } from './platform';
import { ensureTerminalFont } from './term/fonts';

const start = async () => {
  // 存档要先就位：store 在模块求值时就同步读存档
  await bootPlatform();
  const [{ default: App }, { initTermgridAi }] = await Promise.all([
    import('./editor/App'),
    import('./editor/ai/instance'),
  ]);
  // 字体先备好再挂载：格宽按字体步进量，一旦按回退字体缓存，换字体就会歪掉整块画布
  // AI 会话要先恢复再挂载：ChatPanel 在 activeId 为空时会补会话，不能抢在 hydrate 前建空会话
  await Promise.all([
    initTermgridAi(),
    ensureTerminalFont().catch(() => false),
  ]);
  ReactDOM.createRoot(document.getElementById('root')!).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
};

void start();
