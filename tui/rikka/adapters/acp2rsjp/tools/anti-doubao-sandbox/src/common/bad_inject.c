#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <tlhelp32.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "bad_inject.h"

static DWORD g_lastError = 0;

DWORD BadInjectLastError(void)
{
    return g_lastError;
}

static unsigned char* ReadFileImage(const wchar_t* path, DWORD* outSize)
{
    HANDLE h;
    LARGE_INTEGER size;
    unsigned char* data;
    DWORD read = 0;

    *outSize = 0;
    h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL,
                    OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return NULL;

    if (!GetFileSizeEx(h, &size) || size.QuadPart <= 0 || size.QuadPart > (64LL << 20)) {
        CloseHandle(h);
        return NULL;
    }

    data = (unsigned char*)malloc((size_t)size.QuadPart);
    if (!data) {
        CloseHandle(h);
        return NULL;
    }

    if (!ReadFile(h, data, (DWORD)size.QuadPart, &read, NULL) ||
        read != (DWORD)size.QuadPart) {
        free(data);
        CloseHandle(h);
        return NULL;
    }

    CloseHandle(h);
    *outSize = (DWORD)size.QuadPart;
    return data;
}

static DWORD RvaToOffset(const unsigned char* image, DWORD imageSize, DWORD rva)
{
    const IMAGE_DOS_HEADER* dos = (const IMAGE_DOS_HEADER*)image;
    const IMAGE_NT_HEADERS64* nt;
    const IMAGE_SECTION_HEADER* sec;
    WORD i;

    if (imageSize < sizeof(IMAGE_DOS_HEADER) || dos->e_magic != IMAGE_DOS_SIGNATURE)
        return 0;
    if (dos->e_lfanew <= 0 ||
        (DWORD)dos->e_lfanew + sizeof(IMAGE_NT_HEADERS64) > imageSize)
        return 0;

    nt = (const IMAGE_NT_HEADERS64*)(image + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) return 0;

    sec = IMAGE_FIRST_SECTION(nt);
    if (rva < sec[0].VirtualAddress) return rva;

    for (i = 0; i < nt->FileHeader.NumberOfSections; ++i) {
        DWORD va = sec[i].VirtualAddress;
        DWORD span = sec[i].Misc.VirtualSize > sec[i].SizeOfRawData
                         ? sec[i].Misc.VirtualSize
                         : sec[i].SizeOfRawData;
        if (rva >= va && rva < va + span)
            return sec[i].PointerToRawData + (rva - va);
    }
    return 0;
}

static DWORD GetExportRva(const unsigned char* image, DWORD imageSize, const char* name)
{
    const IMAGE_DOS_HEADER* dos;
    const IMAGE_NT_HEADERS64* nt;
    const IMAGE_DATA_DIRECTORY* dir;
    const IMAGE_EXPORT_DIRECTORY* exp;
    DWORD expOff, namesOff, ordsOff, funcsOff;
    const DWORD* names;
    const WORD* ords;
    const DWORD* funcs;
    DWORD i;

    if (imageSize < sizeof(IMAGE_DOS_HEADER)) return 0;
    dos = (const IMAGE_DOS_HEADER*)image;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew <= 0 ||
        (DWORD)dos->e_lfanew + sizeof(IMAGE_NT_HEADERS64) > imageSize)
        return 0;

    nt = (const IMAGE_NT_HEADERS64*)(image + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) return 0;

    dir = &nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT];
    if (!dir->VirtualAddress || !dir->Size) return 0;

    expOff = RvaToOffset(image, imageSize, dir->VirtualAddress);
    if (!expOff || expOff + sizeof(IMAGE_EXPORT_DIRECTORY) > imageSize) return 0;
    exp = (const IMAGE_EXPORT_DIRECTORY*)(image + expOff);

    namesOff = RvaToOffset(image, imageSize, exp->AddressOfNames);
    ordsOff  = RvaToOffset(image, imageSize, exp->AddressOfNameOrdinals);
    funcsOff = RvaToOffset(image, imageSize, exp->AddressOfFunctions);
    if (!namesOff || !ordsOff || !funcsOff) return 0;

    names = (const DWORD*)(image + namesOff);
    ords  = (const WORD*)(image + ordsOff);
    funcs = (const DWORD*)(image + funcsOff);

    for (i = 0; i < exp->NumberOfNames; ++i) {
        DWORD nameOff = RvaToOffset(image, imageSize, names[i]);
        if (!nameOff || nameOff >= imageSize) continue;
        if (strcmp((const char*)image + nameOff, name) == 0) {
            if (ords[i] >= exp->NumberOfFunctions) return 0;
            return funcs[ords[i]];
        }
    }
    return 0;
}

int BadGetRemoteModuleBase(DWORD pid, const wchar_t* moduleName,
                           unsigned long long* outBase)
{
    HANDLE snap;
    MODULEENTRY32W me;
    int rc = 7;

    if (!outBase || !moduleName) return 7;
    *outBase = 0;

    snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
    if (snap == INVALID_HANDLE_VALUE) {
        g_lastError = GetLastError();
        return 7;
    }

    me.dwSize = sizeof(me);
    if (Module32FirstW(snap, &me)) {
        do {
            if (_wcsicmp(me.szModule, moduleName) == 0) {
                *outBase = (unsigned long long)(uintptr_t)me.modBaseAddr;
                rc = 0;
                break;
            }
        } while (Module32NextW(snap, &me));
    }

    CloseHandle(snap);
    if (rc != 0) g_lastError = ERROR_MOD_NOT_FOUND;
    return rc;
}

int BadResolveEntryName(const wchar_t* dllPath, const char* const* candidates,
                        int candidateCount, char* outName, int outNameSize)
{
    unsigned char* image;
    DWORD imageSize = 0;
    int i, found = 0;

    if (!outName || outNameSize <= 0) return 8;
    outName[0] = '\0';
    if (!dllPath || !candidates || candidateCount <= 0) return 8;

    image = ReadFileImage(dllPath, &imageSize);
    if (!image) {
        g_lastError = ERROR_FILE_NOT_FOUND;
        return 8;
    }

    for (i = 0; i < candidateCount; ++i) {
        if (!candidates[i]) continue;
        if (GetExportRva(image, imageSize, candidates[i]) != 0) {
            strncpy(outName, candidates[i], (size_t)outNameSize - 1);
            outName[outNameSize - 1] = '\0';
            found = 1;
            break;
        }
    }

    free(image);
    if (!found) g_lastError = ERROR_PROC_NOT_FOUND;
    return found ? 0 : 8;
}

int BadInjectDll(HANDLE hProc, DWORD pid, const wchar_t* dllPath,
                 const char* entryName, DWORD timeoutMs,
                 unsigned long long* outModuleBase)
{
    BOOL wow64 = FALSE;
    void* remoteMem = NULL;
    HANDLE thread = NULL;
    int ret = 0;
    int remoteMemInUse = 0;
    const wchar_t* baseName;
    unsigned long long moduleBase = 0;
    unsigned char* image = NULL;
    DWORD imageSize = 0;
    DWORD exportRva;
    SIZE_T pathBytes;

    g_lastError = 0;
    if (outModuleBase) *outModuleBase = 0;

    if (!hProc || !dllPath || !dllPath[0] || !entryName) {
        g_lastError = ERROR_INVALID_PARAMETER;
        return 5;
    }

    if (IsWow64Process(hProc, &wow64) && wow64) {
        g_lastError = ERROR_NOT_SUPPORTED;
        return 10;
    }

    pathBytes = (wcslen(dllPath) + 1) * sizeof(wchar_t);
    remoteMem = VirtualAllocEx(hProc, NULL, pathBytes,
                               MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!remoteMem) {
        g_lastError = GetLastError();
        return 5;
    }

    do {
        if (!WriteProcessMemory(hProc, remoteMem, dllPath, pathBytes, NULL)) {
            g_lastError = GetLastError();
            ret = 5;
            break;
        }

        thread = CreateRemoteThread(
            hProc, NULL, 0,
            (LPTHREAD_START_ROUTINE)GetProcAddress(GetModuleHandleW(L"kernel32.dll"),
                                                   "LoadLibraryW"),
            remoteMem, 0, NULL);
        if (!thread) {
            g_lastError = GetLastError();
            ret = 6;
            break;
        }
        if (WaitForSingleObject(thread, timeoutMs ? timeoutMs : 20000) != WAIT_OBJECT_0) {
            /* 远端 LoadLibrary 还没读完路径，缓冲不能释放 */
            remoteMemInUse = 1;
            ret = 6;
            break;
        }
        CloseHandle(thread);
        thread = NULL;

        baseName = wcsrchr(dllPath, L'\\');
        baseName = baseName ? baseName + 1 : dllPath;

        if (BadGetRemoteModuleBase(pid, baseName, &moduleBase) != 0 || !moduleBase) {
            ret = 7;
            break;
        }

        image = ReadFileImage(dllPath, &imageSize);
        if (!image) {
            ret = 8;
            break;
        }

        exportRva = GetExportRva(image, imageSize, entryName);
        if (!exportRva) {
            g_lastError = ERROR_PROC_NOT_FOUND;
            ret = 8;
            break;
        }

        thread = CreateRemoteThread(
            hProc, NULL, 0,
            (LPTHREAD_START_ROUTINE)(uintptr_t)(moduleBase + exportRva),
            NULL, 0, NULL);
        if (!thread) {
            g_lastError = GetLastError();
            ret = 9;
            break;
        }
        if (WaitForSingleObject(thread, timeoutMs ? timeoutMs : 20000) != WAIT_OBJECT_0) {
            ret = 9;
            break;
        }

        {
            DWORD startResult = 1;
            GetExitCodeThread(thread, &startResult);
            if (startResult != 0) {
                g_lastError = startResult;
                ret = 9;
                break;
            }
        }

        if (outModuleBase) *outModuleBase = moduleBase;
    } while (0);

    if (thread) CloseHandle(thread);
    if (image) free(image);
    if (remoteMem && !remoteMemInUse)
        VirtualFreeEx(hProc, remoteMem, 0, MEM_RELEASE);

    return ret;
}
