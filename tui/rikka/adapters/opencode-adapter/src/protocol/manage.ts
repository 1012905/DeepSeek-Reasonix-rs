import type { ModelSpec } from "./payloads.js";

/**
 * 管理面模型：比选择器用的 `ModelSpec` 多上下文、输出上限与输入类型。
 * 字段名与 `crates/model/src/session.rs` 的 `ModelSpec` 对齐，空值省略。
 */
export interface ManageModelSpec extends ModelSpec {
  context_window?: number;
  max_output_tokens?: number;
  input?: string[];
}

/** 协议类型的可选项；`id` 是适配器侧取值 */
export interface ProtocolChoice {
  id: string;
  label: string;
}

/** 供应商级字段是否可编辑 */
export interface ProviderFields {
  label: boolean;
  protocol: boolean;
  base_url: boolean;
  headers: boolean;
  /** 密钥只支持写入；读取状态看 `ProviderSpec.has_key` */
  api_key: boolean;
}

/** 模型级字段是否可编辑 */
export interface ModelFields {
  label: boolean;
  context_window: boolean;
  max_output_tokens: boolean;
  input: boolean;
  efforts: boolean;
}

/** 模型目录的管理面 */
export interface ModelSupport {
  create: boolean;
  update: boolean;
  remove: boolean;
  /** 能否从端点拉取候选模型 */
  fetch: boolean;
  fields: ModelFields;
}

/** 供应商目录的管理面 */
export interface ProviderSupport {
  create: boolean;
  update: boolean;
  remove: boolean;
  /** 能否用草稿参数探测端点并返回候选模型 */
  probe: boolean;
  fields: ProviderFields;
  models: ModelSupport;
  protocols: ProtocolChoice[];
}

/** 当前适配器支持的管理形态 */
export interface ManageSupport {
  provider?: ProviderSupport;
  models: ModelSupport;
}

/** 一个供应商及其模型目录；`id` 是适配器侧的稳定标识，编辑时不可改 */
export interface ProviderSpec {
  id: string;
  /** 对外显示名；空串表示沿用适配器默认 */
  label?: string;
  protocol?: string;
  base_url?: string;
  headers?: Record<string, string>;
  /** 适配器是否已持有该供应商的密钥；读取永不回传密钥本身 */
  has_key: boolean;
  editable: boolean;
  removable: boolean;
  models: ManageModelSpec[];
}

export interface ProvidersListResult {
  providers: ProviderSpec[];
}

/** `provider.save`：`id` 已存在时修改，否则新建；`api_key` 只写不回读 */
export interface ProviderSaveParams {
  provider: ProviderSpec;
  api_key?: string;
}

export interface ProviderSaveResult {
  provider: ProviderSpec;
}

export interface ProviderRemoveParams {
  id: string;
}

/** `provider.probe` 的结果：探测只产出候选，不落配置 */
export interface ProviderProbeParams {
  /** 已保存的供应商 id；适配器可据此复用凭据 */
  provider?: string;
  protocol?: string;
  base_url: string;
  headers?: Record<string, string>;
  /** 探测用的草稿密钥；缺省时复用已保存密钥或无密钥探测 */
  api_key?: string;
}

export interface ProviderProbeResult {
  /** 探测推荐的协议；`protocols` 是同一端点可能接受的其它选择 */
  protocol?: string;
  protocols?: string[];
  /** 端点归一化后的地址；缺省表示沿用请求里的地址 */
  base_url?: string;
  models: ManageModelSpec[];
  warnings?: string[];
}
