// 剪贴板认领判据：纯函数，事件接线与单测共用

export type ClipboardKind = 'copy' | 'cut' | 'paste';

export interface ClipboardGate {
  // 焦点在编辑器内（body / #root 之内）；地址栏等外部焦点不认领
  inApp: boolean;
  // 目标或当前焦点是可编辑控件：输入框自己的剪贴板行为优先
  editable: boolean;
  // 页面存在非折叠文字选区：文字复制优先于应用内对象复制
  textSelected: boolean;
  // 应用内有可复制的对象：图层选择或区域选区
  objectSelected: boolean;
  // 菜单 / 对话框打开：不让画布复制卷进界面操作
  overlayOpen: boolean;
}

// 复制的代价是不对称的：抢错一次键位只是少一次滚动，抢错一次剪贴板会毁掉用户以为已经复制好的内容
export const canClaimClipboard = (kind: ClipboardKind, gate: ClipboardGate): boolean => {
  if (!gate.inApp || gate.editable || gate.overlayOpen) return false;
  if (kind === 'paste') return true;
  return !gate.textSelected && gate.objectSelected;
};
