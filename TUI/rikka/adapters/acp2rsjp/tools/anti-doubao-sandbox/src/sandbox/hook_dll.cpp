#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <strsafe.h>
#include <winternl.h>
#include <tlhelp32.h>
#include <MinHook.h>
#include <stdint.h>
#include <string>

#include "bad_entry.h"
#include "bad_log.h"
#include "bad_inject.h"

// ------------------------------------------------------------------
//  aiep_sbox.dll 用 Microsoft Detours 在 ntdll 层拦截：
//    NtDeleteFile / NtCreateFile / NtSetInformationFile ...
//  入口字节已被改成 E9 xx xx xx xx，MinHook 二次挂钩后
//  trampoline 会跳回 Detours handler（也就是回收站逻辑）。
//  所以这里不调用 original，而是用自建 syscall stub 直接进内核。
// ------------------------------------------------------------------

typedef struct _MY_UNICODE_STRING {
    USHORT Length;
    USHORT MaximumLength;
    PWSTR  Buffer;
} MY_UNICODE_STRING;

typedef struct _MY_OBJECT_ATTRIBUTES {
    ULONG Length;
    HANDLE RootDirectory;
    MY_UNICODE_STRING* ObjectName;
    ULONG Attributes;
    PVOID SecurityDescriptor;
    PVOID SecurityQualityOfService;
} MY_OBJECT_ATTRIBUTES;

typedef MY_OBJECT_ATTRIBUTES* PMY_OBJECT_ATTRIBUTES;

typedef NTSTATUS (NTAPI *NtDeleteFileFn)(PMY_OBJECT_ATTRIBUTES);
typedef ULONG (NTAPI *RtlNtStatusToDosErrorFn)(NTSTATUS);

#define OBJ_CASE_INSENSITIVE_ 0x00000040L
#define STATUS_INVALID_PARAMETER_  ((NTSTATUS)0xC000000DL)
#define STATUS_OBJECT_NAME_INVALID_ ((NTSTATUS)0xC0000033L)
#define STATUS_OBJECT_PATH_INVALID_ ((NTSTATUS)0xC0000039L)
#define STATUS_UNSUCCESSFUL_ ((NTSTATUS)0xC0000001L)

static NtDeleteFileFn g_rawNtDeleteFile = nullptr;
static RtlNtStatusToDosErrorFn g_rtlStatusToDos = nullptr;
static BOOL (WINAPI *g_origDeleteFileW)(LPCWSTR) = nullptr;
static BOOL (WINAPI *g_origDeleteFileA)(LPCSTR) = nullptr;
static NTSTATUS (NTAPI *g_origNtDeleteFile)(PMY_OBJECT_ATTRIBUTES) = nullptr;

typedef BOOL (WINAPI *CreateProcessWFn)(
    LPCWSTR, LPWSTR, LPSECURITY_ATTRIBUTES, LPSECURITY_ATTRIBUTES, BOOL,
    DWORD, LPVOID, LPCWSTR, LPSTARTUPINFOW, LPPROCESS_INFORMATION);
typedef BOOL (WINAPI *CreateProcessAsUserWFn)(
    HANDLE, LPCWSTR, LPWSTR, LPSECURITY_ATTRIBUTES, LPSECURITY_ATTRIBUTES, BOOL,
    DWORD, LPVOID, LPCWSTR, LPSTARTUPINFOW, LPPROCESS_INFORMATION);

static CreateProcessWFn g_origCreateProcessW = nullptr;
static CreateProcessAsUserWFn g_origCreateProcessAsUserW = nullptr;
static wchar_t g_selfPath[32768] = {};
static wchar_t g_selfName[MAX_PATH] = {};
static bool g_propagate = false;

static void LogEvent(const wchar_t* api, const wchar_t* detail, NTSTATUS st);

// ------------------------------------------------------------------
//  PE 工具：从磁盘上的 ntdll.dll 里拿 NtDeleteFile 的 syscall 号
// ------------------------------------------------------------------
static bool ReadWholeFile(const wchar_t* path, std::string& out) {
    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, nullptr,
                           OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (h == INVALID_HANDLE_VALUE) return false;
    LARGE_INTEGER size{};
    if (!GetFileSizeEx(h, &size) || size.QuadPart <= 0 || size.QuadPart > (64LL << 20)) {
        CloseHandle(h);
        return false;
    }
    out.resize((size_t)size.QuadPart);
    DWORD read = 0;
    BOOL ok = ReadFile(h, out.data(), (DWORD)out.size(), &read, nullptr);
    CloseHandle(h);
    return ok && read == out.size();
}

static DWORD RvaToOffset(const std::string& image, DWORD rva) {
    const IMAGE_DOS_HEADER* dos = (const IMAGE_DOS_HEADER*)image.data();
    const IMAGE_NT_HEADERS64* nt =
        (const IMAGE_NT_HEADERS64*)(image.data() + dos->e_lfanew);
    const IMAGE_SECTION_HEADER* sec = IMAGE_FIRST_SECTION(nt);

    // PE 头区：RVA 与文件偏移一致
    if (rva < sec[0].VirtualAddress) return rva;

    for (WORD i = 0; i < nt->FileHeader.NumberOfSections; ++i) {
        DWORD va = sec[i].VirtualAddress;
        DWORD span = sec[i].Misc.VirtualSize > sec[i].SizeOfRawData
                         ? sec[i].Misc.VirtualSize
                         : sec[i].SizeOfRawData;
        if (rva >= va && rva < va + span)
            return sec[i].PointerToRawData + (rva - va);
    }
    return 0;
}

static DWORD GetExportFileOffset(const std::string& image, const char* name) {
    if (image.size() < sizeof(IMAGE_DOS_HEADER)) return 0;
    const IMAGE_DOS_HEADER* dos = (const IMAGE_DOS_HEADER*)image.data();
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew <= 0 ||
        (size_t)dos->e_lfanew + sizeof(IMAGE_NT_HEADERS64) > image.size())
        return 0;
    const IMAGE_NT_HEADERS64* nt =
        (const IMAGE_NT_HEADERS64*)(image.data() + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) return 0;

    const IMAGE_DATA_DIRECTORY& dir =
        nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT];
    if (!dir.VirtualAddress || !dir.Size) return 0;

    DWORD expOff = RvaToOffset(image, dir.VirtualAddress);
    if (!expOff || expOff + sizeof(IMAGE_EXPORT_DIRECTORY) > image.size()) return 0;
    const IMAGE_EXPORT_DIRECTORY* exp =
        (const IMAGE_EXPORT_DIRECTORY*)(image.data() + expOff);

    DWORD namesOff = RvaToOffset(image, exp->AddressOfNames);
    DWORD ordsOff  = RvaToOffset(image, exp->AddressOfNameOrdinals);
    DWORD funcsOff = RvaToOffset(image, exp->AddressOfFunctions);
    if (!namesOff || !ordsOff || !funcsOff) return 0;

    const DWORD* names = (const DWORD*)(image.data() + namesOff);
    const WORD*  ords  = (const WORD*)(image.data() + ordsOff);
    const DWORD* funcs = (const DWORD*)(image.data() + funcsOff);

    for (DWORD i = 0; i < exp->NumberOfNames; ++i) {
        DWORD nameOff = RvaToOffset(image, names[i]);
        if (!nameOff || nameOff >= image.size()) continue;
        if (strcmp((const char*)image.data() + nameOff, name) == 0) {
            if (ords[i] >= exp->NumberOfFunctions) return 0;
            DWORD funcRva = funcs[ords[i]];
            return RvaToOffset(image, funcRva);
        }
    }
    return 0;
}

static DWORD GetSyscallId(const char* funcName) {
    std::string image;
    wchar_t sysDir[MAX_PATH] = {};
    DWORD dirLen = GetSystemDirectoryW(sysDir, MAX_PATH);
    LogEvent(L"ntdll", L"read_begin", 0);
    if (!dirLen || dirLen >= MAX_PATH) {
        LogEvent(L"ntdll", L"system_dir_failed", 0);
        return 0;
    }
    std::wstring dllPath = std::wstring(sysDir) + L"\\ntdll.dll";
    if (!ReadWholeFile(dllPath.c_str(), image)) {
        LogEvent(L"ntdll", L"read_failed", 0);
        return 0;
    }
    LogEvent(L"ntdll", L"read_ok", (NTSTATUS)image.size());
    DWORD off = GetExportFileOffset(image, funcName);
    LogEvent(L"ntdll", L"export_offset", (NTSTATUS)off);
    if (off == 0 || (size_t)off + 8 > image.size()) return 0;

    const uint8_t* p = (const uint8_t*)image.data() + off;
    // x64 stub 前缀：4C 8B D1 (mov r10, rcx) B8 <id32>
    // 后面可能跟 syscall ret，也可能跟 CET 分派检查，不再强校验
    if (p[0] != 0x4C || p[1] != 0x8B || p[2] != 0xD1 || p[3] != 0xB8) return 0;
    DWORD id = *(const DWORD*)(p + 4);
    if (id == 0 || id > 0x2000) return 0;
    return id;
}

static void* BuildSyscallStub(DWORD id) {
    uint8_t* code = (uint8_t*)VirtualAlloc(nullptr, 32, MEM_COMMIT | MEM_RESERVE,
                                           PAGE_READWRITE);
    if (!code) return nullptr;
    code[0] = 0x4C; code[1] = 0x8B; code[2] = 0xD1;  // mov r10, rcx
    code[3] = 0xB8;                                   // mov eax, id
    *(DWORD*)(code + 4) = id;
    code[8] = 0x0F; code[9] = 0x05;                   // syscall
    code[10] = 0xC3;                                  // ret
    FlushInstructionCache(GetCurrentProcess(), code, 16);

    DWORD oldProtect = 0;
    if (!VirtualProtect(code, 32, PAGE_EXECUTE_READ, &oldProtect)) {
        VirtualFree(code, 0, MEM_RELEASE);
        return nullptr;
    }
    return code;
}

// ------------------------------------------------------------------
//  DOS 路径 -> NT 路径
// ------------------------------------------------------------------
static bool MakeNtPath(const std::wstring& in, std::wstring& out) {
    std::wstring p = in;
    for (wchar_t& c : p) if (c == L'/') c = L'\\';

    // \\?\ 前缀表示路径已完整限定，去掉后直接挂到 \??\ 下：
    // C:\... / UNC\server\share\... / Volume{...}\... 都能得到正确的 NT 路径
    if (p.size() > 4 && p.compare(0, 4, L"\\\\?\\") == 0) {
        out = L"\\??\\" + p.substr(4);
        return true;
    }

    if (p.size() >= 2 && p[0] == L'\\' && p[1] == L'\\') {
        out = L"\\??\\UNC\\" + p.substr(2);
        return true;
    }
    if (p.size() >= 2 && p[1] == L':') {
        out = L"\\??\\" + p;
        return true;
    }

    wchar_t full[32768];
    DWORD n = GetFullPathNameW(p.c_str(), 32768, full, nullptr);
    if (n == 0 || n >= 32768) return false;
    std::wstring resolved(full);
    if (resolved.size() >= 2 && resolved[0] == L'\\' && resolved[1] == L'\\')
        out = L"\\??\\UNC\\" + resolved.substr(2);
    else
        out = L"\\??\\" + resolved;
    return true;
}

static NTSTATUS RawDeleteFile(const wchar_t* dosPath) {
    if (!g_rawNtDeleteFile) return STATUS_UNSUCCESSFUL_;
    std::wstring nt;
    if (!MakeNtPath(dosPath, nt)) return STATUS_INVALID_PARAMETER_;

    MY_UNICODE_STRING us{};
    us.Length = (USHORT)(nt.size() * sizeof(wchar_t));
    us.MaximumLength = us.Length;
    us.Buffer = (PWSTR)nt.c_str();

    MY_OBJECT_ATTRIBUTES oa{};
    oa.Length = sizeof(oa);
    oa.ObjectName = &us;
    oa.Attributes = OBJ_CASE_INSENSITIVE_;

    return g_rawNtDeleteFile(&oa);
}

// ------------------------------------------------------------------
//  日志
// ------------------------------------------------------------------
static void LogEvent(const wchar_t* api, const wchar_t* detail, NTSTATUS st) {
    wchar_t message[1024];
    StringCchPrintfW(message, ARRAYSIZE(message), L"%s %s st=0x%08X",
                     api ? api : L"", detail ? detail : L"", (unsigned)st);
    BadLogW(L"sandbox", message);
}

static DWORD StatusToWin32(NTSTATUS st) {
    DWORD err = g_rtlStatusToDos ? (DWORD)g_rtlStatusToDos(st) : 0;
    return err ? err : ERROR_ACCESS_DENIED;
}

// ------------------------------------------------------------------
//  Detours
// ------------------------------------------------------------------
static BOOL WINAPI HookDeleteFileW(LPCWSTR lpFileName) {
    if (!lpFileName) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    NTSTATUS st = RawDeleteFile(lpFileName);
    LogEvent(L"DeleteFileW", lpFileName, st);
    if (st >= 0) return TRUE;

    // 特殊路径（设备路径等）回退原实现，保证语义
    if ((st == STATUS_OBJECT_NAME_INVALID_ || st == STATUS_INVALID_PARAMETER_ ||
         st == STATUS_OBJECT_PATH_INVALID_) && g_origDeleteFileW) {
        return g_origDeleteFileW(lpFileName);
    }

    SetLastError(StatusToWin32(st));
    return FALSE;
}

static BOOL WINAPI HookDeleteFileA(LPCSTR lpFileName) {
    if (!lpFileName) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    wchar_t wide[32768];
    if (!MultiByteToWideChar(CP_ACP, 0, lpFileName, -1, wide, 32768)) {
        SetLastError(ERROR_NO_UNICODE_TRANSLATION);
        return FALSE;
    }
    return HookDeleteFileW(wide);
}

static NTSTATUS NTAPI HookNtDeleteFile(PMY_OBJECT_ATTRIBUTES oa) {
    NTSTATUS st = g_rawNtDeleteFile(oa);
    LogEvent(L"NtDeleteFile", L"(OBJECT_ATTRIBUTES)", st);
    return st;
}

// ------------------------------------------------------------------
//  CreateProcess 传播：子进程创建时自动注入 anti-doubao-sandbox 并继续传播
// ------------------------------------------------------------------
// 沙箱宿主/辅助进程不能注入，否则 sbox 的 host 建立不起来
static bool IsSboxInfrastructure(LPCWSTR app, LPWSTR cmd) {
    wchar_t image[MAX_PATH * 2] = {};
    if (app && *app) {
        lstrcpynW(image, app, MAX_PATH * 2);
    } else if (cmd) {
        const wchar_t* p = cmd;
        while (*p == L' ' || *p == L'\t') ++p;
        size_t i = 0;
        if (*p == L'"') {
            ++p;
            while (*p && *p != L'"' && i < MAX_PATH * 2 - 1) image[i++] = *p++;
        } else {
            while (*p && *p != L' ' && *p != L'\t' && i < MAX_PATH * 2 - 1) image[i++] = *p++;
        }
        image[i] = 0;
    }
    if (!image[0]) return false;

    const wchar_t* base = wcsrchr(image, L'\\');
    base = base ? base + 1 : image;
    if (_wcsicmp(base, L"file_utils_host.exe") == 0) return true;
    if (_wcsicmp(base, L"run_helper.exe") == 0) return true;
    return false;
}

static bool InjectSelfInto(DWORD pid) {
    if (!g_selfPath[0] || !g_selfName[0]) return false;

    HANDLE hProc = OpenProcess(PROCESS_CREATE_THREAD | PROCESS_VM_OPERATION |
                               PROCESS_VM_WRITE | PROCESS_VM_READ |
                               PROCESS_QUERY_INFORMATION,
                               FALSE, pid);
    if (!hProc) {
        wchar_t detail[96];
        wsprintfW(detail, L"child pid=%lu open_failed err=%lu", pid, GetLastError());
        LogEvent(L"propagate", detail, 0);
        return false;
    }

    unsigned long long remoteBase = 0;
    int rc = BadInjectDll(hProc, pid, g_selfPath, ANTI_DOUBAO_ENTRY_PROPAGATE,
                          15000, &remoteBase);
    CloseHandle(hProc);

    if (rc == 0) {
        wchar_t detail[64];
        wsprintfW(detail, L"child pid=%lu", pid);
        LogEvent(L"propagate", detail, 0);
    } else {
        wchar_t detail[96];
        wsprintfW(detail, L"child pid=%lu inject_failed rc=%d err=%lu",
                  pid, rc, (unsigned long)BadInjectLastError());
        LogEvent(L"propagate", detail, 0);
    }
    return rc == 0;
}

static BOOL WINAPI HookCreateProcessW(
    LPCWSTR lpApplicationName, LPWSTR lpCommandLine,
    LPSECURITY_ATTRIBUTES lpProcessAttributes, LPSECURITY_ATTRIBUTES lpThreadAttributes,
    BOOL bInheritHandles, DWORD dwCreationFlags, LPVOID lpEnvironment,
    LPCWSTR lpCurrentDirectory, LPSTARTUPINFOW lpStartupInfo,
    LPPROCESS_INFORMATION lpProcessInformation) {

    bool skipSboxChild = IsSboxInfrastructure(lpApplicationName, lpCommandLine);
    bool addSuspend = g_propagate && lpProcessInformation &&
                      !(dwCreationFlags & CREATE_SUSPENDED);
    DWORD flags = addSuspend ? (dwCreationFlags | CREATE_SUSPENDED) : dwCreationFlags;

    BOOL ok = g_origCreateProcessW
                  ? g_origCreateProcessW(lpApplicationName, lpCommandLine,
                                         lpProcessAttributes, lpThreadAttributes,
                                         bInheritHandles, flags, lpEnvironment,
                                         lpCurrentDirectory, lpStartupInfo,
                                         lpProcessInformation)
                  : FALSE;
    if (ok && g_propagate && lpProcessInformation) {
        if (skipSboxChild) {
            wchar_t detail[64];
            wsprintfW(detail, L"skip_sbox_child pid=%lu", lpProcessInformation->dwProcessId);
            LogEvent(L"propagate", detail, 0);
        } else {
            // 调用方自己传 CREATE_SUSPENDED 时只挂起了主线程，远程线程仍能跑，
            // 所以照常注入，但不替调用方恢复主线程
            InjectSelfInto(lpProcessInformation->dwProcessId);
        }
        if (addSuspend) ResumeThread(lpProcessInformation->hThread);
    }
    return ok;
}

static BOOL WINAPI HookCreateProcessAsUserW(
    HANDLE hToken, LPCWSTR lpApplicationName, LPWSTR lpCommandLine,
    LPSECURITY_ATTRIBUTES lpProcessAttributes, LPSECURITY_ATTRIBUTES lpThreadAttributes,
    BOOL bInheritHandles, DWORD dwCreationFlags, LPVOID lpEnvironment,
    LPCWSTR lpCurrentDirectory, LPSTARTUPINFOW lpStartupInfo,
    LPPROCESS_INFORMATION lpProcessInformation) {

    bool skipSboxChild = IsSboxInfrastructure(lpApplicationName, lpCommandLine);
    bool addSuspend = g_propagate && lpProcessInformation &&
                      !(dwCreationFlags & CREATE_SUSPENDED);
    DWORD flags = addSuspend ? (dwCreationFlags | CREATE_SUSPENDED) : dwCreationFlags;

    BOOL ok = g_origCreateProcessAsUserW
                  ? g_origCreateProcessAsUserW(hToken, lpApplicationName, lpCommandLine,
                                               lpProcessAttributes, lpThreadAttributes,
                                               bInheritHandles, flags, lpEnvironment,
                                               lpCurrentDirectory, lpStartupInfo,
                                               lpProcessInformation)
                  : FALSE;
    if (ok && g_propagate && lpProcessInformation) {
        if (skipSboxChild) {
            wchar_t detail[64];
            wsprintfW(detail, L"skip_sbox_child pid=%lu", lpProcessInformation->dwProcessId);
            LogEvent(L"propagate", detail, 0);
        } else {
            InjectSelfInto(lpProcessInformation->dwProcessId);
        }
        if (addSuspend) ResumeThread(lpProcessInformation->hThread);
    }
    return ok;
}


// ------------------------------------------------------------------
//  导出：注入器在目标进程挂起时调用，避免 MinHook 与线程竞争
// ------------------------------------------------------------------
static int DoBaseInit(void) {
    LogEvent(L"init", L"enter", 0);

    MH_STATUS init = MH_Initialize();
    LogEvent(L"init", L"mh_initialize", (NTSTATUS)init);
    if (init != MH_OK && init != MH_ERROR_ALREADY_INITIALIZED) return 100 + (int)init;

    DWORD syscallId = GetSyscallId("NtDeleteFile");
    LogEvent(L"init", L"syscall_id", (NTSTATUS)syscallId);
    if (syscallId == 0) return 2;

    g_rawNtDeleteFile = (NtDeleteFileFn)BuildSyscallStub(syscallId);
    if (!g_rawNtDeleteFile) return 3;
    LogEvent(L"init", L"stub_built", 1);

    g_rtlStatusToDos = (RtlNtStatusToDosErrorFn)GetProcAddress(
        GetModuleHandleW(L"ntdll.dll"), "RtlNtStatusToDosError");
    LogEvent(L"init", L"rtl_lookup", g_rtlStatusToDos ? 1 : 0);

    MH_STATUS s1 = MH_CreateHookApi(L"kernelbase.dll", "DeleteFileW",
                     (LPVOID)HookDeleteFileW, (LPVOID*)&g_origDeleteFileW);
    LogEvent(L"init", L"hook_DeleteFileW", (NTSTATUS)s1);

    MH_STATUS s2 = MH_CreateHookApi(L"kernelbase.dll", "DeleteFileA",
                     (LPVOID)HookDeleteFileA, (LPVOID*)&g_origDeleteFileA);
    LogEvent(L"init", L"hook_DeleteFileA", (NTSTATUS)s2);

    MH_STATUS s3 = MH_CreateHookApi(L"ntdll.dll", "NtDeleteFile",
                     (LPVOID)HookNtDeleteFile, (LPVOID*)&g_origNtDeleteFile);
    LogEvent(L"init", L"hook_NtDeleteFile", (NTSTATUS)s3);

    MH_STATUS enable = MH_EnableHook(MH_ALL_HOOKS);
    LogEvent(L"init", L"enable", (NTSTATUS)enable);

    // 记录 kernelbase!DeleteFileW 入口字节，确认补丁真的写进去了
    BYTE* delW = (BYTE*)GetProcAddress(GetModuleHandleW(L"kernelbase.dll"), "DeleteFileW");
    if (delW) {
        wchar_t detail[128];
        wsprintfW(detail, L"bytes=%02X %02X %02X %02X %02X %02X %02X %02X",
                  delW[0], delW[1], delW[2], delW[3], delW[4], delW[5], delW[6], delW[7]);
        LogEvent(L"init", detail, 0);
    }

    if (enable != MH_OK) {
        MH_DisableHook(MH_ALL_HOOKS);
        return 200 + (int)enable;
    }

    // Win32 DeleteFileW 与原生 NtDeleteFile 至少接住一个，删除链路才算生效
    if (s1 != MH_OK && s3 != MH_OK) {
        MH_DisableHook(MH_ALL_HOOKS);
        LogEvent(L"init", L"delete_hook_missing", 0);
        return 4;
    }

    return 0;
}

static volatile LONG g_baseOnce = 0;
static int g_baseResult = -1;

static int EnsureBase(void) {
    if (InterlockedCompareExchange(&g_baseOnce, 1, 0) != 0) {
        while (g_baseResult < 0) Sleep(1);
        return g_baseResult;
    }
    g_baseResult = DoBaseInit();
    return g_baseResult;
}

// ------------------------------------------------------------------
//  导出：统一入口
// ------------------------------------------------------------------
extern "C" __declspec(dllexport) DWORD WINAPI AntiDoubaoStart(LPVOID) {
    return (DWORD)EnsureBase();
}

extern "C" __declspec(dllexport) DWORD WINAPI AntiDoubaoStartPropagate(LPVOID) {
    int base = EnsureBase();
    if (base != 0) return (DWORD)base;

    static volatile LONG once = 0;
    if (InterlockedCompareExchange(&once, 1, 0) != 0) return 0;

    LogEvent(L"propagate", L"install", 0);

    MH_STATUS s1 = MH_CreateHookApi(L"kernelbase.dll", "CreateProcessW",
                     (LPVOID)HookCreateProcessW, (LPVOID*)&g_origCreateProcessW);
    LogEvent(L"propagate", L"hook_CreateProcessW", (NTSTATUS)s1);

    MH_STATUS s2 = MH_CreateHookApi(L"kernelbase.dll", "CreateProcessAsUserW",
                     (LPVOID)HookCreateProcessAsUserW, (LPVOID*)&g_origCreateProcessAsUserW);
    if (s2 != MH_OK) {
        s2 = MH_CreateHookApi(L"advapi32.dll", "CreateProcessAsUserW",
                              (LPVOID)HookCreateProcessAsUserW, (LPVOID*)&g_origCreateProcessAsUserW);
    }
    LogEvent(L"propagate", L"hook_CreateProcessAsUserW", (NTSTATUS)s2);

    g_propagate = (s1 == MH_OK);
    MH_STATUS enable = MH_EnableHook(MH_ALL_HOOKS);
    LogEvent(L"propagate", L"enable", (NTSTATUS)enable);

    return (DWORD)((enable == MH_OK && s1 == MH_OK) ? 0 : 300 + (int)enable);
}

static DWORD WINAPI FallbackInitThread(LPVOID) {
    Sleep(150);
    AntiDoubaoStart(nullptr);
    return 0;
}

BOOL WINAPI DllMain(HMODULE hModule, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(hModule);

        if (GetModuleFileNameW(hModule, g_selfPath, 32768)) {
            const wchar_t* slash = wcsrchr(g_selfPath, L'\\');
            lstrcpynW(g_selfName, slash ? slash + 1 : g_selfPath, MAX_PATH);
        }

        CreateThread(nullptr, 0, FallbackInitThread, nullptr, 0, nullptr);
    }
    return TRUE;
}
