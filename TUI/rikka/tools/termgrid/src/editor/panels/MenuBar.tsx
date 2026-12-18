import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import {
  Boxes, Download, FilePlus, FolderOpen, Grid3X3, Info, Keyboard, PanelLeft, PanelRight, Redo2, Save, ScanLine, Sparkles, SquareDashed, Undo2, Ungroup,
} from 'lucide-react';
import { activeCanvasOf, selectedLayersOf, useEditor } from '../store';
import { exportProject } from '../../core/export';
import { openJsonFile } from '../../platform';
import { ConfirmDialog, IconButton } from '../controls';
import { Kbd } from '../keys/Kbd';
import { copySelectionToSystemClipboard } from '../keys/clipboard';
import { AboutDialog, ShortcutDialog } from '../overlays/HelpDialogs';
import Toolbar from './Toolbar';

export default function MenuBar({
  onExport,
  aiOpen,
  onToggleAi,
}: {
  onExport: () => void;
  aiOpen: boolean;
  onToggleAi: () => void;
}) {
  const s = useEditor();
  const [openMenu, setOpenMenu] = useState<string | null>(null);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  const [resetOpen, setResetOpen] = useState(false);
  const [pendingImport, setPendingImport] = useState<{ name: string; text: string } | null>(null);
  const [name, setName] = useState(s.project.name);
  const [stacked, setStacked] = useState(false);
  const rootRef = useRef<HTMLElement>(null);

  // 一行放不下菜单、工具条与右侧操作时，工具条折到第二行
  useLayoutEffect(() => {
    const header = rootRef.current;
    if (!header) return;
    const contentWidth = (el: HTMLElement) => {
      const kids = Array.from(el.children) as HTMLElement[];
      if (!kids.length) return 0;
      return kids[kids.length - 1].getBoundingClientRect().right - kids[0].getBoundingClientRect().left;
    };
    const measure = () => {
      const left = header.querySelector<HTMLElement>('.ed-menubar-left');
      const tools = header.querySelector<HTMLElement>('.ed-toolbar-tools');
      const right = header.querySelector<HTMLElement>('.ed-menubar-right');
      if (!left || !tools || !right) return;
      const cs = getComputedStyle(header);
      const pad = (parseFloat(cs.paddingLeft) || 0) + (parseFloat(cs.paddingRight) || 0);
      const gap = parseFloat(cs.columnGap) || 0;
      const need = contentWidth(left) + tools.scrollWidth + contentWidth(right) + gap * 2 + pad;
      setStacked(need + 6 > header.clientWidth);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(header);
    header.querySelectorAll<HTMLElement>('.ed-menubar-left, .ed-toolbar, .ed-toolbar-tools, .ed-menubar-right').forEach((el) => ro.observe(el));
    void document.fonts?.ready.then(measure);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    setName(s.project.name);
  }, [s.project.id, s.project.name]);

  useEffect(() => {
    if (!openMenu) return;
    const onDown = (e: PointerEvent) => {
      if (!rootRef.current?.contains(e.target as Node) || !(e.target as HTMLElement).closest('.ed-menu')) {
        setOpenMenu(null);
      }
    };
    window.addEventListener('pointerdown', onDown);
    return () => window.removeEventListener('pointerdown', onDown);
  }, [openMenu]);

  const run = (fn: () => void) => {
    setOpenMenu(null);
    fn();
  };

  const pickProject = async () => {
    const picked = await openJsonFile();
    if (picked) setPendingImport(picked);
  };

  const importFile = (text: string) => {
    try {
      s.loadProjectDoc(JSON.parse(text));
    } catch {
      s.setStatus('项目文件无效');
    }
  };

  return (
    <header className={`ed-menubar${stacked ? ' is-stacked' : ''}`} ref={rootRef}>
      <div className="ed-menubar-left">
        <div className="ed-brand">
          <span className="ed-brand-mark">▚</span>
          <span className="ed-brand-name">TermGrid</span>
        </div>

        <nav className="ed-menus">
          <div className="ed-menu">
            <button type="button" className={openMenu === 'file' ? 'is-open' : ''} onClick={() => setOpenMenu(openMenu === 'file' ? null : 'file')}>
              文件
            </button>
            {openMenu === 'file' ? (
              <div className="ed-dropdown ed-menu-list">
                <button type="button" onClick={() => run(() => setResetOpen(true))}>
                  <FilePlus size={14} /> 新建项目
                </button>
                <button type="button" onClick={() => run(() => void pickProject())}>
                  <FolderOpen size={14} /> 打开项目…
                </button>
                <button type="button" onClick={() => run(() => void exportProject(s.project))}>
                  <Save size={14} /> 保存项目文件 <Kbd id="file.save" />
                </button>
                <div className="ed-dropdown-sep" />
                <button type="button" onClick={() => run(onExport)}>
                  <Download size={14} /> 导出 PNG… <Kbd id="file.export" />
                </button>
              </div>
            ) : null}
          </div>

          <div className="ed-menu">
            <button type="button" className={openMenu === 'edit' ? 'is-open' : ''} onClick={() => setOpenMenu(openMenu === 'edit' ? null : 'edit')}>
              编辑
            </button>
            {openMenu === 'edit' ? (
              <div className="ed-dropdown ed-menu-list">
                <button type="button" disabled={!s.past.length} onClick={() => run(() => s.undo())}>
                  <Undo2 size={14} /> 撤销 <Kbd id="edit.undo" />
                </button>
                <button type="button" disabled={!s.future.length} onClick={() => run(() => s.redo())}>
                  <Redo2 size={14} /> 重做 <Kbd id="edit.redo" />
                </button>
                <div className="ed-dropdown-sep" />
                <button type="button" onClick={() => run(() => s.deleteRegionContent())} disabled={!s.region}>
                  删除选区内容 <Kbd id="edit.delete" short />
                </button>
                <button
                  type="button"
                  onClick={() => run(() => { copySelectionToSystemClipboard(s); })}
                  disabled={!s.region && !s.selectedIds.length}
                >
                  {s.region ? '复制选区内容' : '复制选中图层'} <Kbd id="edit.copy" />
                </button>
                <button type="button" onClick={() => run(() => s.pasteClipboard())}>
                  粘贴 <Kbd id="edit.paste" />
                </button>
                <button type="button" onClick={() => run(() => s.duplicateSelection())} disabled={!s.selectedIds.length}>
                  复制一份 <Kbd id="edit.duplicate" />
                </button>
                <button type="button" onClick={() => run(() => s.selectAll())}>
                  全选 <Kbd id="edit.selectAll" />
                </button>
                <div className="ed-dropdown-sep" />
                <button
                  type="button"
                  onClick={() => run(() => s.groupSelection())}
                  disabled={s.selectedIds.length < 2}
                >
                  <Boxes size={14} /> 组合 <Kbd id="edit.group" />
                </button>
                <button
                  type="button"
                  onClick={() => run(() => s.ungroupSelected())}
                  disabled={!selectedLayersOf(activeCanvasOf(s.project), s.selectedIds).some((layer) => layer.type === 'group')}
                >
                  <Ungroup size={14} /> 解组 <Kbd id="edit.ungroup" />
                </button>
                <div className="ed-dropdown-sep" />
                <button type="button" onClick={() => run(() => s.deleteSelected())} disabled={!s.selectedIds.length}>
                  删除选中图层 <Kbd id="edit.delete" short />
                </button>
              </div>
            ) : null}
          </div>

          <div className="ed-menu">
            <button type="button" className={openMenu === 'view' ? 'is-open' : ''} onClick={() => setOpenMenu(openMenu === 'view' ? null : 'view')}>
              视图
            </button>
            {openMenu === 'view' ? (
              <div className="ed-dropdown ed-menu-list">
                <button type="button" onClick={() => run(() => s.setShowGrid(!s.showGrid))}>
                  <Grid3X3 size={14} /> 字符网格 <span className="ed-menu-tick">{s.showGrid ? '✓' : ''}</span>
                </button>
                <button type="button" onClick={() => run(() => s.setScanlines(!s.scanlines))}>
                  <ScanLine size={14} /> 扫描线 <span className="ed-menu-tick">{s.scanlines ? '✓' : ''}</span>
                </button>
                <button type="button" onClick={() => run(() => s.setMarkEmpty(!s.markEmpty))}>
                  <SquareDashed size={14} /> 标记空数据 <span className="ed-menu-tick">{s.markEmpty ? '✓' : ''}</span>
                </button>
              </div>
            ) : null}
          </div>

          <div className="ed-menu">
            <button type="button" className={openMenu === 'window' ? 'is-open' : ''} onClick={() => setOpenMenu(openMenu === 'window' ? null : 'window')}>
              窗口
            </button>
            {openMenu === 'window' ? (
              <div className="ed-dropdown ed-menu-list">
                <button type="button" onClick={() => run(() => s.setSideHidden('left', !s.sideHidden.left))}>
                  <PanelLeft size={14} /> 左栏 <span className="ed-menu-tick">{s.sideHidden.left ? '' : '✓'}</span>
                </button>
                <button type="button" onClick={() => run(() => s.setSideHidden('right', !s.sideHidden.right))}>
                  <PanelRight size={14} /> 右栏 <span className="ed-menu-tick">{s.sideHidden.right ? '' : '✓'}</span>
                </button>
              </div>
            ) : null}
          </div>

          <div className="ed-menu">
            <button type="button" className={openMenu === 'help' ? 'is-open' : ''} onClick={() => setOpenMenu(openMenu === 'help' ? null : 'help')}>
              帮助
            </button>
            {openMenu === 'help' ? (
              <div className="ed-dropdown ed-menu-list">
                <button type="button" onClick={() => run(() => setShortcutsOpen(true))}>
                  <Keyboard size={14} /> 快捷键一览
                </button>
                <div className="ed-dropdown-sep" />
                <button type="button" onClick={() => run(() => setAboutOpen(true))}>
                  <Info size={14} /> 关于 TermGrid
                </button>
              </div>
            ) : null}
          </div>
        </nav>
      </div>

      <Toolbar />

      <div className="ed-menubar-right">
        <input
          className="ed-project-name"
          value={name}
          onChange={(e) => setName(e.target.value)}
          onBlur={() => {
            if (name.trim() && name !== s.project.name) s.setProjectName(name.trim());
            else setName(s.project.name);
          }}
          onKeyDown={(e) => {
            e.stopPropagation();
            if (e.key === 'Enter') e.currentTarget.blur();
          }}
          spellCheck={false}
          title="项目名称"
        />
        <span className="ed-menubar-sep" />
        <IconButton label="AI 设计" active={aiOpen} onClick={onToggleAi}>
          <Sparkles size={15} />
        </IconButton>
        <IconButton label="字符网格" active={s.showGrid} onClick={() => s.setShowGrid(!s.showGrid)}>
          <Grid3X3 size={15} />
        </IconButton>
        <IconButton label="扫描线" active={s.scanlines} onClick={() => s.setScanlines(!s.scanlines)}>
          <ScanLine size={15} />
        </IconButton>
        <IconButton label="标记空数据" active={s.markEmpty} onClick={() => s.setMarkEmpty(!s.markEmpty)}>
          <SquareDashed size={15} />
        </IconButton>
        <button type="button" className="ed-btn ed-btn-mini ed-export-btn" onClick={onExport}>
          <Download size={13} /> 导出
        </button>
      </div>

      <ShortcutDialog open={shortcutsOpen} onClose={() => setShortcutsOpen(false)} />
      <AboutDialog open={aboutOpen} onClose={() => setAboutOpen(false)} />

      {resetOpen ? (
        <ConfirmDialog
          title="新建项目"
          message="当前项目与撤销记录都会清空，无法恢复"
          confirmLabel="新建项目"
          onConfirm={() => {
            s.resetProject();
            setResetOpen(false);
          }}
          onClose={() => setResetOpen(false)}
        />
      ) : null}

      {pendingImport ? (
        <ConfirmDialog
          title="打开项目"
          message={`打开「${pendingImport.name}」会替换当前项目「${s.project.name}」，当前项目与撤销记录都会清空，无法恢复。需要保留请先保存项目文件。`}
          confirmLabel="打开并替换"
          onConfirm={() => {
            const picked = pendingImport;
            setPendingImport(null);
            importFile(picked.text);
          }}
          onClose={() => setPendingImport(null)}
        />
      ) : null}
    </header>
  );
}
