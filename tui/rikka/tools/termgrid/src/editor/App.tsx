import { useEffect, useState } from 'react';
import './styles/index.css';
import MenuBar from './panels/MenuBar';
import CanvasTabs from './panels/CanvasTabs';
import Stage from './stage/Stage';
import LayerList, { LayerActions } from './panels/LayerList';
import Properties from './panels/props';
import ToolOptionsBar from './panels/ToolOptionsBar';
import RegionStylePanel from './panels/RegionStylePanel';
import ComponentPanel from './panels/ComponentPanel';
import StatusBar from './panels/StatusBar';
import StylePanel from './panels/StylePanel';
import ExportDialog from './overlays/ExportDialog';
import StorageRecovery from './overlays/StorageRecovery';
import AiPanel from './ai/AiPanel';
import { DockTabs, SidebarResizer } from './controls';
import { flushPrefs, useEditor } from './store';
import { flushTermgridAi } from './ai/instance';
import type { DockTab } from './store';
import { onBeforeClose, storage } from '../platform';
import { useAppShortcuts } from './keys/appBindings';
import { useNativeClipboard } from './keys/clipboard';

export default function App() {
  const storageCorrupt = useEditor((st) => st.storageCorrupt);
  if (storageCorrupt !== null) return <StorageRecovery raw={storageCorrupt} />;
  return <EditorApp />;
}

function EditorApp() {
  const [exportOpen, setExportOpen] = useState(false);
  useAppShortcuts({ onExport: () => setExportOpen(true) });
  useNativeClipboard();
  const aiOpen = useEditor((st) => st.aiOpen);
  const setAiOpen = useEditor((st) => st.setAiOpen);
  const dockTab = useEditor((st) => st.dockTab);
  const setDockTab = useEditor((st) => st.setDockTab);
  const hasSelection = useEditor((st) => st.selectedIds.length > 0);
  const regionStyle = useEditor((st) => st.tool === 'region' && st.region !== null);
  const leftWidth = useEditor((st) => st.leftWidth);
  const rightWidth = useEditor((st) => st.rightWidth);
  const sideHidden = useEditor((st) => st.sideHidden);
  const setSideHidden = useEditor((st) => st.setSideHidden);
  const setLeftWidth = useEditor((st) => st.setLeftWidth);
  const setRightWidth = useEditor((st) => st.setRightWidth);

  const clearSelectionOnBlank = () => {
    const state = useEditor.getState();
    if (state.editingTextId) (document.activeElement as HTMLElement | null)?.blur();
    state.clearSelection();
  };

  // 字体按 unicode-range 切片：后续子集到货后整幅重画，先画出去的回退字形才不会留在画布上
  useEffect(() => {
    const repaint = () => useEditor.getState().mark();
    document.fonts.addEventListener('loadingdone', repaint);
    return () => document.fonts.removeEventListener('loadingdone', repaint);
  }, []);

  useEffect(() => {
    const flushLocal = () => {
      useEditor.getState().save();
      flushPrefs();
    };
    const flush = () => {
      flushLocal();
      void flushTermgridAi();
    };
    window.addEventListener('pagehide', flush);
    window.addEventListener('beforeunload', flush);
    // 桌面端关窗口不会走 pagehide，先把排队中的写入落盘再放行
    onBeforeClose(async () => {
      flushLocal();
      await flushTermgridAi();
      await storage.flush();
    });
    return () => {
      window.removeEventListener('pagehide', flush);
      window.removeEventListener('beforeunload', flush);
    };
  }, []);

  return (
    <div className="ed-shell">
      <div className="ed-app">
        <MenuBar
          onExport={() => setExportOpen(true)}
          aiOpen={aiOpen}
          onToggleAi={() => setAiOpen(!aiOpen)}
        />
        <ToolOptionsBar />
        <div className="ed-body">
          {sideHidden.left ? null : (
            <aside
              className="ed-left"
              style={{ flex: `0 0 ${leftWidth}px`, width: leftWidth }}
            >
              <DockTabs
                className="ed-dock-grow"
                tabs={[
                  { id: 'layers', label: '图层' },
                  { id: 'components', label: '组件' },
                ]}
                active={dockTab}
                onChange={(id) => setDockTab(id as DockTab)}
                actions={dockTab === 'layers' ? <LayerActions /> : undefined}
                onBlankPointerDown={dockTab === 'layers' ? clearSelectionOnBlank : undefined}
              >
                {dockTab === 'layers' ? <LayerList /> : <ComponentPanel />}
              </DockTabs>
            </aside>
          )}
          <SidebarResizer
            side="left"
            width={leftWidth}
            otherWidth={sideHidden.right ? 0 : rightWidth}
            hidden={sideHidden.left}
            onCollapse={() => setSideHidden('left', true)}
            onExpand={() => setSideHidden('left', false)}
            onChange={setLeftWidth}
          />
          <div className="ed-center">
            <CanvasTabs />
            <Stage />
          </div>
          <SidebarResizer
            side="right"
            width={rightWidth}
            otherWidth={sideHidden.left ? 0 : leftWidth}
            hidden={sideHidden.right}
            onCollapse={() => setSideHidden('right', true)}
            onExpand={() => setSideHidden('right', false)}
            onChange={setRightWidth}
          />
          {sideHidden.right ? null : (
            <aside
              className="ed-inspector"
              style={{ flex: `0 0 ${rightWidth}px`, width: rightWidth }}
            >
              <StylePanel />
              <div className="ed-inspector-bottom">
                {regionStyle ? <RegionStylePanel /> : null}
                {hasSelection ? <Properties /> : null}
              </div>
            </aside>
          )}
        </div>
        <StatusBar />
        <ExportDialog open={exportOpen} onClose={() => setExportOpen(false)} />
      </div>
      <AiPanel open={aiOpen} />
    </div>
  );
}
