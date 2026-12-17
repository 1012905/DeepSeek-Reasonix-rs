import { BoxSelect, Circle, createLucideIcon, Eraser, MousePointer2, Pencil, Pipette, Spline, Square, Triangle, Type, Waypoints } from 'lucide-react';
import type { LineKind, ShapeKind, ToolId } from '../types';
import { SHAPE_KIND_LABEL } from '../core/shape';
import { LINE_TOOL_LABEL } from '../core/line';

// 直线的图标画成两端带点的斜线段，撑满图标框，与减号 / 分隔区分开
const SegmentIcon = createLucideIcon('Segment', [
  ['line', { x1: '4.5', y1: '19.5', x2: '19.5', y2: '4.5' }],
  ['circle', { cx: '4.5', cy: '19.5', r: '2.5', fill: 'currentColor', stroke: 'none' }],
  ['circle', { cx: '19.5', cy: '4.5', r: '2.5', fill: 'currentColor', stroke: 'none' }],
]);

// 工具图标、名称与快捷键只在此维护，工具栏、选项栏、状态栏与快捷键表共用
export interface ToolMeta {
  id: ToolId;
  label: string;
  key: string;
  icon: typeof MousePointer2;
}

export const TOOLS: ToolMeta[] = [
  { id: 'select', label: '选择', key: 'V', icon: MousePointer2 },
  { id: 'region', label: '矩形选区', key: 'M', icon: BoxSelect },
  { id: 'pencil', label: '画笔', key: 'B', icon: Pencil },
  { id: 'text', label: '文本', key: 'T', icon: Type },
  { id: 'shape', label: '图形', key: 'G', icon: Square },
  { id: 'line', label: '线', key: 'L', icon: SegmentIcon },
  { id: 'eraser', label: '橡皮', key: 'E', icon: Eraser },
  { id: 'picker', label: '吸管', key: 'I', icon: Pipette },
];

export const TOOL_BY_ID = Object.fromEntries(
  TOOLS.map((tool) => [tool.id, tool]),
) as Record<ToolId, ToolMeta>;

export const SHAPE_KIND_ICON: Record<ShapeKind, typeof Square> = {
  rect: Square,
  ellipse: Circle,
  triangle: Triangle,
};

export const LINE_KIND_ICON: Record<LineKind, typeof SegmentIcon> = {
  straight: SegmentIcon,
  polyline: Waypoints,
  bezier: Spline,
};

export const shapeIcon = (kind: ShapeKind): typeof Square => SHAPE_KIND_ICON[kind];

export const lineIcon = (kind: LineKind): typeof SegmentIcon => LINE_KIND_ICON[kind];

export const toolDisplay = (tool: ToolId, shapeKind: ShapeKind, lineKind: LineKind): string => {
  if (tool === 'shape') return `图形 · ${SHAPE_KIND_LABEL[shapeKind]}`;
  if (tool === 'line') return `线 · ${LINE_TOOL_LABEL[lineKind]}`;
  return TOOL_BY_ID[tool].label;
};
