#ifndef ANTI_DOUBAO_ENTRY_H
#define ANTI_DOUBAO_ENTRY_H

/*
 * 统一的 DLL 导出入口名。
 *
 * DLL 都导出 AntiDoubaoStart；需要传播的 DLL 另外导出 AntiDoubaoStartPropagate。
 *
 * 注意：这里只约定入口名，不约定任何 DLL 文件名；注入器不需要知道注入的是哪个 DLL。
 */

#define ANTI_DOUBAO_ENTRY_START     "AntiDoubaoStart"
#define ANTI_DOUBAO_ENTRY_PROPAGATE "AntiDoubaoStartPropagate"

#endif /* ANTI_DOUBAO_ENTRY_H */
