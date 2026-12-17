#ifndef ANTI_DOUBAO_LOG_H
#define ANTI_DOUBAO_LOG_H

#include <windows.h>

#ifdef __cplusplus
extern "C" {
#endif

/*
 * 统一日志：一行一条，追加写入。
 *
 * 路径：环境变量 ANTI_DOUBAO_LOG；未设置时用 %TEMP%\anti-doubao.log。
 * 格式： [YYYY-MM-DD HH:MM:SS.mmm][pid N][component] message
 *
 * 每次写入只做一次 WriteFile，多进程同时追加时不会半行交错。
 */
void BadLogW(const wchar_t* component, const wchar_t* message);
void BadLogA(const char* component, const char* message);

#ifdef __cplusplus
}
#endif

#endif /* ANTI_DOUBAO_LOG_H */
