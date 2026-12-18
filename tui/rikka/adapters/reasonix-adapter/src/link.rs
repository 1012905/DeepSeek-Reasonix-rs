//! 与 Studio GUI（Electron / Tauri）共用一份 Reasonix home 时的连接发现。
//!
//! GUI 运行时 token 只存在于它的进程内存里。两种 shell 都直接 spawn
//! `reasonix-studio-host.exe`，因此从 host 的父进程取监听端口与 64-hex 候选，
//! 再用 `/runtimes` 逐个验证；GUI 不在时由适配器自己 spawn host。
//! 适配器（本进程与其他实例）spawn 的 host 不是 shell，否则两个实例会互相
//! 把对方当成 GUI。

use crate::host::Endpoint;

/// GUI 主进程名：Electron 与 Tauri 的打包产物都用 productName，Tauri 的
/// cargo 开发构建用 crate 名。只用于 shell 尚未 spawn host 的让位窗口；
/// hook 本身按 host 的父进程定位 shell，不依赖这里的名字。
const GUI_NAMES: [&str; 2] = ["reasonix studio.exe", "reasonix-studio.exe"];

pub use imp::{gui_present, hook, host_present};
#[cfg(not(windows))]
mod imp {
    use super::Endpoint;

    /// 非 Windows 平台没有进程内存扫描，无法判断 Studio 是否在运行。
    pub fn gui_present() -> bool {
        false
    }

    /// 非 Windows 平台没有可探测的 GUI host。
    pub fn host_present() -> bool {
        false
    }

    /// 非 Windows 平台无法 hook 运行中的 GUI host。
    pub async fn hook() -> Result<Endpoint, String> {
        Err("hooking a running Studio host is only supported on Windows".into())
    }
}

#[cfg(windows)]
mod imp {
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_void;
    use std::time::Duration;

    use reqwest::header::{COOKIE, HOST, ORIGIN};
    use zeroize::Zeroizing;

    use super::{Endpoint, GUI_NAMES};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP_STATE_LISTEN, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_MAPPED, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
        PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY,
        PAGE_READWRITE, PAGE_WRITECOPY, VirtualQueryEx,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    /// 每次交给 `ReadProcessMemory` 的块大小。
    const CHUNK_SIZE: usize = 8 * 1024 * 1024;
    /// 大块读取失败后改按页探测的粒度。
    const PAGE_SIZE: usize = 0x1000;
    /// 可读且不含保护位的页。
    const READABLE: u32 = PAGE_READONLY
        | PAGE_READWRITE
        | PAGE_WRITECOPY
        | PAGE_EXECUTE_READ
        | PAGE_EXECUTE_READWRITE
        | PAGE_EXECUTE_WRITECOPY;
    /// 单个进程最多验证多少个候选：进程里有大量无关的 64-hex 串。
    const MAX_CANDIDATES: usize = 512;
    /// 探活请求超时。
    const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

    const TOKEN_COOKIE: &str = "reasonix_token";
    const HOST_NAME: &str = "reasonix-studio-host.exe";
    /// 适配器进程名：它 spawn 的 host 属于本进程族，不是 Studio 的 shell。
    const ADAPTER_NAME: &str = "reasonix-adapter.exe";

    #[derive(Debug)]
    struct ProcessInfo {
        pid: u32,
        parent_pid: u32,
        name: String,
    }

    struct Scan {
        host_pid: u32,
        ports: Vec<u16>,
        tokens: Vec<String>,
    }

    /// Studio 是否在运行：已知 GUI 进程存在，或存在任一非适配器 spawn 的 host。
    pub fn gui_present() -> bool {
        processes()
            .map(|processes| gui_present_in(&processes, std::process::id()))
            .unwrap_or(false)
    }

    /// 是否存在非适配器 spawn 的 host。Electron 的 GPU/renderer 等 helper
    /// 与主进程同名，GUI 退出过程中会残留几秒；判断“GUI 的 host 还在不在”
    /// 不能只看进程名，要看 host 的父进程。
    pub fn host_present() -> bool {
        processes()
            .map(|processes| !shell_targets(&processes, std::process::id()).is_empty())
            .unwrap_or(false)
    }

    fn gui_present_in(processes: &[ProcessInfo], self_pid: u32) -> bool {
        processes.iter().any(|process| is_gui_name(&process.name))
            || !shell_targets(processes, self_pid).is_empty()
    }

    fn is_gui_name(name: &str) -> bool {
        GUI_NAMES.iter().any(|gui| name.eq_ignore_ascii_case(gui))
    }

    /// 找运行中的 GUI host 并验证出一组可用的 origin/token。
    pub async fn hook() -> Result<Endpoint, String> {
        let scan = tokio::task::spawn_blocking(scan_targets)
            .await
            .map_err(|error| format!("token scan task failed: {error}"))??;
        if scan.is_empty() {
            return Err("no running Reasonix Studio host found".into());
        }

        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(PROBE_TIMEOUT)
            .build()
            .map_err(|error| format!("probe client: {error}"))?;
        for target in scan {
            for port in target.ports {
                let origin = format!("http://127.0.0.1:{port}");
                for token in &target.tokens {
                    if validate(&http, &origin, token).await {
                        return Ok(Endpoint {
                            origin,
                            token: Zeroizing::new(token.clone()),
                            pid: Some(target.host_pid),
                        });
                    }
                }
            }
        }
        Err("no token candidate validated against Reasonix Studio".into())
    }

    /// 采集每个 shell 的 host 端口与 shell 主进程内存里的 64-hex 候选。
    /// Electron（Node 主进程）与 Tauri（Rust 主进程）都直接 spawn host，
    /// 所以以 host 的父进程为准，不依赖 shell 自己的可执行文件名。
    fn scan_targets() -> Result<Vec<Scan>, String> {
        let processes = processes()?;
        let mut scans = Vec::new();
        for (shell_pid, host_pids) in shell_targets(&processes, std::process::id()) {
            let Ok(tokens) = scan_hex64(shell_pid) else {
                continue;
            };
            if tokens.is_empty() {
                continue;
            }
            for host_pid in host_pids {
                let ports: Vec<u16> = listener_ports(host_pid)
                    .into_iter()
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();
                if ports.is_empty() {
                    continue;
                }
                scans.push(Scan {
                    host_pid,
                    ports,
                    tokens: tokens.clone(),
                });
            }
        }
        Ok(scans)
    }

    /// 把 `reasonix-studio-host.exe` 按父进程分组：父进程是 shell，token 在
    /// 它的内存里。适配器自己 spawn 的 host（本进程与其他实例）不算，否则
    /// 两个适配器会互相把对方当成 GUI。
    fn shell_targets(processes: &[ProcessInfo], self_pid: u32) -> Vec<(u32, Vec<u32>)> {
        let shells: HashMap<u32, &ProcessInfo> = processes
            .iter()
            .map(|process| (process.pid, process))
            .collect();
        let mut targets: Vec<(u32, Vec<u32>)> = Vec::new();
        for host in processes
            .iter()
            .filter(|process| process.name.eq_ignore_ascii_case(HOST_NAME))
        {
            let Some(shell) = shells.get(&host.parent_pid) else {
                continue;
            };
            if shell.pid == self_pid || shell.name.eq_ignore_ascii_case(ADAPTER_NAME) {
                continue;
            }
            match targets.iter_mut().find(|(pid, _)| *pid == shell.pid) {
                Some((_, hosts)) => hosts.push(host.pid),
                None => targets.push((shell.pid, vec![host.pid])),
            }
        }
        targets
    }

    async fn validate(http: &reqwest::Client, origin: &str, token: &str) -> bool {
        let host = origin.strip_prefix("http://").unwrap_or(origin);
        let response = match http
            .get(format!("{origin}/runtimes"))
            .header(HOST, host)
            .header(ORIGIN, origin)
            .header(COOKIE, format!("{TOKEN_COOKIE}={token}"))
            .send()
            .await
        {
            Ok(response) => response,
            Err(_) => return false,
        };
        if !response.status().is_success() {
            return false;
        }
        response
            .json::<serde_json::Value>()
            .await
            .map(|value| value.is_array())
            .unwrap_or(false)
    }

    fn processes() -> Result<Vec<ProcessInfo>, String> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(format!(
                "CreateToolhelp32Snapshot: {}",
                std::io::Error::last_os_error()
            ));
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut processes = Vec::new();
        let mut has_entry = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while has_entry {
            let name = String::from_utf16_lossy(&entry.szExeFile);
            let name = name.split('\0').next().unwrap_or_default().to_owned();
            processes.push(ProcessInfo {
                pid: entry.th32ProcessID,
                parent_pid: entry.th32ParentProcessID,
                name,
            });
            has_entry = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe {
            CloseHandle(snapshot);
        }
        Ok(processes)
    }

    fn listener_ports(pid: u32) -> Vec<u16> {
        let mut size = 0u32;
        let first = unsafe {
            GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut size,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if first != 122 || size == 0 {
            return Vec::new();
        }
        let mut buffer = vec![0u8; size as usize];
        let result = unsafe {
            GetExtendedTcpTable(
                buffer.as_mut_ptr().cast(),
                &mut size,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if result != 0 {
            return Vec::new();
        }
        let table = buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
        let count = unsafe { (*table).dwNumEntries } as usize;
        let rows = unsafe { std::ptr::addr_of!((*table).table).cast::<MIB_TCPROW_OWNER_PID>() };
        let rows = unsafe { std::slice::from_raw_parts(rows, count) };
        rows.iter()
            .filter(|row| row.dwOwningPid == pid && row.dwState == MIB_TCP_STATE_LISTEN as u32)
            .map(|row| listener_port(row.dwLocalPort))
            .collect()
    }

    fn listener_port(raw: u32) -> u16 {
        u16::from_be(raw as u16)
    }

    fn scan_hex64(pid: u32) -> Result<Vec<String>, String> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
        if handle.is_null() {
            return Err(format!(
                "OpenProcess({pid}): {}",
                std::io::Error::last_os_error()
            ));
        }
        let result = scan_handle(handle);
        unsafe {
            CloseHandle(handle);
        }
        result
    }

    fn scan_handle(handle: *mut c_void) -> Result<Vec<String>, String> {
        let mut address = 0usize;
        let mut candidates = HashSet::new();
        loop {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            let read = unsafe {
                VirtualQueryEx(
                    handle,
                    address as *const c_void,
                    &mut info,
                    std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if read == 0 {
                break;
            }
            let base = info.BaseAddress as usize;
            let size = info.RegionSize;
            let next = match base.checked_add(size) {
                Some(next) => next,
                None => break,
            };
            if next <= address {
                break;
            }
            address = next;
            if info.State != MEM_COMMIT
                || !matches!(info.Type, MEM_PRIVATE | MEM_MAPPED)
                || info.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0
                || info.Protect & READABLE == 0
            {
                continue;
            }

            let mut offset = 0usize;
            let mut step = CHUNK_SIZE;
            // 跨块边界的 64-hex 串：保留上一块末尾 63 字节拼到下一块前面
            let mut overlap = Vec::new();
            while offset < size {
                let amount = step.min(size - offset);
                let mut buffer = vec![0u8; amount];
                let mut read = 0usize;
                // 部分读取也把已读字节数写进 `read`，以它为准
                unsafe {
                    ReadProcessMemory(
                        handle,
                        (base + offset) as *const c_void,
                        buffer.as_mut_ptr().cast(),
                        amount,
                        &mut read,
                    );
                }
                if read == 0 {
                    if amount > PAGE_SIZE {
                        step = PAGE_SIZE;
                        continue;
                    }
                    offset += (size - offset).min(PAGE_SIZE);
                    overlap.clear();
                    continue;
                }
                step = CHUNK_SIZE;
                let mut data = Vec::with_capacity(overlap.len() + read);
                data.extend_from_slice(&overlap);
                data.extend_from_slice(&buffer[..read]);
                if candidates.len() < MAX_CANDIDATES {
                    candidates.extend(
                        hex64_candidates(&data)
                            .into_iter()
                            .take(MAX_CANDIDATES.saturating_sub(candidates.len())),
                    );
                }
                overlap = data[data.len().saturating_sub(63)..].to_vec();
                offset += read;
            }
        }
        Ok(candidates.into_iter().collect())
    }

    fn hex64_candidates(data: &[u8]) -> Vec<String> {
        let mut candidates = Vec::new();
        let mut index = 0usize;
        while index < data.len() {
            if !data[index].is_ascii_hexdigit() {
                index += 1;
                continue;
            }
            let start = index;
            while index < data.len() && data[index].is_ascii_hexdigit() {
                index += 1;
            }
            if index - start == 64 {
                candidates.push(String::from_utf8_lossy(&data[start..index]).to_ascii_lowercase());
            }
        }
        candidates
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn recognises_both_gui_process_names() {
            assert!(is_gui_name("Reasonix Studio.exe"));
            assert!(is_gui_name("reasonix-studio.exe"));
            assert!(!is_gui_name("reasonix-studio-host.exe"));
            assert!(!is_gui_name("explorer.exe"));
        }

        fn process(pid: u32, parent_pid: u32, name: &str) -> ProcessInfo {
            ProcessInfo {
                pid,
                parent_pid,
                name: name.into(),
            }
        }

        #[test]
        fn groups_hosts_by_shell_and_skips_the_adapters_own_host() {
            let processes = vec![
                process(100, 1, "Reasonix Studio.exe"),
                process(101, 100, "reasonix-studio-host.exe"),
                process(102, 100, "Reasonix Studio.exe"),
                process(200, 1, "reasonix-adapter.exe"),
                process(201, 200, "reasonix-studio-host.exe"),
                process(300, 1, "electron.exe"),
                process(301, 300, "reasonix-studio-host.exe"),
                process(302, 300, "electron.exe"),
            ];
            let mut targets = shell_targets(&processes, 200);
            targets.sort_by_key(|(shell, _)| *shell);
            assert_eq!(targets, vec![(100, vec![101]), (300, vec![301])]);
        }

        #[test]
        fn gui_presence_covers_names_and_shells_with_hosts() {
            let adapter_only = vec![
                process(200, 1, "reasonix-adapter.exe"),
                process(201, 200, "reasonix-studio-host.exe"),
            ];
            assert!(!gui_present_in(&adapter_only, 200));

            let by_name = vec![process(100, 1, "Reasonix Studio.exe")];
            assert!(gui_present_in(&by_name, 200));

            // 开发版 Electron 的进程名不是 GUI 名：host 的父进程仍能证明 shell 在
            let dev_electron = vec![
                process(300, 1, "electron.exe"),
                process(301, 300, "reasonix-studio-host.exe"),
            ];
            assert!(gui_present_in(&dev_electron, 200));
        }

        #[test]
        fn helpers_without_a_host_are_gui_but_not_a_host() {
            let helpers = vec![
                process(100, 1, "Reasonix Studio.exe"),
                process(101, 100, "Reasonix Studio.exe"),
                process(102, 100, "Reasonix Studio.exe"),
            ];
            assert!(gui_present_in(&helpers, 200));
            assert!(shell_targets(&helpers, 200).is_empty());
        }

        #[test]
        fn finds_exact_hex64_runs() {
            let token = "a".repeat(64);
            let data = format!("xx{token}yy");
            assert_eq!(hex64_candidates(data.as_bytes()), vec![token]);
        }

        #[test]
        fn ignores_short_and_long_runs() {
            assert!(hex64_candidates(&[b'a'; 63]).is_empty());
            assert!(hex64_candidates(&[b'a'; 65]).is_empty());
        }

        #[test]
        fn converts_network_order_port() {
            assert_eq!(listener_port(0x0000_5322), 8787);
        }

        #[test]
        fn scans_hex64_from_process_memory() {
            let token = "0123456789abcdef".repeat(4);
            let fixture = Box::leak(format!("----{token}----").into_boxed_str());
            let candidates = scan_hex64(std::process::id()).expect("scan own process");
            assert!(fixture.contains(token.as_str()));
            assert!(
                candidates
                    .iter()
                    .any(|candidate| candidate.as_str() == token)
            );
        }

        #[tokio::test]
        async fn validates_candidates_against_host() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind host");
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let token = "b".repeat(64);
            let server = tokio::spawn(serve_requests(listener, token.clone(), 2));
            let http = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("http client");
            assert!(validate(&http, &origin, &token).await);
            let wrong = "c".repeat(64);
            assert!(!validate(&http, &origin, &wrong).await);
            server.await.expect("fake host must serve both candidates");
        }

        async fn serve_requests(listener: tokio::net::TcpListener, token: String, requests: usize) {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            for _ in 0..requests {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let read = stream.read(&mut buffer).await.expect("read request");
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                }
                let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let (status, body) = if request.contains(&format!("reasonix_token={token}")) {
                    ("200 OK", "[]")
                } else {
                    ("401 Unauthorized", "{}")
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .await
                    .expect("write response");
                stream.shutdown().await.expect("shutdown");
            }
        }
    }
}
