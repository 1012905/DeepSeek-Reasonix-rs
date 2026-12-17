import { THEMES, themeOf } from '../../../themes';
import { activeCanvasOf } from '../../store/selectors';
import type { DesignContext } from '../core';
import { DesignError, selectionOf } from '../core';
import { defineMethod } from '../define';
import { emptySchema, projectUpdateSchema, themeGetSchema } from '../schema';
import { canvasSummary, componentSummary } from '../serialize';
import { LIMITS } from '../types';
import type { ProjectInfo, ThemePalette, ThemeSummary } from '../types';

const projectInfo = (ctx: DesignContext): ProjectInfo => {
  const state = ctx.host.state();
  const project = state.project;
  const canvas = activeCanvasOf(project);
  return {
    id: project.id,
    name: project.name,
    activeCanvasId: project.activeCanvasId,
    createdAt: project.createdAt,
    updatedAt: project.updatedAt,
    canvases: project.canvases.map(canvasSummary),
    components: project.components.map((def) => componentSummary(def, canvas.fontSize)),
    themes: THEMES.map(({ id, name, bg, fg }) => ({ id, name, bg, fg })),
    activeTheme: themeOf(canvas),
    selection: selectionOf(state),
    limits: {
      cols: LIMITS.cols,
      rows: LIMITS.rows,
      fontSize: LIMITS.fontSize,
    },
  };
};

export const projectMethods = [
  defineMethod(
    'project.get',
    '读取项目全景：名称、画布摘要、组件、主题、当前选择与尺寸限制',
    emptySchema,
    (ctx): ProjectInfo => projectInfo(ctx),
  ),

  defineMethod(
    'project.update',
    '重命名项目',
    projectUpdateSchema,
    (ctx, input): ProjectInfo => {
      const name = input.name.trim();
      if (!name) throw new DesignError('invalid-argument', '项目名不能为空');
      ctx.write((draft) => {
        draft.name = name;
      });
      return projectInfo(ctx);
    },
  ),

  defineMethod(
    'theme.list',
    '列出内置主题',
    emptySchema,
    (): ThemeSummary[] => THEMES.map(({ id, name, bg, fg }) => ({ id, name, bg, fg })),
  ),

  defineMethod(
    'theme.get',
    '读取主题调色板；不传 id 时取活动画布的主题',
    themeGetSchema,
    (ctx, input): ThemePalette => {
      const project = ctx.project();
      const id = input.id ?? activeCanvasOf(project).theme;
      const theme = THEMES.find((item) => item.id === id);
      if (!theme) throw new DesignError('theme-not-found', `主题 ${id} 不存在`);
      return { ...theme };
    },
  ),
];
