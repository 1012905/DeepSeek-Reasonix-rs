#ifndef ANTI_DOUBAO_INJECT_H
#define ANTI_DOUBAO_INJECT_H

#include <windows.h>

#ifdef __cplusplus
extern "C" {
#endif

/*
 * 远程注入原语（注入器 exe 与沙箱 DLL 的传播逻辑共用）。
 *
 * 返回码：
 *   0  成功
 *   5  远程内存分配/写入失败
 *   6  LoadLibrary 远程线程失败
 *   7  目标进程里没找到刚加载的模块（被拦截或路径有问题）
 *   8  本地 DLL 里找不到导出入口
 *   9  入口函数返回了非 0
 *  10  目标是 32 位进程（WOW64），x64 DLL 注不进去
 */
int BadInjectDll(HANDLE hProc, DWORD pid, const wchar_t* dllPath,
                 const char* entryName, DWORD timeoutMs,
                 unsigned long long* outModuleBase);

/* 从本地 DLL 导出表里挑第一个存在的入口名。成功返回 0。 */
int BadResolveEntryName(const wchar_t* dllPath, const char* const* candidates,
                        int candidateCount, char* outName, int outNameSize);

/* 查目标进程某个模块的基址。成功返回 0。 */
int BadGetRemoteModuleBase(DWORD pid, const wchar_t* moduleName,
                           unsigned long long* outBase);

/* 最近一次 BadInjectDll 失败时的 GetLastError / 入口返回值。 */
DWORD BadInjectLastError(void);

#ifdef __cplusplus
}
#endif

#endif /* ANTI_DOUBAO_INJECT_H */
