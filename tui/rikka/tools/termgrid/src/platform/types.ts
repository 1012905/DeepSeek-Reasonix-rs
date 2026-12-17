/** 一条存档：key 是应用内的逻辑名，value 是它的 JSON 文本 */
export interface Storage {
  /** 启动时把本机存档读进内存；之后 read 同步走缓存 */
  hydrate(): Promise<void>;
  /** 原始 JSON 文本；不存在返回 null */
  read(key: string): string | null;
  /** 写入排队，桌面端异步落盘；返回 false 表示同步失败（浏览器配额写满） */
  write(key: string, value: string): boolean;
  remove(key: string): void;
  keys(prefix: string): string[];
  /** 等排队中的写入全部落盘，关窗前调用 */
  flush(): Promise<void>;
  /** 落盘成败通知：false 表示最近一次写入失败 */
  onStatus(listener: (ok: boolean) => void): void;
}

export interface ExportFile {
  /** 含扩展名的文件名 */
  name: string;
  data: Blob;
}

export interface OpenedFile {
  name: string;
  text: string;
}

export interface Platform {
  storage: Storage;
  /** AI 等外部请求用的 fetch：桌面端走 Rust HTTP，浏览器用原生 */
  httpFetch: typeof fetch;
  /** 批量导出：浏览器逐个下载，桌面端单个走保存框、多个选目录；返回是否全部写出 */
  saveFiles(files: ExportFile[]): Promise<boolean>;
  openJsonFile(): Promise<OpenedFile | null>;
  /** 系统剪贴板写文本；返回是否成功 */
  writeClipboard(text: string): Promise<boolean>;
  /** 桌面端收进托盘与托盘退出前落盘；浏览器不注册 */
  onBeforeClose(handler: () => Promise<void>): void;
}
