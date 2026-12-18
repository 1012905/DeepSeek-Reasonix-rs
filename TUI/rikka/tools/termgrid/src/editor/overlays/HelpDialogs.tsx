import { SHORTCUTS, chordsOf, type ShortcutGroup } from '../keys/shortcuts';
import { Modal } from '../ui';

interface HelpRow {
  keys: string[];
  label: string;
}

interface HelpGroup {
  title: string;
  items: HelpRow[];
}

const rowsOf = (group: ShortcutGroup): HelpRow[] => SHORTCUTS
  .filter((shortcut) => shortcut.group === group)
  .map((shortcut) => ({ keys: chordsOf(shortcut), label: shortcut.label }));

const groupOf = (group: ShortcutGroup): HelpGroup => ({ title: group, items: rowsOf(group) });

// 非键位条目：工具设置、鼠标手势与视图中不在键表里的部分
const TOOL_SETTINGS: HelpGroup = {
  title: '工具设置',
  items: [
    { keys: ['工具选项栏'], label: '橡皮置空 / 删数据与吸管吸取范围都在第二栏直接调' },
    { keys: ['Alt'], label: '橡皮绘制时按住 Alt 临时切到另一侧模式' },
    { keys: ['预设'], label: '颜色与样式各一排，点即套用；样式可双击改名；右键固定 / 锁定 / 删除' },
  ],
};

const MOUSE_GESTURES: HelpGroup = {
  title: '鼠标与手势',
  items: [
    { keys: ['单击'], label: '选中图层' },
    { keys: ['Shift + 单击'], label: '画布加选 / 减选；图层行按范围多选' },
    { keys: ['Ctrl + 单击'], label: '图层行切换多选' },
    { keys: ['空白拖拽'], label: '框选多个图层' },
    { keys: ['拖框内'], label: '整格移动' },
    { keys: ['Alt + 拖动'], label: '复制一份并进入移动' },
    { keys: ['拖手柄'], label: '按格缩放' },
    { keys: ['双击'], label: '组合进入组，文本进入编辑' },
    { keys: ['图层行双击 / 右键'], label: '就地重命名 / 打开菜单；菜单 ↑↓、Home / End 导航，Esc 关闭' },
  ],
};

const VIEW_BEFORE: HelpRow[] = [
  { keys: ['Ctrl + 滚轮'], label: '以光标为锚缩放' },
  { keys: ['空格拖拽 / 中键'], label: '平移画布' },
];

const VIEW_AFTER: HelpRow[] = [
  { keys: ['分隔线 / 段顶边'], label: '拖动调宽 / 调高，双击复位；聚焦后方向键微调（Shift 加速）' },
];

// 两列分组，左侧偏操作入口，右侧偏选择、视图与界面
const COLUMNS: HelpGroup[][] = [
  [groupOf('工具'), groupOf('编辑'), groupOf('文件'), TOOL_SETTINGS],
  [
    groupOf('选择与变换'),
    MOUSE_GESTURES,
    { title: '视图与界面', items: [...VIEW_BEFORE, ...rowsOf('视图与界面'), ...VIEW_AFTER] },
  ],
];

export function ShortcutDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  if (!open) return null;
  return (
    <Modal title="快捷键" className="ed-modal-keys" onClose={onClose}>
      <div className="ed-keys">
        {COLUMNS.map((groups, column) => (
          <div className="ed-keys-col" key={column}>
            {groups.map((group) => (
              <section key={group.title} className="ed-keys-group">
                <h3>{group.title}</h3>
                {group.items.map((item) => (
                  <div key={item.label} className="ed-keys-row">
                    <span className="ed-keys-chords">
                      {item.keys.map((key) => <kbd key={key}>{key}</kbd>)}
                    </span>
                    <span className="ed-keys-label">{item.label}</span>
                  </div>
                ))}
              </section>
            ))}
          </div>
        ))}
      </div>
    </Modal>
  );
}

export function AboutDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  if (!open) return null;
  return (
    <Modal
      title="关于 TermGrid"
      className="ed-modal-about"
      onClose={onClose}
      footer={
        <>
          <span className="ed-spacer" />
          <button type="button" className="ed-btn ed-btn-primary" onClick={onClose}>
            关闭
          </button>
        </>
      }
    >
      <div className="ed-about-brand">
        <span className="ed-brand-mark">▚</span>
        <div>
          <strong>TermGrid</strong>
          <span className="ed-about-sub">终端 UI 设计台</span>
        </div>
      </div>
      <p className="ed-hint">
        在严格字符网格上画 TUI 设计稿。项目自动保存在本机浏览器，可导出为 .termgrid.json。
      </p>
      <dl className="ed-props-meta">
        <dt>版本</dt>
        <dd>v1</dd>
        <dt>运行</dt>
        <dd>本地 Web 应用</dd>
      </dl>
    </Modal>
  );
}
