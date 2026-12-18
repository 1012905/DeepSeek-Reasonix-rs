//! Display mode, terminal options and the capability snapshot exposed to callers.

#[cfg(feature = "media")]
use std::env;
#[cfg(feature = "media")]
use std::sync::{Arc, Mutex};
#[cfg(feature = "media")]
use std::time::{Duration, Instant};

#[cfg(feature = "media")]
use tui_core::{ImageEncodePolicy, ImageProtocol};

/// 图片能力探测的超时；超时后保留环境变量结果，不再等待
#[cfg(feature = "media")]
const IMAGE_PROBE_TIMEOUT: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalOptions {
    pub mouse: bool,
    pub focus: bool,
    pub bracketed_paste: bool,
    pub keyboard_enhancement: bool,
    /// `None` detects the protocol from the environment.
    #[cfg(feature = "media")]
    pub image_protocol: Option<ImageProtocol>,
    /// 启动后异步探测终端图片能力；验收 lab 可关闭以免干扰输入回放
    #[cfg(feature = "media")]
    pub image_probe: bool,
    /// 编码体积上限与降采样下限；由配置下发
    #[cfg(feature = "media")]
    pub image_policy: ImageEncodePolicy,
    /// 单元格像素配置；`None` 用探测值或协议默认
    #[cfg(feature = "media")]
    pub image_cell_px: Option<(u16, u16)>,
}

impl Default for TerminalOptions {
    fn default() -> Self {
        Self {
            mouse: true,
            focus: true,
            bracketed_paste: true,
            keyboard_enhancement: true,
            #[cfg(feature = "media")]
            image_protocol: None,
            #[cfg(feature = "media")]
            image_probe: true,
            #[cfg(feature = "media")]
            image_policy: ImageEncodePolicy::DEFAULT,
            #[cfg(feature = "media")]
            image_cell_px: None,
        }
    }
}

impl TerminalOptions {
    /// 图像层实际使用的单元格像素：显式配置优先，否则用探测值或协议默认
    #[cfg(feature = "media")]
    pub(crate) fn effective_cell_px(&self, support: &ImageSupport) -> (u16, u16) {
        self.image_cell_px
            .unwrap_or_else(|| support.cell_px_or_default())
    }

    /// 只有 auto 模式或可能用图形协议时才发探测查询；显式指定 halfblocks / none
    /// 时探测不会改变任何结果，白发查询还依赖宿主能认出来（不认识的宿主会把应答
    /// 当文本漏回输入）
    #[cfg(feature = "media")]
    pub(crate) fn probes_image_caps(&self) -> bool {
        self.image_probe && self.image_protocol.is_none_or(ImageProtocol::is_graphics)
    }
}

#[cfg(feature = "media")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeState {
    Pending,
    Ready,
    Failed,
}

/// 终端图片能力的唯一契约；前端只消费 `graphics`
#[cfg(feature = "media")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSupport {
    pub protocol: ImageProtocol,
    pub graphics: bool,
    pub cell_px: Option<(u16, u16)>,
    pub probe: ProbeState,
}

#[cfg(feature = "media")]
impl ImageSupport {
    pub const fn from_protocol(protocol: ImageProtocol) -> Self {
        let graphics = protocol.is_graphics();
        Self {
            protocol,
            graphics,
            cell_px: None,
            probe: ProbeState::Failed,
        }
    }

    pub(crate) fn from_options(options: &TerminalOptions) -> Self {
        let mut support = Self::from_protocol(resolve_image_protocol(options));
        support.probe = if options.image_protocol.is_some() || support.graphics {
            ProbeState::Ready
        } else {
            ProbeState::Pending
        };
        support
    }

    pub const fn cell_px_or_default(&self) -> (u16, u16) {
        if !self.graphics {
            return self.protocol.cell_px();
        }
        match self.cell_px {
            Some(cell_px) => cell_px,
            None => self.protocol.cell_px(),
        }
    }
}

#[cfg(feature = "media")]
impl Default for ImageSupport {
    fn default() -> Self {
        Self::from_protocol(ImageProtocol::default())
    }
}

/// What the current terminal actually accepted. Missing capabilities degrade to
/// the text/keyboard fallback instead of producing placeholder surfaces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TerminalCaps {
    pub keyboard_enhancement: bool,
    pub mouse: bool,
    pub focus: bool,
    pub bracketed_paste: bool,
    pub synchronized_update: bool,
    pub osc52: bool,
    pub win32_input: bool,
    pub truecolor: bool,
    #[cfg(feature = "media")]
    pub image: ImageSupport,
}

#[cfg(feature = "media")]
#[derive(Debug)]
struct ProbeInner {
    support: ImageSupport,
    started: Instant,
    locked: bool,
    pending: Vec<u8>,
}

/// Shared by the input parser and the session; responses only refine capability
/// bits, they never become key events.
#[cfg(feature = "media")]
#[derive(Debug, Clone)]
pub struct ImageProbe {
    inner: Arc<Mutex<ProbeInner>>,
}

#[cfg(feature = "media")]
impl Default for ImageProbe {
    fn default() -> Self {
        Self::new(ImageSupport::default(), false)
    }
}

#[cfg(feature = "media")]
impl ImageProbe {
    pub fn new(support: ImageSupport, locked: bool) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ProbeInner {
                support,
                started: Instant::now(),
                locked,
                pending: Vec::new(),
            })),
        }
    }

    /// Start a new probe; `locked` means a CLI override wins over DA1
    pub fn begin(&self, support: ImageSupport, locked: bool) {
        let mut inner = self.lock();
        inner.support = support;
        inner.support.probe = ProbeState::Pending;
        inner.started = Instant::now();
        inner.locked = locked;
        inner.pending.clear();
    }

    pub fn snapshot(&self) -> ImageSupport {
        let mut inner = self.lock();
        expire(&mut inner);
        inner.support
    }

    /// Best-effort scanner for the one-shot probe lab; the main input path
    /// calls the typed apply methods with an already parsed CSI body
    pub fn feed_raw(&self, bytes: &[u8]) {
        let mut sequences = Vec::new();
        {
            let mut inner = self.lock();
            inner.pending.extend_from_slice(bytes);
            loop {
                let Some(start) = inner
                    .pending
                    .windows(2)
                    .position(|window| window == b"\x1b[")
                else {
                    if inner.pending.len() > 1 {
                        inner.pending.clear();
                    }
                    break;
                };
                if start > 0 {
                    inner.pending.drain(..start);
                }
                let Some(end) = inner
                    .pending
                    .iter()
                    .enumerate()
                    .skip(2)
                    .find_map(|(index, byte)| (0x40..=0x7e).contains(byte).then_some(index))
                else {
                    break;
                };
                let sequence: Vec<u8> = inner.pending.drain(..=end).collect();
                sequences.push(sequence);
            }
        }
        for sequence in sequences {
            let end = sequence.len() - 1;
            self.apply_csi(&sequence[2..end], sequence[end]);
        }
    }

    pub(crate) fn apply_da1(&self, params: &[u32]) {
        let mut inner = self.lock();
        inner.support.probe = ProbeState::Ready;
        if inner.locked || inner.support.graphics {
            return;
        }
        if params.contains(&4) {
            let cell_px = inner.support.cell_px;
            inner.support = ImageSupport::from_protocol(ImageProtocol::Sixel);
            inner.support.cell_px = cell_px;
            inner.support.probe = ProbeState::Ready;
        }
    }

    pub(crate) fn apply_cell_size(&self, params: &[u32]) {
        if params.first() != Some(&6) || params.len() < 3 {
            return;
        }
        let height = params[1];
        let width = params[2];
        if !(1..=512).contains(&width) || !(1..=512).contains(&height) {
            return;
        }
        let mut inner = self.lock();
        inner.support.cell_px = Some((width as u16, height as u16));
        inner.support.probe = ProbeState::Ready;
    }

    fn apply_csi(&self, body: &[u8], final_byte: u8) {
        if let Some(rest) = body.strip_prefix(b"?") {
            if final_byte == b'c' {
                self.apply_da1(&parse_params(rest));
            }
            return;
        }
        if final_byte == b't' {
            self.apply_cell_size(&parse_params(body));
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ProbeInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

#[cfg(feature = "media")]
fn expire(inner: &mut ProbeInner) {
    if inner.support.probe == ProbeState::Pending && inner.started.elapsed() >= IMAGE_PROBE_TIMEOUT
    {
        inner.support.probe = ProbeState::Failed;
    }
}

#[cfg(feature = "media")]
fn parse_params(body: &[u8]) -> Vec<u32> {
    if body.is_empty() {
        return Vec::new();
    }
    body.split(|byte| *byte == b';')
        .map(|part| {
            part.iter().fold(0u32, |value, digit| {
                value
                    .saturating_mul(10)
                    .saturating_add(u32::from(digit.saturating_sub(b'0')))
            })
        })
        .collect()
}

/// CLI 覆盖优先，其余按环境变量判断
#[cfg(feature = "media")]
pub(crate) fn resolve_image_protocol(options: &TerminalOptions) -> ImageProtocol {
    if let Some(protocol) = options.image_protocol {
        return protocol;
    }
    protocol_from_env(|key| env::var(key).ok())
}

#[cfg(feature = "media")]
fn protocol_from_env(get: impl Fn(&str) -> Option<String>) -> ImageProtocol {
    // WezTerm 与 Windows Terminal 1.22+ 支持 Sixel，但都不一定在 DA1 里声明
    if get("WEZTERM_PANE").is_some() || get("WT_SESSION").is_some() {
        return ImageProtocol::Sixel;
    }
    let program = get("TERM_PROGRAM").unwrap_or_default();
    if matches!(program.as_str(), "WezTerm" | "mintty" | "MacTerm") {
        return ImageProtocol::Sixel;
    }
    let term = get("TERM").unwrap_or_default();
    if ["foot", "mlterm", "yaft", "contour"]
        .iter()
        .any(|name| term.starts_with(name))
    {
        return ImageProtocol::Sixel;
    }
    ImageProtocol::Halfblocks
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "media")]
    use tui_core::ImageProtocol;

    #[cfg(feature = "media")]
    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|&(key, value)| (key.to_owned(), value.to_owned()))
            .collect();
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn options_enable_mouse_by_default() {
        let options = TerminalOptions::default();
        assert!(options.mouse);
        #[cfg(feature = "media")]
        assert_eq!(options.image_protocol, None);
    }

    #[cfg(feature = "media")]
    #[test]
    fn cli_override_wins_over_the_environment() {
        let options = TerminalOptions {
            image_protocol: Some(ImageProtocol::Sixel),
            ..TerminalOptions::default()
        };
        assert_eq!(resolve_image_protocol(&options), ImageProtocol::Sixel);
    }

    #[cfg(feature = "media")]
    #[test]
    fn env_detection_recognizes_the_known_terminals() {
        assert_eq!(
            protocol_from_env(env(&[("WEZTERM_PANE", "1")])),
            ImageProtocol::Sixel
        );
        assert_eq!(
            protocol_from_env(env(&[("TERM_PROGRAM", "WezTerm")])),
            ImageProtocol::Sixel
        );
        assert_eq!(
            protocol_from_env(env(&[("TERM", "foot-extra")])),
            ImageProtocol::Sixel
        );
        assert_eq!(
            protocol_from_env(env(&[("TERM", "xterm-256color")])),
            ImageProtocol::Halfblocks
        );
        assert_eq!(
            protocol_from_env(env(&[("WT_SESSION", "1")])),
            ImageProtocol::Sixel
        );
    }

    #[cfg(feature = "media")]
    #[test]
    fn configured_cell_px_overrides_the_probe() {
        let options = TerminalOptions {
            image_cell_px: Some((10, 20)),
            ..TerminalOptions::default()
        };
        let mut support = ImageSupport::from_protocol(ImageProtocol::Sixel);
        support.cell_px = Some((9, 18));
        assert_eq!(options.effective_cell_px(&support), (10, 20));
        assert_eq!(
            TerminalOptions::default().effective_cell_px(&support),
            (9, 18)
        );
    }

    #[cfg(feature = "media")]
    #[test]
    fn explicit_non_graphics_protocols_skip_the_probe() {
        assert!(TerminalOptions::default().probes_image_caps());
        let sixel = TerminalOptions {
            image_protocol: Some(ImageProtocol::Sixel),
            ..TerminalOptions::default()
        };
        assert!(sixel.probes_image_caps());
        for protocol in [ImageProtocol::Halfblocks, ImageProtocol::None] {
            let options = TerminalOptions {
                image_protocol: Some(protocol),
                ..TerminalOptions::default()
            };
            assert!(!options.probes_image_caps());
        }
        let disabled = TerminalOptions {
            image_probe: false,
            ..TerminalOptions::default()
        };
        assert!(!disabled.probes_image_caps());
    }

    #[cfg(feature = "media")]
    #[test]
    fn da1_upgrades_halfblocks_to_sixel() {
        let probe = ImageProbe::new(ImageSupport::default(), false);
        probe.feed_raw(b"\x1b[?62;4c");
        let support = probe.snapshot();
        assert_eq!(support.protocol, ImageProtocol::Sixel);
        assert!(support.graphics);
        assert_eq!(support.probe, ProbeState::Ready);
    }

    #[cfg(feature = "media")]
    #[test]
    fn cell_size_response_sets_pixels_and_keeps_the_protocol() {
        let probe = ImageProbe::new(ImageSupport::from_protocol(ImageProtocol::Sixel), false);
        probe.feed_raw(b"\x1b[6;18;9t");
        let support = probe.snapshot();
        assert_eq!(support.protocol, ImageProtocol::Sixel);
        assert_eq!(support.cell_px, Some((9, 18)));
    }

    #[cfg(feature = "media")]
    #[test]
    fn cell_size_before_da1_survives_the_upgrade() {
        let probe = ImageProbe::new(ImageSupport::default(), false);
        probe.feed_raw(b"\x1b[6;18;9t\x1b[?62;4c");
        let support = probe.snapshot();
        assert_eq!(support.protocol, ImageProtocol::Sixel);
        assert_eq!(support.cell_px_or_default(), (9, 18));
    }

    #[cfg(feature = "media")]
    #[test]
    fn halfblocks_keep_the_text_cell_ratio() {
        let probe = ImageProbe::new(ImageSupport::default(), false);
        probe.feed_raw(b"\x1b[6;18;9t");
        assert_eq!(probe.snapshot().cell_px_or_default(), (1, 2));
    }

    #[cfg(feature = "media")]
    #[test]
    fn cli_override_is_not_replaced_by_da1() {
        let probe = ImageProbe::new(ImageSupport::from_protocol(ImageProtocol::Halfblocks), true);
        probe.feed_raw(b"\x1b[?62;4c");
        let support = probe.snapshot();
        assert_eq!(support.protocol, ImageProtocol::Halfblocks);
        assert_eq!(support.probe, ProbeState::Ready);
    }

    #[cfg(feature = "media")]
    #[test]
    fn a_missing_response_times_out() {
        let probe = ImageProbe::new(ImageSupport::default(), false);
        std::thread::sleep(IMAGE_PROBE_TIMEOUT + Duration::from_millis(20));
        assert_eq!(probe.snapshot().probe, ProbeState::Failed);
    }
}
