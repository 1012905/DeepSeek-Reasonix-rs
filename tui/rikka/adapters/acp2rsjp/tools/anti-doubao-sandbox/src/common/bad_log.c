#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <strsafe.h>
#include <stdio.h>
#include <string.h>
#include "bad_log.h"

static SRWLOCK g_log_lock = SRWLOCK_INIT;

static void ResolveLogPath(wchar_t* out, int out_count)
{
    DWORD n;

    out[0] = L'\0';
    n = GetEnvironmentVariableW(L"ANTI_DOUBAO_LOG", out, (DWORD)out_count);
    if (n > 0 && n < (DWORD)out_count) return;

    {
        wchar_t tmp[32768];
        DWORD t = GetTempPathW(32768, tmp);
        if (t == 0 || t >= 32768) {
            out[0] = L'\0';
            return;
        }
        StringCchCopyW(out, (size_t)out_count, tmp);
        StringCchCatW(out, (size_t)out_count, L"anti-doubao.log");
    }
}

static void WriteUtf8(const wchar_t* path, const char* text, int len)
{
    HANDLE h;

    if (!path[0] || !text || len <= 0) return;

    h = CreateFileW(path, FILE_APPEND_DATA,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return;

    {
        DWORD written = 0;
        WriteFile(h, text, (DWORD)len, &written, NULL);
    }
    CloseHandle(h);
}

static void WriteLine(const wchar_t* path, const wchar_t* component, const wchar_t* message)
{
    wchar_t wide[4096];
    char utf8[12288];
    int n;
    SYSTEMTIME st;

    GetLocalTime(&st);
    StringCchPrintfW(wide, 4096,
        L"[%04u-%02u-%02u %02u:%02u:%02u.%03u][pid %lu][%s] %s\r\n",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds,
        (unsigned long)GetCurrentProcessId(),
        component ? component : L"?",
        message ? message : L"");

    n = WideCharToMultiByte(CP_UTF8, 0, wide, -1, utf8, (int)sizeof(utf8), NULL, NULL);
    if (n <= 0) return;

    AcquireSRWLockExclusive(&g_log_lock);
    WriteUtf8(path, utf8, n - 1);
    ReleaseSRWLockExclusive(&g_log_lock);
}

void BadLogW(const wchar_t* component, const wchar_t* message)
{
    wchar_t path[32768];
    ResolveLogPath(path, 32768);
    WriteLine(path, component, message);
}

void BadLogA(const char* component, const char* message)
{
    wchar_t path[32768];
    wchar_t wmsg[2048];
    wchar_t wcomp[64];

    if (!MultiByteToWideChar(CP_ACP, 0, component ? component : "?", -1, wcomp, 64))
        wcomp[0] = L'?';

    ResolveLogPath(path, 32768);

    if (!MultiByteToWideChar(CP_ACP, 0, message ? message : "", -1, wmsg, 2048))
        wmsg[0] = L'\0';

    WriteLine(path, wcomp, wmsg);
}
