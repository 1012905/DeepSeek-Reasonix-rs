// 图层动作的键分组，索引与各分组共用
export type LayerLifecycleKeys =
  | 'addRasterLayer'
  | 'ensureRaster'
  | 'deleteLayer'
  | 'deleteSelected'
  | 'mergeLayers'
  | 'groupSelection'
  | 'ungroupSelected'
  | 'duplicateLayer'
  | 'duplicateSelection'
  | 'duplicateSelectionLive'
  | 'toggleVisible'
  | 'toggleLock'
  | 'renameLayer'
  | 'rasterizeLayer'
  | 'addLayerFromRect'
  | 'addLineLayer';

export type LayerOrderKeys =
  | 'moveLayerOrder'
  | 'reorderLayer'
  | 'bringToFront'
  | 'sendToBack';

export type LayerStyleKeys =
  | 'patchLayer'
  | 'patchLayerLive'
  | 'patchStyle'
  | 'patchRasterStyle';

export type LayerKeys = LayerLifecycleKeys | LayerOrderKeys | LayerStyleKeys;
