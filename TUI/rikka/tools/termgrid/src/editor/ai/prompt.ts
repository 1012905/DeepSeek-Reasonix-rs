import { getTheme } from '../../themes';
import { activeCanvasOf } from '../store/selectors';
import type { EditorState } from '../store/types';
import SYSTEM_PROMPT from './prompts/system.md?raw';

/** 正文在 prompts/system.md，构建时按原样内联 */
export const TERMGRID_SYSTEM_PROMPT = SYSTEM_PROMPT.trim();

const MAX_CANVAS_SUMMARY = 20;

/** 每轮注入的紧凑项目摘要，只做定位，不替代读取 */
export const projectContext = (state: EditorState): string => {
  const project = state.project;
  const canvas = activeCanvasOf(project);
  const listed = project.canvases.slice(0, MAX_CANVAS_SUMMARY).map((item) => {
    const marker = item.id === project.activeCanvasId ? '活动' : '非活动';
    return `${item.name}(${item.cols}×${item.rows}, ${marker})`;
  });
  const rest = project.canvases.length > MAX_CANVAS_SUMMARY
    ? `\n其余 ${project.canvases.length - MAX_CANVAS_SUMMARY} 块画布未列出`
    : '';
  const selection = state.region
    ? `区域 ${state.region.x},${state.region.y} ${state.region.w}×${state.region.h}`
    : `${state.selectedIds.length} 个图层`;
  return `## 当前项目
项目：${project.name}（主题 ${getTheme(canvas.theme).name}）
画布：${listed.join('、')}${rest}
活动画布：${canvas.name}
组件：${project.components.length} 个
选择：${selection}`;
};
