import type { ReactNode } from 'react';
import { Modal } from './Modal';

interface ConfirmDialogProps {
  title: string;
  message: ReactNode;
  confirmLabel: string;
  danger?: boolean;
  onConfirm: () => void;
  onClose: () => void;
}

// 确认框：取消在前、确认在后，破坏性动作默认走红按钮
export function ConfirmDialog({ title, message, confirmLabel, danger = true, onConfirm, onClose }: ConfirmDialogProps) {
  return (
    <Modal
      title={title}
      className="ed-modal-sm"
      onClose={onClose}
      footer={
        <>
          <span className="ed-spacer" />
          <button type="button" className="ed-btn" onClick={onClose}>
            取消
          </button>
          <button
            type="button"
            className={`ed-btn ${danger ? 'ed-btn-danger' : 'ed-btn-primary'}`}
            onClick={onConfirm}
          >
            {confirmLabel}
          </button>
        </>
      }
    >
      <p className="ed-modal-text">{message}</p>
    </Modal>
  );
}
