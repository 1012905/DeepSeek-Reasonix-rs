#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <cstdio>
#include <cwchar>

static int Spawn(const wchar_t* exe, const wchar_t* target) {
    wchar_t cmdLine[1024];
    swprintf(cmdLine, 1024, L"\"%ls\" \"%ls\"", exe, target);

    STARTUPINFOW si{};
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi{};
    if (!CreateProcessW(nullptr, cmdLine, nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &pi)) {
        wprintf(L"CreateProcessW failed, err=%lu\n", GetLastError());
        return 1;
    }
    wprintf(L"spawned pid=%lu\n", pi.dwProcessId);
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD exitCode = 0;
    GetExitCodeProcess(pi.hProcess, &exitCode);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return (int)exitCode;
}

int wmain(int argc, wchar_t** argv) {
    SetConsoleOutputCP(CP_UTF8);
    if (argc == 4 && wcscmp(argv[1], L"--spawn") == 0) {
        return Spawn(argv[2], argv[3]);
    }
    if (argc < 2) {
        wprintf(L"usage: anti-doubao-sandbox-testdel.exe <path>\n");
        wprintf(L"       anti-doubao-sandbox-testdel.exe --spawn <exe> <path>\n");
        return 2;
    }
    DWORD before = GetLastError();
    BOOL ok = DeleteFileW(argv[1]);
    DWORD err = GetLastError();
    wprintf(L"DeleteFileW(%ls) -> %ls, err=%lu (before=%lu)\n",
            argv[1], ok ? L"TRUE" : L"FALSE", err, before);
    return ok ? 0 : 1;
}
