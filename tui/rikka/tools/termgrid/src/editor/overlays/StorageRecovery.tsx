import { saveFiles } from '../../platform';
import { useEditor } from '../store';

// 本地存档损坏：先停写，提供原始内容另存；确认后才建新项目覆盖
export default function StorageRecovery({ raw }: { raw: string }) {
  const resetProject = useEditor((s) => s.resetProject);
  const size = Math.max(1, Math.round(raw.length / 1024));

  const saveRaw = () => {
    void saveFiles([{
      name: `termgrid-corrupt-${Date.now()}.json`,
      data: new Blob([raw], { type: 'application/json' }),
    }]);
  };

  return (
    <div className="ed-modal-backdrop">
      <div className="ed-modal ed-modal-sm" role="dialog" aria-modal="true" aria-label="本地存档无法读取">
        <header className="ed-modal-head">
          <span>本地存档无法读取</span>
        </header>
        <div className="ed-modal-body">
          <p className="ed-modal-text">
            上次保存的项目无法解析，已停止自动保存，原始内容仍留在本机存档里。
            <br />
            原始内容约 {size} KB，可以先另存留底；确认不再需要后，再创建新项目。
          </p>
        </div>
        <footer className="ed-modal-foot">
          <span className="ed-spacer" />
          <button type="button" className="ed-btn" onClick={saveRaw}>
            另存原始存档
          </button>
          <button type="button" className="ed-btn ed-btn-danger" onClick={resetProject}>
            创建新项目
          </button>
        </footer>
      </div>
    </div>
  );
}
