import type { DesignMethod } from './define';
import { indexMethods } from './define';
import { projectMethods } from './methods/project';
import { canvasMethods } from './methods/canvas';
import { layerMethods } from './methods/layer';
import { cellMethods } from './methods/cell';
import { componentMethods } from './methods/component';
import { selectionMethods } from './methods/selection';
import { previewMethods } from './methods/preview';

export const DESIGN_METHODS: DesignMethod[] = [
  ...projectMethods,
  ...canvasMethods,
  ...layerMethods,
  ...cellMethods,
  ...previewMethods,
  ...componentMethods,
  ...selectionMethods,
];

export const DESIGN_METHODS_BY_PATH = indexMethods(DESIGN_METHODS);
