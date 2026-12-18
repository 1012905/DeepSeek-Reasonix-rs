/**
 * 技能根挂载：把目录写进 opencode 全局配置的 `skills` 数组。
 *
 * opencode 没有"注册一个技能根"的运行时接口，只能改配置；配置目录被 watch，
 * 写盘后服务自己重扫，`SKILL.md` 随后按正常热加载生效。
 *
 * 技能根是全局的（前端清单跨项目共用），所以只读、只写全局那一层。把各层
 * 声明合并后再整份写回全局，会把项目层的根复制到别的项目；卸载时也会因为
 * 别的层还声明着它，reload 断言永远等不到它消失。
 */
import path from "node:path";
import type { OpenCodeClient } from "@opencode/client";
import {
  applyConfigEdits,
  globalConfigFile,
  readConfigText,
  readConfigView,
  restoreConfigText,
  samePath,
  serializeConfigWrites,
  waitForConfig,
  writeConfigText,
  type ConfigDocument,
  type Location,
} from "./config-store.js";

/** 是否落在某个根下：按目录边界比，避免 `a/b` 命中 `a/bc` */
export function isUnder(target: string, root: string): boolean {
  const resolved = path.resolve(target);
  const base = path.resolve(root);
  const [left, right] =
    process.platform === "win32"
      ? [resolved.toLowerCase(), base.toLowerCase()]
      : [resolved, base];
  return left === right || left.startsWith(right.endsWith(path.sep) ? right : right + path.sep);
}

/** 只取全局文档自己声明的根；别的层的声明不归这里管 */
function globalRoots(documents: readonly ConfigDocument[], file: string): string[] {
  const document = documents.find((entry) => samePath(entry.path, file));
  return [...(document?.info?.skills ?? [])];
}

/** 挂载或注销一个根；同一状态重放是空操作 */
export async function mountRoot(
  client: OpenCodeClient,
  location: Location,
  target: string,
  mounted: boolean,
): Promise<void> {
  await serializeConfigWrites(async () => {
    const view = await readConfigView(client, location);
    const file = await globalConfigFile(view.globalDirectory);
    const current = globalRoots(view.documents, file);
    const present = current.includes(target);
    if (present === mounted) return;

    const next = mounted ? [...current, target] : current.filter((root) => root !== target);
    const original = await readConfigText(file);
    // 没有配置文件时从一个空文档起步；写入本身会建目录
    const base = original?.text ?? "{}";
    const text = applyConfigEdits(base, [
      // 空数组等于没声明，直接删键更干净
      { path: ["skills"], value: next.length === 0 ? undefined : next },
    ]);
    await writeConfigText(file, text, original);
    try {
      await waitForConfig(client, location, (reloaded) => {
        return globalRoots(reloaded.documents, file).includes(target) === mounted;
      });
    } catch (error) {
      await restoreConfigText(file, original);
      throw error;
    }
  });
}
