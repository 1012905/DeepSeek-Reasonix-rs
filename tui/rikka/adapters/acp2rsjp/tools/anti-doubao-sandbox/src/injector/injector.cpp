#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <tlhelp32.h>
#include <stdint.h>
#include <string>
#include <vector>
#include <set>
#include <cstdio>
#include <cwchar>
#include <cstdarg>
#include <strsafe.h>

#include "bad_entry.h"
#include "bad_inject.h"

// MinGW 的 wprintf 在 UTF-8 控制台下会把中文吞成 '?'。
// 控制台走 WriteConsoleW，管道走 UTF-8 字节，两边都正确。
static void Out(const wchar_t* fmt, ...) {
    wchar_t buf[4096];
    va_list ap;

    va_start(ap, fmt);
    StringCchVPrintfW(buf, ARRAYSIZE(buf), fmt, ap);
    va_end(ap);

    HANDLE h = GetStdHandle(STD_OUTPUT_HANDLE);
    if (!h || h == INVALID_HANDLE_VALUE) return;

    if (GetFileType(h) == FILE_TYPE_CHAR) {
        DWORD written = 0;
        WriteConsoleW(h, buf, (DWORD)wcslen(buf), &written, nullptr);
    } else {
        char utf8[8192];
        int n = WideCharToMultiByte(CP_UTF8, 0, buf, -1, utf8, (int)sizeof(utf8), nullptr, nullptr);
        if (n > 0) {
            DWORD written = 0;
            WriteFile(h, utf8, (DWORD)(n - 1), &written, nullptr);
        }
    }
}

// ------------------------------------------------------------------
//  doubao-injector.exe
//
//  通用 DLL 注入器：只接收显式 DLL 路径，不内置任何具体 DLL 名称或预设。
//  一次可以注入一个或多个 DLL；注入什么由调用方（manager / 脚本）决定。
//
//  用法见 Usage()。
// ------------------------------------------------------------------

struct DoubaoProcess {
    DWORD pid;
    std::wstring commandLine;
};

// ------------------------------------------------------------------
//  路径 / 文件工具
// ------------------------------------------------------------------
static bool FileExists(const std::wstring& path) {
    DWORD attr = GetFileAttributesW(path.c_str());
    return attr != INVALID_FILE_ATTRIBUTES && !(attr & FILE_ATTRIBUTE_DIRECTORY);
}

static std::wstring ExeDir() {
    wchar_t buf[32768] = {};
    if (!GetModuleFileNameW(nullptr, buf, 32768)) return L"";
    wchar_t* slash = wcsrchr(buf, L'\\');
    if (slash) *slash = L'\0';
    return buf;
}

static bool ResolveDllPath(const std::wstring& input, std::wstring& out) {
    wchar_t full[32768] = {};

    if (input.find_first_of(L"\\/:") != std::wstring::npos) {
        if (!GetFullPathNameW(input.c_str(), 32768, full, nullptr)) return false;
        out = full;
        if (FileExists(out)) return true;
        Out(L"[-] DLL not found: %ls\n", out.c_str());
        return false;
    }

    out = ExeDir() + L"\\" + input;
    if (FileExists(out)) return true;

    if (GetFullPathNameW(input.c_str(), 32768, full, nullptr)) {
        out = full;
        if (FileExists(out)) return true;
    }

    Out(L"[-] DLL not found: %ls (also tried exe directory)\n", input.c_str());
    return false;
}

// ------------------------------------------------------------------
//  进程枚举
// ------------------------------------------------------------------
// x64 PEB layout: ProcessParameters at 0x20,
// RTL_USER_PROCESS_PARAMETERS.CommandLine at 0x70.
struct ProcessBasicInfo {
    PVOID Reserved1;
    PVOID PebBaseAddress;
    PVOID Reserved2[2];
    ULONG_PTR UniqueProcessId;
    PVOID Reserved3;
};

struct RemoteUnicodeString {
    USHORT Length;
    USHORT MaximumLength;
    ULONG Reserved;
    PWSTR Buffer;
};

static bool ReadRemoteMemory(HANDLE hProc, uint64_t address, void* out, size_t size) {
    SIZE_T copied = 0;
    return ReadProcessMemory(hProc, (LPCVOID)(uintptr_t)address, out, size, &copied) &&
           copied == size;
}

static bool GetProcessCommandLine(DWORD pid, std::wstring& commandLine) {
    HANDLE hProc = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, FALSE, pid);
    if (!hProc) {
        hProc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, FALSE, pid);
    }
    if (!hProc) return false;

    bool ok = false;
    do {
        typedef long(WINAPI* NtQueryInformationProcessFn)(HANDLE, ULONG, PVOID, ULONG, PULONG);
        auto query = (NtQueryInformationProcessFn)GetProcAddress(
            GetModuleHandleW(L"ntdll.dll"), "NtQueryInformationProcess");
        if (!query) break;

        ProcessBasicInfo pbi{};
        ULONG returned = 0;
        if (query(hProc, 0, &pbi, sizeof(pbi), &returned) != 0 || !pbi.PebBaseAddress) break;

        uint64_t params = 0;
        if (!ReadRemoteMemory(hProc, (uint64_t)(uintptr_t)pbi.PebBaseAddress + 0x20,
                              &params, sizeof(params)) ||
            !params)
            break;

        RemoteUnicodeString cmd{};
        if (!ReadRemoteMemory(hProc, params + 0x70, &cmd, sizeof(cmd)) ||
            !cmd.Buffer || cmd.Length < sizeof(wchar_t) || cmd.Length > 0xFFFE ||
            (cmd.Length & 1))
            break;

        std::wstring text(cmd.Length / sizeof(wchar_t), L'\0');
        if (!ReadRemoteMemory(hProc, (uint64_t)(uintptr_t)cmd.Buffer, text.data(), cmd.Length))
            break;

        commandLine = std::move(text);
        ok = true;
    } while (false);

    CloseHandle(hProc);
    return ok;
}

static void EnumerateDoubaos(std::vector<DoubaoProcess>& out) {
    out.clear();
    HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snap == INVALID_HANDLE_VALUE) return;

    PROCESSENTRY32W pe{};
    pe.dwSize = sizeof(pe);
    if (Process32FirstW(snap, &pe)) {
        do {
            if (_wcsicmp(pe.szExeFile, L"doubao.exe") != 0) continue;
            DoubaoProcess p{};
            p.pid = pe.th32ProcessID;
            GetProcessCommandLine(p.pid, p.commandLine);
            out.push_back(std::move(p));
        } while (Process32NextW(snap, &pe));
    }
    CloseHandle(snap);
}

// 最新的 doubao.exe --type=service；all 里保留全部候选用于诊断
static DWORD FindDoubaoService(std::vector<DoubaoProcess>& all) {
    EnumerateDoubaos(all);
    DWORD bestPid = 0;
    for (const auto& p : all) {
        if (p.commandLine.find(L"--type=service") != std::wstring::npos &&
            p.pid > bestPid) {
            bestPid = p.pid;
        }
    }
    return bestPid;
}

static const wchar_t* ProcessType(const std::wstring& cmdLine) {
    if (cmdLine.find(L"--type=service") != std::wstring::npos) return L"service";
    if (cmdLine.find(L"--type=crashpad-handler") != std::wstring::npos) return L"crashpad";
    if (cmdLine.find(L"--type=utility") != std::wstring::npos) return L"utility";
    if (cmdLine.find(L"--type=gpu-process") != std::wstring::npos) return L"gpu";
    return L"front-end";
}

static std::wstring Truncate(const std::wstring& text, size_t limit) {
    if (text.size() <= limit) return text;
    return text.substr(0, limit - 3) + L"...";
}

static void PrintDoubaoCandidates(const std::vector<DoubaoProcess>& all) {
    for (const auto& p : all) {
        std::wstring cmd = p.commandLine.empty() ? L"<command line unavailable>" : p.commandLine;
        Out(L"    pid=%-6lu [%-10ls] %ls\n",
                p.pid, ProcessType(p.commandLine), Truncate(cmd, 160).c_str());
    }
}

static bool ModuleLoaded(DWORD pid, const wchar_t* moduleName) {
    unsigned long long base = 0;
    return BadGetRemoteModuleBase(pid, moduleName, &base) == 0 && base != 0;
}

// ------------------------------------------------------------------
//  入口名解析
// ------------------------------------------------------------------
static bool ResolveEntry(const std::wstring& dllPath, bool propagate,
                         const std::wstring& entryOverride, std::string& outEntry) {
    char name[128] = {};
    char narrow[128] = {};
    const char* candidates[1] = {};

    if (!entryOverride.empty()) {
        WideCharToMultiByte(CP_ACP, 0, entryOverride.c_str(), -1,
                            narrow, sizeof(narrow), nullptr, nullptr);
        candidates[0] = narrow;
        if (BadResolveEntryName(dllPath.c_str(), candidates, 1, name, sizeof(name)) != 0) {
            Out(L"[-] export not found in %ls: %hs\n", dllPath.c_str(), narrow);
            return false;
        }
    } else if (propagate) {
        candidates[0] = ANTI_DOUBAO_ENTRY_PROPAGATE;
        if (BadResolveEntryName(dllPath.c_str(), candidates, 1, name, sizeof(name)) != 0) {
            Out(L"[-] export not found in %ls: %hs\n", dllPath.c_str(), candidates[0]);
            return false;
        }
    } else {
        candidates[0] = ANTI_DOUBAO_ENTRY_START;
        if (BadResolveEntryName(dllPath.c_str(), candidates, 1, name, sizeof(name)) != 0) {
            Out(L"[-] export not found in %ls: %hs\n", dllPath.c_str(), candidates[0]);
            return false;
        }
    }

    outEntry = name;
    return true;
}

// ------------------------------------------------------------------
//  注入
// ------------------------------------------------------------------
static HANDLE OpenTarget(DWORD pid) {
    return OpenProcess(PROCESS_CREATE_THREAD | PROCESS_VM_OPERATION |
                       PROCESS_VM_WRITE | PROCESS_VM_READ |
                       PROCESS_QUERY_INFORMATION,
                       FALSE, pid);
}

static void PrintInjectError(const wchar_t* dllName, int rc, DWORD lastError) {
    switch (rc) {
    case 5:
        Out(L"[-] %ls: remote allocation/write failed (error=%lu)\n", dllName, lastError);
        break;
    case 6:
        Out(L"[-] %ls: LoadLibrary remote thread failed (error=%lu)\n", dllName, lastError);
        break;
    case 7:
        Out(L"[-] %ls: DLL not loaded in target (blocked or bad path)\n", dllName);
        break;
    case 8:
        Out(L"[-] %ls: export not found\n", dllName);
        break;
    case 9:
        Out(L"[-] %ls: entry point returned error %lu\n", dllName, lastError);
        break;
    case 10:
        Out(L"[-] %ls: target is 32-bit (WOW64), x64 DLL cannot load\n", dllName);
        break;
    default:
        Out(L"[-] %ls: inject failed rc=%d error=%lu\n", dllName, rc, lastError);
        break;
    }
}

static int InjectDlls(HANDLE hProc, DWORD pid, const std::vector<std::wstring>& dlls,
                      bool propagate, bool force, const std::wstring& entryOverride) {
    BOOL wow64 = FALSE;
    if (IsWow64Process(hProc, &wow64) && wow64) {
        Out(L"[!] pid=%lu is 32-bit (WOW64), x64 DLL cannot be injected, skipped\n", pid);
        return 0;
    }

    int worst = 0;
    for (const auto& dll : dlls) {
        const wchar_t* baseName = wcsrchr(dll.c_str(), L'\\');
        baseName = baseName ? baseName + 1 : dll.c_str();

        if (!force && ModuleLoaded(pid, baseName)) {
            Out(L"[=] %ls already loaded in pid=%lu, skip (use --force to call entry again)\n",
                    baseName, pid);
            continue;
        }

        std::string entry;
        if (!ResolveEntry(dll, propagate, entryOverride, entry)) {
            if (!worst) worst = 8;
            continue;
        }

        unsigned long long base = 0;
        int rc = BadInjectDll(hProc, pid, dll.c_str(), entry.c_str(), 20000, &base);
        if (rc == 0) {
            Out(L"[+] %ls base: 0x%llX\n", baseName, base);
        } else {
            PrintInjectError(baseName, rc, BadInjectLastError());
            if (!worst) worst = rc;
        }
    }
    return worst;
}

static int InjectPid(DWORD pid, const std::vector<std::wstring>& dlls,
                     bool propagate, bool force, const std::wstring& entryOverride) {
    HANDLE hProc = OpenTarget(pid);
    if (!hProc) {
        Out(L"[-] OpenProcess(%lu) failed, error=%lu\n", pid, GetLastError());
        return 4;
    }
    Out(L"[+] target pid=%lu\n", pid);
    int rc = InjectDlls(hProc, pid, dlls, propagate, force, entryOverride);
    CloseHandle(hProc);
    return rc;
}

// ------------------------------------------------------------------
//  命令行
// ------------------------------------------------------------------
struct Options {
    enum Mode { Spawn, Pid, Auto, All, Watch, List } mode = Spawn;
    bool modeSet = false;
    DWORD pid = 0;
    bool propagate = false;
    bool force = false;
    bool help = false;
    unsigned intervalMs = 1000;
    std::wstring entry;
    std::vector<std::wstring> positional;
};

static void Usage() {
    Out(
        L"doubao-injector.exe —— 通用 DLL 注入器\n"
        L"\n"
        L"用法:\n"
        L"  doubao-injector.exe --pid <PID> <dll> [<dll> ...]\n"
        L"  doubao-injector.exe --auto <dll> [<dll> ...]\n"
        L"  doubao-injector.exe --all <dll> [<dll> ...]\n"
        L"  doubao-injector.exe --watch <dll> [<dll> ...] [--interval <ms>]\n"
        L"  doubao-injector.exe <dll> [<dll> ...] \"<完整命令行>\"\n"
        L"  doubao-injector.exe --list\n"
        L"\n"
        L"目标:\n"
        L"  --pid <PID>              注入已运行的进程\n"
        L"  --auto                   最新的 doubao.exe --type=service\n"
        L"  --all                    所有 doubao.exe\n"
        L"  --watch                  常驻，新出现的 doubao.exe 自动注入（Ctrl+C 停止）\n"
        L"  --list                   只列出 doubao.exe 候选与类型\n"
        L"  <dll> ... \"<命令行>\"     启动新进程，挂起时注入，然后恢复\n"
        L"\n"
        L"DLL:\n"
        L"  显式指定，可给多个；只给文件名时先找 exe 同目录，再找当前目录。\n"
        L"  注入器不内置任何 DLL 名称或预设，注入什么完全由调用方决定。\n"
        L"\n"
        L"选项:\n"
        L"  --propagate              用 *StartPropagate 入口（由 DLL 自己决定是否支持）\n"
        L"  --entry <name>           显式指定导出入口（调试用）\n"
        L"  --force                  目标已加载同名 DLL 时仍调用入口\n"
        L"  --interval <ms>          watch 轮询间隔，默认 1000，最小 100\n"
        L"  -h, --help               显示本帮助\n"
        L"\n"
        L"示例:\n"
        L"  doubao-injector.exe --pid 1234 C:\\path\\a.dll C:\\path\\b.dll\n"
        L"  doubao-injector.exe --all C:\\path\\a.dll\n"
        L"  doubao-injector.exe --watch C:\\path\\a.dll\n"
        L"  doubao-injector.exe --auto C:\\path\\a.dll --propagate\n"
        L"  doubao-injector.exe C:\\path\\a.dll \"cmd.exe /c echo hello\"\n");
}

static bool SetMode(Options& o, Options::Mode mode, const wchar_t* arg) {
    if (o.modeSet && o.mode != mode) {
        Out(L"[-] %ls conflicts with another target mode\n", arg);
        return false;
    }
    o.mode = mode;
    o.modeSet = true;
    return true;
}

static int ListProcesses() {
    std::vector<DoubaoProcess> all;
    EnumerateDoubaos(all);
    if (all.empty()) {
        Out(L"[-] no doubao.exe process found\n");
        return 7;
    }

    Out(L"[+] doubao.exe processes: %u\n", (unsigned)all.size());
    for (const auto& p : all) {
        Out(L"  pid=%-6lu [%-10ls]\n", p.pid, ProcessType(p.commandLine));
        std::wstring cmd = p.commandLine.empty() ? L"<command line unavailable>" : p.commandLine;
        Out(L"      %ls\n", Truncate(cmd, 160).c_str());
    }
    return 0;
}

// ------------------------------------------------------------------
//  watch：常驻，持续给新出现的 doubao.exe 注入
// ------------------------------------------------------------------
static void Stamp() {
    SYSTEMTIME st{};
    GetLocalTime(&st);
    Out(L"[%02u:%02u:%02u] ", st.wHour, st.wMinute, st.wSecond);
}

static int WatchLoop(const std::vector<std::wstring>& dlls, bool propagate, bool force,
                     const std::wstring& entry, unsigned intervalMs) {
    std::set<DWORD> seen;   // 已处理过的 pid，不再重复注入
    unsigned long long total = 0;

    Out(L"[+] watch: interval=%ums, %u dll(s), Ctrl+C to stop\n",
        intervalMs, (unsigned)dlls.size());

    for (;;) {
        std::vector<DoubaoProcess> all;
        EnumerateDoubaos(all);

        std::set<DWORD> alive;
        for (const auto& p : all) {
            alive.insert(p.pid);
            if (seen.count(p.pid)) continue;

            HANDLE hProc = OpenTarget(p.pid);
            if (!hProc) {
                // 多半是刚启动/正在退出，下一轮再试，不记入 seen
                continue;
            }

            seen.insert(p.pid);
            Stamp();
            Out(L"new pid=%lu [%ls]\n", p.pid, ProcessType(p.commandLine));

            int rc = InjectDlls(hProc, p.pid, dlls, propagate, force, entry);
            CloseHandle(hProc);

            if (rc == 0) {
                total++;
                Stamp();
                Out(L"  ok, injected=%llu\n", total);
            } else {
                Stamp();
                Out(L"  failed rc=%d\n", rc);
            }
        }

        // 进程退出后把 pid 从 seen 里移除，防止 pid 复用导致漏注
        for (auto it = seen.begin(); it != seen.end();) {
            if (!alive.count(*it)) it = seen.erase(it);
            else ++it;
        }

        Sleep(intervalMs);
    }
}

int wmain(int argc, wchar_t** argv) {
    Options o;

    for (int i = 1; i < argc; ++i) {
        std::wstring arg = argv[i];

        if (arg == L"--") {
            for (++i; i < argc; ++i) o.positional.emplace_back(argv[i]);
            break;
        } else if (arg == L"--pid") {
            if (i + 1 >= argc) {
                Out(L"[-] --pid needs a PID\n");
                return 2;
            }
            if (!SetMode(o, Options::Pid, arg.c_str())) return 2;
            o.pid = (DWORD)wcstoul(argv[++i], nullptr, 10);
            if (o.pid == 0) {
                Out(L"[-] invalid PID\n");
                return 2;
            }
        } else if (arg == L"--auto") {
            if (!SetMode(o, Options::Auto, arg.c_str())) return 2;
        } else if (arg == L"--all") {
            if (!SetMode(o, Options::All, arg.c_str())) return 2;
        } else if (arg == L"--watch") {
            if (!SetMode(o, Options::Watch, arg.c_str())) return 2;
        } else if (arg == L"--interval") {
            if (i + 1 >= argc) {
                Out(L"[-] --interval needs milliseconds\n");
                return 2;
            }
            unsigned v = (unsigned)wcstoul(argv[++i], nullptr, 10);
            if (v < 100) v = 100;
            o.intervalMs = v;
        } else if (arg == L"--list") {
            if (!SetMode(o, Options::List, arg.c_str())) return 2;
        } else if (arg == L"--propagate") {
            o.propagate = true;
        } else if (arg == L"--force") {
            o.force = true;
        } else if (arg == L"--entry") {
            if (i + 1 >= argc) {
                Out(L"[-] --entry needs a name\n");
                return 2;
            }
            o.entry = argv[++i];
        } else if (arg == L"-h" || arg == L"--help") {
            o.help = true;
        } else if (arg.rfind(L"--", 0) == 0) {
            Out(L"[-] unknown option: %ls\n", arg.c_str());
            return 2;
        } else {
            o.positional.push_back(arg);
        }
    }

    if (o.help) {
        Usage();
        return 0;
    }

    if (o.mode == Options::List) {
        if (!o.positional.empty()) {
            Out(L"[-] --list takes no extra arguments\n");
            return 2;
        }
        return ListProcesses();
    }

    std::vector<std::wstring> dlls;
    std::wstring cmdLine;

    if (o.mode == Options::Pid || o.mode == Options::Auto || o.mode == Options::All ||
        o.mode == Options::Watch) {
        if (o.positional.empty()) {
            Out(L"[-] need at least one explicit DLL path\n");
            Usage();
            return 2;
        }
        for (const auto& arg : o.positional) {
            std::wstring dll;
            if (!ResolveDllPath(arg, dll)) return 3;
            dlls.push_back(dll);
        }
    } else {
        // Spawn：除最后一个参数是命令行外，前面全部是 DLL 路径。
        if (o.positional.size() < 2) {
            Out(L"[-] spawn needs <dll> [<dll> ...] \"<command line>\"\n");
            Usage();
            return 2;
        }
        for (size_t i = 0; i + 1 < o.positional.size(); ++i) {
            std::wstring dll;
            if (!ResolveDllPath(o.positional[i], dll)) return 3;
            dlls.push_back(dll);
        }
        cmdLine = o.positional.back();
    }

    if (o.mode == Options::Pid) {
        return InjectPid(o.pid, dlls, o.propagate, o.force, o.entry);
    }

    if (o.mode == Options::Auto) {
        std::vector<DoubaoProcess> candidates;
        DWORD pid = FindDoubaoService(candidates);
        if (!pid) {
            Out(L"[-] auto: no doubao.exe --type=service process found\n");
            if (!candidates.empty()) {
                Out(L"[!] doubao.exe processes:\n");
                PrintDoubaoCandidates(candidates);
            }
            return 7;
        }
        Out(L"[+] auto: doubao.exe --type=service pid=%lu\n", pid);
        return InjectPid(pid, dlls, o.propagate, o.force, o.entry);
    }

    if (o.mode == Options::All) {
        std::vector<DoubaoProcess> all;
        EnumerateDoubaos(all);
        if (all.empty()) {
            Out(L"[-] no doubao.exe process found\n");
            return 7;
        }

        int worst = 0;
        for (const auto& p : all) {
            HANDLE hProc = OpenTarget(p.pid);
            if (!hProc) {
                Out(L"[-] OpenProcess(%lu) failed, error=%lu\n", p.pid, GetLastError());
                if (!worst) worst = 4;
                continue;
            }
            Out(L"[+] --all: pid=%lu [%ls]\n", p.pid, ProcessType(p.commandLine));
            int rc = InjectDlls(hProc, p.pid, dlls, o.propagate, o.force, o.entry);
            CloseHandle(hProc);
            if (rc && !worst) worst = rc;
        }
        return worst;
    }

    if (o.mode == Options::Watch) {
        return WatchLoop(dlls, o.propagate, o.force, o.entry, o.intervalMs);
    }

    // Spawn：目标进程挂起时注入，避免 MinHook 与线程竞争
    std::vector<wchar_t> mutableCmd(cmdLine.begin(), cmdLine.end());
    mutableCmd.push_back(L'\0');

    STARTUPINFOW si{};
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi{};
    if (!CreateProcessW(nullptr, mutableCmd.data(), nullptr, nullptr, FALSE,
                        CREATE_SUSPENDED, nullptr, nullptr, &si, &pi)) {
        Out(L"[-] CreateProcess failed, error=%lu\n", GetLastError());
        return 4;
    }
    Out(L"[+] target pid=%lu suspended\n", pi.dwProcessId);

    int rc = InjectDlls(pi.hProcess, pi.dwProcessId, dlls, o.propagate, o.force, o.entry);
    if (rc == 0) {
        Out(L"[+] resuming target\n");
        ResumeThread(pi.hThread);
        WaitForSingleObject(pi.hProcess, INFINITE);
        DWORD exitCode = 0;
        GetExitCodeProcess(pi.hProcess, &exitCode);
        Out(L"[+] target exited, exit=%lu\n", exitCode);
    } else {
        Out(L"[-] injection failed, terminating target\n");
        TerminateProcess(pi.hProcess, 1);
    }

    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return rc;
}
