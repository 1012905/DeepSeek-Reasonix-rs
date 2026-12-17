import { z } from 'zod';
import type { ColorRefInput } from './types';

// 输入校验：与 registry 的 description 一起构成唯一事实源
// 未知字段直接拒绝，避免模型写错字段名却被静默忽略

const HEX = /^#[0-9a-fA-F]{6}$/;

export const colorRefInputSchema = z.union([
  z.number().int().min(0).max(255),
  z.string().regex(HEX),
]) as unknown as z.ZodType<ColorRefInput>;

export const colorInputSchema = z.union([colorRefInputSchema, z.literal('default')]);

export const cellValueSchema = z.strictObject({
  ch: z.string().min(1).optional(),
  fg: colorInputSchema.optional(),
  bg: colorInputSchema.optional(),
  bold: z.boolean().optional(),
  dim: z.boolean().optional(),
  italic: z.boolean().optional(),
  inverse: z.boolean().optional(),
  conceal: z.boolean().optional(),
  strikethrough: z.boolean().optional(),
  overline: z.boolean().optional(),
  box: z.enum(['none', 'framed', 'encircled']).optional(),
  blink: z.enum(['none', 'slow', 'rapid']).optional(),
  underline: z.enum(['none', 'single', 'double', 'curly', 'dotted', 'dashed']).optional(),
  underlineColor: colorInputSchema.optional(),
  script: z.enum(['none', 'super', 'sub']).optional(),
});

export type CellValueInput = z.infer<typeof cellValueSchema>;

export const attrValueSchema = cellValueSchema.omit({ ch: true });

export const artValueSchema = z.strictObject({
  face: z.enum(['block', 'slant', 'shadow', 'extrude']),
  scale: z.union([z.literal(1), z.literal(2)]).optional(),
  tracking: z.union([z.literal(0), z.literal(1), z.literal(2), z.literal(3)]).optional(),
  lineGap: z.union([z.literal(0), z.literal(1), z.literal(2), z.literal(3)]).optional(),
  fill: colorRefInputSchema.optional(),
  shadowColor: colorInputSchema.optional(),
});

export const pointSchema = z.strictObject({
  x: z.number().int(),
  y: z.number().int(),
});

export const rectSchema = z.strictObject({
  x: z.number().int(),
  y: z.number().int(),
  w: z.number().int(),
  h: z.number().int(),
});

export const strokeVariantSchema = z.enum(['single', 'double', 'round', 'heavy', 'dashed', 'ascii']);

const layerSpecBase = {
  name: z.string().min(1).optional(),
  parentId: z.string().min(1).nullable().optional(),
};

export const rasterSpecSchema = z.strictObject({
  type: z.literal('raster'),
  ...layerSpecBase,
  cells: z.array(z.strictObject({
    x: z.number().int(),
    y: z.number().int(),
    value: cellValueSchema,
  })).optional(),
});

export const textSpecSchema = z.strictObject({
  type: z.literal('text'),
  ...layerSpecBase,
  x: z.number().int(),
  y: z.number().int(),
  text: z.string(),
  w: z.number().int().min(0).optional(),
  align: z.enum(['left', 'center', 'right']).optional(),
  wrap: z.boolean().optional(),
  style: attrValueSchema.optional(),
  art: artValueSchema.nullable().optional(),
});

export const shapeSpecSchema = z.strictObject({
  type: z.literal('shape'),
  ...layerSpecBase,
  kind: z.enum(['rect', 'ellipse', 'triangle']).optional(),
  x: z.number().int(),
  y: z.number().int(),
  w: z.number().int(),
  h: z.number().int(),
  variant: strokeVariantSchema.optional(),
  frame: attrValueSchema.nullable().optional(),
  fill: cellValueSchema.nullable().optional(),
});

export const lineSpecSchema = z.strictObject({
  type: z.literal('line'),
  ...layerSpecBase,
  kind: z.enum(['straight', 'polyline', 'bezier']),
  points: z.array(pointSchema).min(2),
  style: cellValueSchema.optional(),
});

export const layerSpecSchema = z.discriminatedUnion('type', [
  rasterSpecSchema,
  textSpecSchema,
  shapeSpecSchema,
  lineSpecSchema,
]);

export type LayerSpecInput = z.infer<typeof layerSpecSchema>;

export const layerPatchSchema = z.strictObject({
  id: z.string().min(1),
  name: z.string().min(1).optional(),
  visible: z.boolean().optional(),
  locked: z.boolean().optional(),
  x: z.number().int().optional(),
  y: z.number().int().optional(),
  w: z.number().int().optional(),
  h: z.number().int().optional(),
  text: z.string().optional(),
  align: z.enum(['left', 'center', 'right']).optional(),
  wrap: z.boolean().optional(),
  style: cellValueSchema.optional(),
  art: artValueSchema.nullable().optional(),
  kind: z.enum(['rect', 'ellipse', 'triangle']).optional(),
  variant: strokeVariantSchema.optional(),
  frame: attrValueSchema.nullable().optional(),
  fill: cellValueSchema.nullable().optional(),
  points: z.array(pointSchema).optional(),
});

export type LayerPatchInput = z.infer<typeof layerPatchSchema>;

export const projectUpdateSchema = z.strictObject({
  name: z.string().min(1),
});

export const canvasGetSchema = z.strictObject({
  id: z.string().min(1).optional(),
});

export const themeGetSchema = z.strictObject({
  id: z.string().min(1).optional(),
});

export const canvasCreateSchema = z.strictObject({
  name: z.string().min(1).optional(),
  cols: z.number().int().optional(),
  rows: z.number().int().optional(),
  fontSize: z.number().int().optional(),
  theme: z.string().min(1).optional(),
  defaultFg: colorRefInputSchema.optional(),
  activate: z.boolean().optional(),
});

export const canvasUpdateSchema = z.strictObject({
  id: z.string().min(1),
  name: z.string().min(1).optional(),
  cols: z.number().int().optional(),
  rows: z.number().int().optional(),
  fontSize: z.number().int().optional(),
  theme: z.string().min(1).optional(),
  defaultFg: colorRefInputSchema.nullable().optional(),
});

export const canvasIdSchema = z.strictObject({
  id: z.string().min(1),
});

export const layerCreateSchema = z.strictObject({
  canvasId: z.string().min(1).nullable(),
  specs: z.array(layerSpecSchema).min(1),
});

export const layerUpdateSchema = z.strictObject({
  patches: z.array(layerPatchSchema).min(1),
});

export const layerDeleteSchema = z.strictObject({
  ids: z.array(z.string().min(1)).min(1),
});

export const layerMoveSchema = z.strictObject({
  id: z.string().min(1),
  target: z.strictObject({
    parentId: z.string().min(1).nullable(),
    index: z.number().int().min(0).optional(),
  }),
});

export const layerTranslateSchema = z.strictObject({
  ids: z.array(z.string().min(1)).min(1),
  dx: z.number().int(),
  dy: z.number().int(),
});

export const layerGroupSchema = z.strictObject({
  ids: z.array(z.string().min(1)).min(2),
  name: z.string().min(1).optional(),
});

export const layerUngroupSchema = z.strictObject({
  id: z.string().min(1),
});

export const layerDuplicateSchema = z.strictObject({
  id: z.string().min(1),
  offset: pointSchema.optional(),
});

export const layerRasterizeSchema = z.strictObject({
  id: z.string().min(1),
});

export const layerMergeSchema = z.strictObject({
  ids: z.array(z.string().min(1)).min(2),
});

export const layerGetSchema = z.strictObject({
  id: z.string().min(1),
});

export const cellReadSchema = z.strictObject({
  layerId: z.string().min(1),
  rect: rectSchema.optional(),
});

export const cellPaintSchema = z.strictObject({
  layerId: z.string().min(1),
  cells: z.array(z.strictObject({
    x: z.number().int(),
    y: z.number().int(),
    value: cellValueSchema,
  })).min(1),
  mode: z.enum(['merge', 'replace']).optional(),
});

export const cellFillSchema = z.strictObject({
  layerId: z.string().min(1),
  rect: rectSchema,
  value: cellValueSchema,
  mode: z.enum(['merge', 'replace']).optional(),
});

export const cellEraseSchema = z.strictObject({
  layerId: z.string().min(1),
  target: z.strictObject({
    rect: rectSchema.nullable().optional(),
    cells: z.array(pointSchema).optional(),
  }),
  mode: z.enum(['delete', 'clear']).optional(),
});

export const previewSchema = z.strictObject({
  canvasId: z.string().min(1).nullable().optional(),
  options: z.strictObject({
    rect: rectSchema.optional(),
    ruler: z.boolean().optional(),
    styles: z.enum(['none', 'runs']).optional(),
    maxChars: z.number().int().min(100).max(200000).optional(),
    image: z.boolean().optional(),
    scale: z.union([z.literal(1), z.literal(2), z.literal(4)]).optional(),
    transparent: z.boolean().optional(),
    scanlines: z.boolean().optional(),
  }).optional(),
});

export const componentSaveSchema = z.strictObject({
  name: z.string().min(1).optional(),
  canvasId: z.string().min(1).nullable().optional(),
  layerIds: z.array(z.string().min(1)).min(1),
});

export const componentInsertSchema = z.strictObject({
  id: z.string().min(1),
  canvasId: z.string().min(1).nullable().optional(),
  x: z.number().int().optional(),
  y: z.number().int().optional(),
  parentId: z.string().min(1).nullable().optional(),
});

export const componentIdSchema = z.strictObject({
  id: z.string().min(1),
});

export const selectionSetSchema = z.strictObject({
  canvasId: z.string().min(1).nullable().optional(),
  layerIds: z.array(z.string().min(1)).optional(),
  activeLayerId: z.string().min(1).nullable().optional(),
  region: rectSchema.nullable().optional(),
});

export const emptySchema = z.strictObject({});
