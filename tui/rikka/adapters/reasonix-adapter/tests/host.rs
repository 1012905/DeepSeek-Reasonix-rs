//! host 启动路径：路径只认命令行给的，失败要有能定位的错。

use std::path::PathBuf;

use reasonix_adapter::config::Config;
use reasonix_adapter::host::Host;

#[tokio::test]
async fn an_empty_host_bin_is_refused() {
    let error = Host::start(&Config::default())
        .await
        .expect_err("no host binary");
    assert!(error.contains("--host-bin is required"), "{error}");
}

#[tokio::test]
async fn a_missing_host_binary_is_refused_before_anything_is_created() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("data");
    let config = Config {
        host_bin: PathBuf::from("Z:/no/such/reasonix-studio-host.exe"),
        host_home: Some(home.clone()),
        no_gui_hook: false,
    };
    let error = Host::start(&config).await.expect_err("missing binary");
    assert!(error.contains("does not exist"), "{error}");
    assert!(!home.exists(), "no data dir is created for a bad path");
}

#[tokio::test]
async fn a_host_that_exits_before_speaking_reports_its_stderr() {
    // 夹具不带 --fixture 会立刻拒绝启动：正好是“没说话就退出”的形状
    let dir = tempfile::tempdir().expect("tempdir");
    let config = Config {
        host_bin: PathBuf::from(env!("CARGO_BIN_EXE_fake-studio-host")),
        host_home: Some(dir.path().join("data")),
        no_gui_hook: false,
    };
    let error = Host::start(&config).await.expect_err("host exits early");
    assert!(error.contains("exited before it said anything"), "{error}");
    assert!(
        error.contains("--fixture"),
        "stderr tail is attached: {error}"
    );
}
