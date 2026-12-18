import type { Runtime } from '../runtime';
import type { EditorSlice } from '../types';
import { createLayerLifecycle } from './lifecycle';
import { createLayerOrder } from './order';
import { createLayerStyle } from './style';
import type { LayerKeys } from './keys';

// 图层动作按生命周期、层级排序与样式补丁三组展开
export const createLayerActions = (rt: Runtime): EditorSlice<LayerKeys> => ({
  ...createLayerLifecycle(rt),
  ...createLayerOrder(rt),
  ...createLayerStyle(rt),
});
