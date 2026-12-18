//! Focused VT input parser for the Windows byte stream.
//!
//! It supports the sequences L1 needs: win32 records, classic CSI/SS3 keys,
//! CSI u, modifyOtherKeys, SGR mouse, focus and bracketed paste. Terminal
//! image probe responses are routed to the probe and never become key events.

use tui_input::{
    InputEvent, KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind,
};

#[cfg(feature = "media")]
use crate::caps::ImageProbe;

pub struct VtParser {
    buffer: Vec<u8>,
    paste: Option<String>,
    pending_high: Option<u16>,
    decomposed: Decomposed,
    #[cfg(feature = "media")]
    probe: Option<ImageProbe>,
}

/// A host that honours `?9001h` returns passthrough input as one win32 record
/// per UTF-16 unit, including the bracketed-paste markers and SGR mouse reports
/// themselves. conhost hands an unrecognised sequence back to the input buffer
/// as text (`InteractDispatch::WriteStringRaw` → `InputBuffer::_writeString`),
/// which synthesizes a key record per character with Vk=Sc=Cs=0. Windows
/// Terminal 1.26 and the sideloaded OpenConsole behave this way; Windows 10's
/// inbox conhost (10.0.19041) eats the markers and delivers only the body.
/// Either way the marker characters arrive as ordinary records and have to be
/// reassembled before the app sees them.
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";
const MOUSE_PREFIX: &str = "\x1b[<";
/// Upper bound for a decomposed SGR mouse report (`ESC [ < b;x;y M`).
const MAX_SGR_LEN: usize = 32;
/// Upper bound for a reassembled probe reply (`CSI ? … c`, `CSI … t`) or a
/// host-spelled key sequence (`CSI … A`).
const MAX_REPLY_LEN: usize = 64;
/// Final bytes of the classic key sequences a host spells out one record at a
/// time: arrows, home/end, backtab and the `CSI n ~` keypad keys. Probe replies
/// (`c`, `t`), win32 records (`_`) and the enhanced protocols (`u`, `M`) are
/// deliberately absent — those already have their own decoder.
const CSI_KEY_FINALS: &[u8] = b"ABCDFHZ~";

/// The candidate reassembled so far is a complete classic CSI key sequence.
///
/// A physically typed key never reaches this: its record carries Vk and Sc, so
/// it is emitted as a key instead of fed to the reassembler. Only the
/// `Vk=Sc=Cs=0` records conhost synthesizes for bytes written into the terminal
/// from outside — a nested terminal, a script, a paste of raw sequences — spell
/// a sequence this way, and the sequence is what the sender meant.
fn csi_key_sequence(candidate: &str) -> Option<&[u8]> {
    let bytes = candidate.as_bytes();
    let body = bytes.strip_prefix(b"\x1b[")?;
    let (&final_byte, params) = body.split_last()?;
    if !CSI_KEY_FINALS.contains(&final_byte) || candidate.len() > MAX_REPLY_LEN {
        return None;
    }
    let digits_only = params
        .iter()
        .all(|&byte| byte.is_ascii_digit() || byte == b';');
    // `CSI n ~` always names a key with a parameter; a bare `CSI ~` decodes to
    // nothing and must stay the literal characters the host wrote.
    let bare_tilde = final_byte == b'~' && params.is_empty();
    if !digits_only || bare_tilde {
        return None;
    }
    Some(bytes)
}

impl Default for VtParser {
    fn default() -> Self {
        Self::new()
    }
}

impl VtParser {
    pub fn new() -> Self {
        Self {
            buffer: Vec::new(),
            paste: None,
            pending_high: None,
            decomposed: Decomposed::new(),
            #[cfg(feature = "media")]
            probe: None,
        }
    }

    #[cfg(feature = "media")]
    pub fn with_probe(probe: ImageProbe) -> Self {
        Self {
            probe: Some(probe),
            ..Self::new()
        }
    }

    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<InputEvent>) {
        self.buffer.extend_from_slice(bytes);
        loop {
            if self.paste.is_some() {
                if let Some(position) = find_seq(&self.buffer, b"\x1b[201~") {
                    let body: Vec<u8> = self.buffer.drain(..position).collect();
                    self.buffer.drain(..6);
                    let text = String::from_utf8_lossy(&body).to_string();
                    let Some(mut paste) = self.paste.take() else {
                        break;
                    };
                    paste.push_str(&text);
                    out.push(InputEvent::Paste(paste));
                    continue;
                }
                if self.buffer.len() > 6 {
                    let take = self.buffer.len() - 6;
                    let body: Vec<u8> = self.buffer.drain(..take).collect();
                    let text = String::from_utf8_lossy(&body).to_string();
                    if let Some(paste) = self.paste.as_mut() {
                        paste.push_str(&text);
                    }
                }
                break;
            }

            if self.buffer.is_empty() {
                break;
            }

            match self.buffer.iter().position(|byte| *byte == 0x1b) {
                None => {
                    let Some(take) = utf8_prefix_len(&self.buffer) else {
                        break;
                    };
                    if take == 0 {
                        self.buffer.remove(0);
                        continue;
                    }
                    let text: Vec<u8> = self.buffer.drain(..take).collect();
                    emit_text(&text, out);
                }
                Some(0) => {
                    if !self.parse_escape(out) {
                        break;
                    }
                }
                Some(position) => {
                    let text: Vec<u8> = self.buffer.drain(..position).collect();
                    emit_text(&text, out);
                }
            }
        }
    }

    /// Flush what cannot be continued after a short idle: a lone ESC and a
    /// partial synthesized-protocol candidate. An active paste is deliberately
    /// left open — its body may still be streaming, and ending it early would
    /// turn the rest of the paste into ordinary keys.
    pub fn flush(&mut self, out: &mut Vec<InputEvent>) {
        if self.buffer.len() == 1 && self.buffer[0] == 0x1b {
            self.buffer.clear();
            emit_key(KeyCode::Esc, Modifiers::default(), out);
        }
        self.decomposed.flush_idle(out);
    }

    /// Flush everything at end of input, including an incomplete paste.
    pub fn finish(&mut self, out: &mut Vec<InputEvent>) {
        self.flush(out);
        if let Some(paste) = self.paste.take() {
            out.push(InputEvent::Paste(paste));
        }
        self.decomposed.finish(out);
    }

    fn parse_escape(&mut self, out: &mut Vec<InputEvent>) -> bool {
        if self.buffer.len() < 2 {
            return false;
        }
        match self.buffer[1] {
            b'[' => {
                let Some(end) = csi_end(&self.buffer) else {
                    if self.buffer.len() > 256 {
                        self.buffer.clear();
                    }
                    return false;
                };
                let sequence: Vec<u8> = self.buffer.drain(..=end).collect();
                self.handle_csi(&sequence, out);
                true
            }
            b'O' => {
                if self.buffer.len() < 3 {
                    return false;
                }
                let sequence: Vec<u8> = self.buffer.drain(..3).collect();
                handle_ss3(sequence[2], out);
                true
            }
            b']' => {
                if let Some(end) = osc_end(&self.buffer) {
                    self.buffer.drain(..=end);
                    true
                } else {
                    false
                }
            }
            b'P' | b'^' | b'_' => {
                if let Some(end) = st_end(&self.buffer) {
                    self.buffer.drain(..=end);
                    true
                } else {
                    false
                }
            }
            _ => {
                let byte = self.buffer[1];
                self.buffer.drain(..2);
                let modifiers = Modifiers {
                    alt: true,
                    ..Modifiers::default()
                };
                emit_text_char(byte as char, modifiers, out);
                true
            }
        }
    }

    fn handle_csi(&mut self, sequence: &[u8], out: &mut Vec<InputEvent>) {
        let body = &sequence[2..sequence.len() - 1];
        let final_byte = sequence[sequence.len() - 1];

        if let Some(rest) = body.strip_prefix(b"<") {
            handle_sgr_mouse(rest, final_byte, out);
            return;
        }
        if body.starts_with(b"?") {
            #[cfg(feature = "media")]
            if final_byte == b'c'
                && let Some(probe) = &self.probe
            {
                probe.apply_da1(&parse_params(&body[1..]));
            }
            return;
        }
        if final_byte == b't' {
            #[cfg(feature = "media")]
            if let Some(probe) = &self.probe {
                probe.apply_cell_size(&parse_params(body));
            }
            return;
        }

        let params = parse_params(body);
        match final_byte {
            b'u' => emit_csi_u(&params, out),
            b'_' => self.emit_win32(&params, out),
            b'~' => self.handle_tilde(&params, out),
            b'A' => emit_key(KeyCode::Up, param_modifiers(&params), out),
            b'B' => emit_key(KeyCode::Down, param_modifiers(&params), out),
            b'C' => emit_key(KeyCode::Right, param_modifiers(&params), out),
            b'D' => emit_key(KeyCode::Left, param_modifiers(&params), out),
            b'H' => emit_key(KeyCode::Home, param_modifiers(&params), out),
            b'F' => emit_key(KeyCode::End, param_modifiers(&params), out),
            b'Z' => {
                let mut modifiers = param_modifiers(&params);
                modifiers.shift = true;
                emit_key(KeyCode::BackTab, modifiers, out);
            }
            b'I' => out.push(InputEvent::Focus(true)),
            b'O' => out.push(InputEvent::Focus(false)),
            _ => {}
        }
    }

    fn handle_tilde(&mut self, params: &[u32], out: &mut Vec<InputEvent>) {
        let Some(code) = params.first().copied() else {
            return;
        };
        if code == 27 && params.len() >= 3 {
            let modifiers = decode_modifier(params[1]);
            if let Some(key) = key_from_code(params[2]) {
                emit_key(key, modifiers, out);
            }
            return;
        }
        let modifiers = if params.len() > 1 {
            decode_modifier(params[1])
        } else {
            Modifiers::default()
        };
        match code {
            200 => self.paste = Some(String::new()),
            201 => {}
            1 | 7 => emit_key(KeyCode::Home, modifiers, out),
            4 | 8 => emit_key(KeyCode::End, modifiers, out),
            2 => emit_key(KeyCode::Insert, modifiers, out),
            3 => emit_key(KeyCode::Delete, modifiers, out),
            5 => emit_key(KeyCode::PageUp, modifiers, out),
            6 => emit_key(KeyCode::PageDown, modifiers, out),
            11..=14 => emit_key(KeyCode::F((code - 10) as u8), modifiers, out),
            15 => emit_key(KeyCode::F(5), modifiers, out),
            17 => emit_key(KeyCode::F(6), modifiers, out),
            18 => emit_key(KeyCode::F(7), modifiers, out),
            19 => emit_key(KeyCode::F(8), modifiers, out),
            20 => emit_key(KeyCode::F(9), modifiers, out),
            21 => emit_key(KeyCode::F(10), modifiers, out),
            23 => emit_key(KeyCode::F(11), modifiers, out),
            24 => emit_key(KeyCode::F(12), modifiers, out),
            _ => {}
        }
    }

    fn emit_win32(&mut self, params: &[u32], out: &mut Vec<InputEvent>) {
        let vk = params.first().copied().unwrap_or(0);
        let sc = params.get(1).copied().unwrap_or(0);
        let uc = params.get(2).copied().unwrap_or(0);
        let key_down = params.get(3).copied().unwrap_or(0) == 1;
        let control_state = params.get(4).copied().unwrap_or(0);
        let repeat = params.get(5).copied().unwrap_or(1).clamp(1, 64);

        if !key_down || is_modifier_vk(vk) {
            return;
        }

        // Synthesized protocol bytes (paste markers, SGR mouse reports) carry
        // Vk=Sc=Cs=0 — the signature `InputBuffer::_writeString` leaves on the
        // records it creates. Physically typed keys always carry a real
        // scancode, so this gate keeps normal typing out of the reassembler.
        let synthesized = vk == 0 && sc == 0 && control_state == 0;
        let modifiers = win32_modifiers(control_state);

        if (0xd800..=0xdbff).contains(&uc) {
            self.pending_high = Some(uc as u16);
            return;
        }
        if (0xdc00..=0xdfff).contains(&uc) {
            let Some(high) = self.pending_high.take() else {
                return;
            };
            let code = 0x1_0000 + ((u32::from(high) - 0xd800) << 10) + (uc - 0xdc00);
            if let Some(character) = char::from_u32(code) {
                self.emit_record(
                    KeyEvent {
                        code: KeyCode::Char(character),
                        modifiers,
                    },
                    repeat,
                    Some(character),
                    synthesized,
                    out,
                );
            }
            return;
        }
        self.pending_high = None;

        let mut ctrl_from_uc = false;
        let key = if uc > 0x20 && !(0x7f..=0x9f).contains(&uc) {
            char::from_u32(uc).map(KeyCode::Char)
        } else {
            match uc {
                13 | 10 => Some(KeyCode::Enter),
                9 => Some(KeyCode::Tab),
                8 | 127 => Some(KeyCode::Backspace),
                27 => Some(KeyCode::Esc),
                1..=26 => {
                    ctrl_from_uc = true;
                    Some(KeyCode::Char((b'a' + (uc as u8 - 1)) as char))
                }
                _ => win32_vk_key(vk, modifiers.shift),
            }
        };

        if let Some(code) = key {
            let mut modifiers = modifiers;
            if ctrl_from_uc {
                modifiers.ctrl = true;
            }
            let text = paste_char_for(uc, code);
            self.emit_record(KeyEvent { code, modifiers }, repeat, text, synthesized, out);
        }
    }

    /// Route one win32 key through the decomposed-protocol reassembler.
    ///
    /// Inside an active decomposed paste every text key belongs to the paste
    /// body, regardless of whether the host marked it synthesized — only the
    /// markers are synthesized, the body records carry real Vk/Sc values.
    /// Outside a paste only Vk=Sc=0 records may start a candidate.
    fn emit_record(
        &mut self,
        event: KeyEvent,
        repeat: u32,
        text: Option<char>,
        synthesized: bool,
        out: &mut Vec<InputEvent>,
    ) {
        if self.decomposed.paste.is_some() {
            for _ in 0..repeat {
                self.feed_decomposed(event, text, out);
            }
            return;
        }
        if !synthesized {
            // A physically typed key cannot be part of a synthesized
            // protocol; release any partial candidate and emit the key.
            self.decomposed.finish(out);
            for _ in 0..repeat {
                out.push(InputEvent::Key(event));
            }
            return;
        }
        for _ in 0..repeat {
            self.feed_decomposed(event, text, out);
        }
    }

    fn feed_decomposed(&mut self, event: KeyEvent, text: Option<char>, out: &mut Vec<InputEvent>) {
        let Some(ch) = text else {
            // A key with no text meaning (arrows, F-keys) cannot belong to a
            // protocol. Finish any paste and emit it as a normal key.
            self.decomposed.finish(out);
            out.push(InputEvent::Key(event));
            return;
        };

        // On a marker mismatch the held prefix is released (outside a paste)
        // or appended to the body (inside one), then the current key is
        // re-evaluated from a clean state — it may itself start a new marker.
        let mut retry = Some((event, ch));
        while let Some((event, ch)) = retry.take() {
            let in_paste = self.decomposed.paste.is_some();
            match (in_paste, self.decomposed.state) {
                (true, MatchState::Idle) => {
                    if ch == '\x1b' {
                        self.decomposed.begin(MatchState::Prefix, event, ch);
                    } else {
                        self.decomposed.paste_mut().push(ch);
                    }
                }
                (true, MatchState::Prefix) => {
                    let mut candidate = self.decomposed.matched.clone();
                    candidate.push(ch);
                    if candidate == PASTE_END {
                        let paste = self.decomposed.paste.take().expect("paste state");
                        self.decomposed.reset_prefix();
                        out.push(InputEvent::Paste(paste.text));
                    } else if PASTE_END.starts_with(&candidate) {
                        self.decomposed.matched = candidate;
                        self.decomposed.held.push((event, ch));
                    } else {
                        let held = std::mem::take(&mut self.decomposed.held);
                        let paste = self.decomposed.paste_mut();
                        for (_, held_ch) in held {
                            paste.push(held_ch);
                        }
                        self.decomposed.reset_prefix();
                        retry = Some((event, ch));
                    }
                }
                (true, MatchState::Mouse) => {
                    // A mouse candidate cannot be active inside a paste, but
                    // never panic the input thread if that ever changes:
                    // treat the held bytes as literal paste text and retry.
                    let held = std::mem::take(&mut self.decomposed.held);
                    let paste = self.decomposed.paste_mut();
                    for (_, held_ch) in held {
                        paste.push(held_ch);
                    }
                    self.decomposed.reset_prefix();
                    retry = Some((event, ch));
                }
                (false, MatchState::Idle) => {
                    if ch == '\x1b' {
                        self.decomposed.begin(MatchState::Prefix, event, ch);
                    } else {
                        out.push(InputEvent::Key(event));
                    }
                }
                (false, MatchState::Prefix) => {
                    let mut candidate = self.decomposed.matched.clone();
                    candidate.push(ch);
                    if candidate == PASTE_START {
                        self.decomposed.reset_prefix();
                        self.decomposed.paste = Some(DecomposedPaste::new());
                    } else if candidate == MOUSE_PREFIX {
                        self.decomposed.matched = candidate;
                        self.decomposed.held.push((event, ch));
                        self.decomposed.state = MatchState::Mouse;
                    } else if PASTE_START.starts_with(&candidate)
                        || MOUSE_PREFIX.starts_with(&candidate)
                    {
                        self.decomposed.matched = candidate;
                        self.decomposed.held.push((event, ch));
                    } else {
                        let kind = reply_kind(&candidate);
                        match kind {
                            ReplyKind::Da1 | ReplyKind::CellSize => {
                                self.apply_reply(kind, &candidate);
                                self.decomposed.reset_prefix();
                            }
                            ReplyKind::Incomplete => {
                                self.decomposed.matched = candidate;
                                self.decomposed.held.push((event, ch));
                            }
                            ReplyKind::Invalid => {
                                // Before releasing the held characters as
                                // literal keys, check for a classic CSI key
                                // sequence: a host writing escape-prefixed bytes
                                // into the terminal from outside synthesizes one
                                // `Vk=Sc=Cs=0` record per character, so an arrow
                                // arrives spelled out and only reassembly turns
                                // it back into the key that was meant.
                                match csi_key_sequence(&candidate) {
                                    Some(sequence) => {
                                        self.decomposed.reset_prefix();
                                        self.handle_csi(sequence, out);
                                    }
                                    None => {
                                        self.decomposed.release(out);
                                        retry = Some((event, ch));
                                    }
                                }
                            }
                        }
                    }
                }
                (false, MatchState::Mouse) => {
                    let mut candidate = self.decomposed.matched.clone();
                    candidate.push(ch);
                    if ch == 'M' || ch == 'm' {
                        self.decomposed.held.push((event, ch));
                        let held = std::mem::take(&mut self.decomposed.held);
                        match sgr_mouse_event_str(&candidate) {
                            Some(mouse) => out.push(InputEvent::Mouse(mouse)),
                            None => {
                                for (held_event, _) in held {
                                    out.push(InputEvent::Key(held_event));
                                }
                            }
                        }
                        self.decomposed.reset_prefix();
                    } else if (ch.is_ascii_digit() || ch == ';') && candidate.len() <= MAX_SGR_LEN {
                        self.decomposed.matched = candidate;
                        self.decomposed.held.push((event, ch));
                    } else {
                        self.decomposed.release(out);
                        retry = Some((event, ch));
                    }
                }
            }
        }
    }

    /// Route a reassembled probe reply to the probe; the reply is consumed
    /// either way, a host without a probe still must not see it as keys.
    fn apply_reply(&self, kind: ReplyKind, reply: &str) {
        #[cfg(feature = "media")]
        if let Some(probe) = &self.probe {
            let bytes = reply.as_bytes();
            match kind {
                ReplyKind::Da1 => probe.apply_da1(&parse_params(&bytes[3..bytes.len() - 1])),
                ReplyKind::CellSize => {
                    probe.apply_cell_size(&parse_params(&bytes[2..bytes.len() - 1]));
                }
                ReplyKind::Incomplete | ReplyKind::Invalid => {}
            }
        }
        #[cfg(not(feature = "media"))]
        let _ = (kind, reply);
    }
}

/// The character a win32 record contributes to a decomposed paste.
///
/// `uc` is kept separate from the normalized `KeyCode` because paste needs
/// the raw code unit: CR (13) and LF (10) both map to `Enter`, but only their
/// distinction lets the CRLF fold work; a control character (1..=26) must
/// stay a control character rather than becoming the letter.
fn paste_char_for(uc: u32, code: KeyCode) -> Option<char> {
    if uc == 0 {
        return match code {
            KeyCode::Char(character) => Some(character),
            _ => None,
        };
    }
    match uc {
        13 => Some('\r'),
        8 | 127 => Some('\x7f'),
        _ => char::from_u32(uc),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MatchState {
    Idle,
    Prefix,
    Mouse,
}

/// Probe replies the parser asked for and may get back as synthesized key
/// records when the host does not recognise the query itself (the Windows 10
/// inbox conhost used by WezTerm's ConPTY spells every reply character out as
/// a `Vk=Sc=Cs=0` record): DA1 (`CSI ? params c`) and the cell/window size
/// reports (`CSI params t`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplyKind {
    /// Could still become a reply once more characters arrive.
    Incomplete,
    Da1,
    CellSize,
    /// Not a reply; a held prefix has to be released as keys.
    Invalid,
}

fn reply_kind(candidate: &str) -> ReplyKind {
    let Some(body) = candidate.strip_prefix("\x1b[") else {
        return ReplyKind::Invalid;
    };
    if candidate.len() > MAX_REPLY_LEN {
        return ReplyKind::Invalid;
    }
    let (private, rest) = match body.strip_prefix('?') {
        Some(rest) => (true, rest),
        None => (false, body),
    };
    let bytes = rest.as_bytes();
    let mut digits = 0;
    for (index, &byte) in bytes.iter().enumerate() {
        match byte {
            b'0'..=b'9' => digits += 1,
            b';' => {}
            b'c' if index + 1 == bytes.len() && private && digits > 0 => {
                return ReplyKind::Da1;
            }
            b't' if index + 1 == bytes.len() && !private && digits > 0 => {
                return ReplyKind::CellSize;
            }
            _ => return ReplyKind::Invalid,
        }
    }
    ReplyKind::Incomplete
}

/// Cross-call state for a host's decomposed protocol stream (see `PASTE_START`).
struct Decomposed {
    state: MatchState,
    /// Characters of the candidate currently being matched.
    matched: String,
    /// Keys held back while the candidate could still become a protocol.
    held: Vec<(KeyEvent, char)>,
    /// Active paste body, once the start marker was fully matched.
    paste: Option<DecomposedPaste>,
}

impl Decomposed {
    const fn new() -> Self {
        Self {
            state: MatchState::Idle,
            matched: String::new(),
            held: Vec::new(),
            paste: None,
        }
    }

    fn begin(&mut self, state: MatchState, event: KeyEvent, ch: char) {
        self.state = state;
        self.matched.clear();
        self.matched.push(ch);
        self.held.clear();
        self.held.push((event, ch));
    }

    fn reset_prefix(&mut self) {
        self.state = MatchState::Idle;
        self.matched.clear();
        self.held.clear();
    }

    /// Release a partial candidate as ordinary keys.
    fn release(&mut self, out: &mut Vec<InputEvent>) {
        for (event, _) in self.held.drain(..) {
            out.push(InputEvent::Key(event));
        }
        self.state = MatchState::Idle;
        self.matched.clear();
    }

    fn paste_mut(&mut self) -> &mut DecomposedPaste {
        self.paste.as_mut().expect("paste state")
    }

    /// Idle flush: release a partial candidate, but leave an active paste
    /// untouched. Its body (and a possibly-split end marker) may still be
    /// streaming; `finish` handles it at end of input.
    fn flush_idle(&mut self, out: &mut Vec<InputEvent>) {
        if self.paste.is_none() {
            self.release(out);
        }
    }

    /// Flush whatever is pending: finish an in-flight paste with the text seen
    /// so far, otherwise release a partial candidate as keys.
    fn finish(&mut self, out: &mut Vec<InputEvent>) {
        if let Some(mut paste) = self.paste.take() {
            for (_, ch) in self.held.drain(..) {
                paste.push(ch);
            }
            out.push(InputEvent::Paste(paste.text));
        } else {
            self.release(out);
        }
        self.reset_prefix();
    }
}

#[derive(Default)]
struct DecomposedPaste {
    text: String,
    /// The previous character was a CR; a following LF belongs to the same
    /// break (the host spells a pasted CRLF as CR then LF records).
    last_cr: bool,
}

impl DecomposedPaste {
    const fn new() -> Self {
        Self {
            text: String::new(),
            last_cr: false,
        }
    }

    fn push(&mut self, ch: char) {
        match ch {
            '\r' => {
                self.text.push('\n');
                self.last_cr = true;
            }
            '\n' if self.last_cr => self.last_cr = false,
            '\n' => {
                self.text.push('\n');
                self.last_cr = false;
            }
            _ => {
                self.text.push(ch);
                self.last_cr = false;
            }
        }
    }
}

fn emit_text(bytes: &[u8], out: &mut Vec<InputEvent>) {
    for character in String::from_utf8_lossy(bytes).chars() {
        emit_text_char(character, Modifiers::default(), out);
    }
}

fn emit_text_char(character: char, mut modifiers: Modifiers, out: &mut Vec<InputEvent>) {
    let code = match character {
        '\r' | '\n' => KeyCode::Enter,
        '\t' => KeyCode::Tab,
        '\x7f' | '\x08' => KeyCode::Backspace,
        '\x1b' => KeyCode::Esc,
        value if (value as u32) < 0x20 => {
            let byte = value as u8;
            if (1..=26).contains(&byte) {
                modifiers.ctrl = true;
                KeyCode::Char((b'a' + (byte - 1)) as char)
            } else {
                return;
            }
        }
        value => KeyCode::Char(value),
    };
    emit_key(code, modifiers, out);
}

fn emit_key(code: KeyCode, modifiers: Modifiers, out: &mut Vec<InputEvent>) {
    out.push(InputEvent::Key(KeyEvent { code, modifiers }));
}

fn emit_csi_u(params: &[u32], out: &mut Vec<InputEvent>) {
    let Some(code) = params.first().copied() else {
        return;
    };
    let modifiers = if params.len() > 1 {
        decode_modifier(params[1])
    } else {
        Modifiers::default()
    };
    if let Some(key) = key_from_code(code) {
        emit_key(key, modifiers, out);
    }
}

fn key_from_code(code: u32) -> Option<KeyCode> {
    Some(match code {
        13 => KeyCode::Enter,
        27 => KeyCode::Esc,
        9 => KeyCode::Tab,
        127 => KeyCode::Backspace,
        32 => KeyCode::Char(' '),
        33..=126 => KeyCode::Char(char::from_u32(code)?),
        _ => return None,
    })
}

fn param_modifiers(params: &[u32]) -> Modifiers {
    if params.len() > 1 {
        decode_modifier(params[1])
    } else {
        Modifiers::default()
    }
}

fn decode_modifier(value: u32) -> Modifiers {
    if value <= 1 {
        return Modifiers::default();
    }
    let bits = value - 1;
    Modifiers {
        shift: bits & 1 != 0,
        alt: bits & 2 != 0,
        ctrl: bits & 4 != 0,
    }
}

fn win32_modifiers(control_state: u32) -> Modifiers {
    Modifiers {
        shift: control_state & 0x10 != 0,
        alt: control_state & 0x03 != 0,
        ctrl: control_state & 0x0c != 0,
    }
}

fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 16 | 17 | 18 | 91 | 92)
}

fn win32_vk_key(vk: u32, shift: bool) -> Option<KeyCode> {
    Some(match vk {
        8 => KeyCode::Backspace,
        9 => KeyCode::Tab,
        13 => KeyCode::Enter,
        27 => KeyCode::Esc,
        32 => KeyCode::Char(' '),
        33 => KeyCode::PageUp,
        34 => KeyCode::PageDown,
        35 => KeyCode::End,
        36 => KeyCode::Home,
        37 => KeyCode::Left,
        38 => KeyCode::Up,
        39 => KeyCode::Right,
        40 => KeyCode::Down,
        45 => KeyCode::Insert,
        46 => KeyCode::Delete,
        48..=57 => KeyCode::Char(char::from_u32(vk)?),
        65..=90 => {
            let letter = (b'a' + (vk as u8 - 65)) as char;
            if shift {
                KeyCode::Char(letter.to_ascii_uppercase())
            } else {
                KeyCode::Char(letter)
            }
        }
        112..=123 => KeyCode::F((vk - 111) as u8),
        _ => return None,
    })
}

fn handle_sgr_mouse(body: &[u8], final_byte: u8, out: &mut Vec<InputEvent>) {
    if let Some(mouse) = sgr_mouse_event(body, final_byte) {
        out.push(InputEvent::Mouse(mouse));
    }
}

fn sgr_mouse_event(body: &[u8], final_byte: u8) -> Option<MouseEvent> {
    let params = parse_params(body);
    if params.len() < 3 {
        return None;
    }
    let button = params[0];
    let x = params[1].saturating_sub(1) as u16;
    let y = params[2].saturating_sub(1) as u16;
    let modifiers = Modifiers {
        shift: button & 0x04 != 0,
        alt: button & 0x08 != 0,
        ctrl: button & 0x10 != 0,
    };

    let kind = if button & 0x40 != 0 {
        match button & 0x03 {
            0 => MouseEventKind::ScrollUp,
            1 => MouseEventKind::ScrollDown,
            2 => MouseEventKind::ScrollLeft,
            _ => MouseEventKind::ScrollRight,
        }
    } else if final_byte == b'm' {
        MouseEventKind::Up(mouse_button(button))
    } else if button & 0x20 != 0 {
        if button & 0x03 == 3 {
            MouseEventKind::Move
        } else {
            MouseEventKind::Drag(mouse_button(button))
        }
    } else {
        MouseEventKind::Down(mouse_button(button))
    };

    Some(MouseEvent {
        kind,
        x,
        y,
        modifiers,
    })
}

/// Parse a reassembled SGR report (`ESC [ < b;x;y M/m`).
fn sgr_mouse_event_str(sequence: &str) -> Option<MouseEvent> {
    let bytes = sequence.as_bytes();
    if !sequence.starts_with(MOUSE_PREFIX) || bytes.len() < MOUSE_PREFIX.len() + 2 {
        return None;
    }
    let final_byte = *bytes.last()?;
    if final_byte != b'M' && final_byte != b'm' {
        return None;
    }
    sgr_mouse_event(&bytes[MOUSE_PREFIX.len()..bytes.len() - 1], final_byte)
}

fn mouse_button(button: u32) -> MouseButton {
    match button & 0x03 {
        1 => MouseButton::Middle,
        2 => MouseButton::Right,
        _ => MouseButton::Left,
    }
}

fn handle_ss3(final_byte: u8, out: &mut Vec<InputEvent>) {
    let code = match final_byte {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        b'P' => KeyCode::F(1),
        b'Q' => KeyCode::F(2),
        b'R' => KeyCode::F(3),
        b'S' => KeyCode::F(4),
        _ => return,
    };
    emit_key(code, Modifiers::default(), out);
}

fn parse_params(body: &[u8]) -> Vec<u32> {
    if body.is_empty() {
        return Vec::new();
    }
    body.split(|byte| *byte == b';')
        .map(|part| {
            if part.is_empty() {
                0
            } else {
                part.iter().fold(0u32, |value, digit| {
                    value
                        .saturating_mul(10)
                        .saturating_add(u32::from(digit.saturating_sub(b'0')))
                })
            }
        })
        .collect()
}

fn csi_end(bytes: &[u8]) -> Option<usize> {
    for (index, byte) in bytes.iter().enumerate().skip(2) {
        match byte {
            0x40..=0x7e => return Some(index),
            0x20..=0x3f => {}
            _ => return None,
        }
    }
    None
}

fn osc_end(bytes: &[u8]) -> Option<usize> {
    let mut index = 2;
    while index < bytes.len() {
        if bytes[index] == 0x07 {
            return Some(index);
        }
        if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'\\') {
            return Some(index + 1);
        }
        index += 1;
    }
    None
}

fn st_end(bytes: &[u8]) -> Option<usize> {
    let mut index = 2;
    while index + 1 < bytes.len() {
        if bytes[index] == 0x1b && bytes[index + 1] == b'\\' {
            return Some(index + 1);
        }
        index += 1;
    }
    None
}

fn find_seq(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn utf8_prefix_len(bytes: &[u8]) -> Option<usize> {
    match std::str::from_utf8(bytes) {
        Ok(_) => Some(bytes.len()),
        Err(error) => {
            let valid = error.valid_up_to();
            if error.error_len().is_none() && valid == 0 {
                None
            } else {
                Some(valid)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(bytes: &[u8]) -> Vec<InputEvent> {
        let mut parser = VtParser::new();
        let mut out = Vec::new();
        parser.feed(bytes, &mut out);
        out
    }

    fn key(event: &InputEvent) -> (&KeyCode, &Modifiers) {
        let InputEvent::Key(key) = event else {
            panic!("expected key, got {event:?}");
        };
        (&key.code, &key.modifiers)
    }

    #[test]
    fn win32_shift_enter_keeps_modifier() {
        let out = events(b"\x1b[13;28;13;1;16;1_");
        assert_eq!(out.len(), 1);
        let (code, modifiers) = key(&out[0]);
        assert_eq!(code, &KeyCode::Enter);
        assert!(modifiers.shift);
    }

    /// A host that honours `?9001h` reports a physically held Alt as the
    /// LEFT_ALT_PRESSED bit of one record (`Cs=2`). This is the only shape the
    /// app can read Alt from on Windows: the `input_pty` alt cases cannot drive
    /// it, because ConPTY re-synthesizes escape-prefixed bytes written from
    /// outside into records without the bit.
    #[test]
    fn win32_alt_records_keep_the_alt_modifier() {
        let out = events(b"\x1b[87;46;119;1;2;1_\x1b[37;75;0;1;2;1_");
        assert_eq!(out.len(), 2, "{out:?}");
        let (code, modifiers) = key(&out[0]);
        assert_eq!(code, &KeyCode::Char('w'));
        assert!(modifiers.alt);
        let (code, modifiers) = key(&out[1]);
        assert_eq!(code, &KeyCode::Left);
        assert!(modifiers.alt);
    }

    #[test]
    fn win32_keyup_and_repeat_are_handled() {
        assert!(events(b"\x1b[13;28;13;0;0;1_").is_empty());
        let out = events(b"\x1b[65;30;97;1;0;3_");
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|event| {
            let (code, _) = key(event);
            code == &KeyCode::Char('a')
        }));
    }

    #[test]
    fn win32_surrogate_pair_becomes_one_char() {
        let out = {
            let mut parser = VtParser::new();
            let mut out = Vec::new();
            parser.feed(b"\x1b[0;0;55357;1;0;1_", &mut out);
            assert!(out.is_empty());
            parser.feed(b"\x1b[0;0;56832;1;0;1_", &mut out);
            out
        };
        assert_eq!(out.len(), 1);
        let (code, _) = key(&out[0]);
        assert_eq!(code, &KeyCode::Char('😀'));
    }

    #[test]
    fn classic_and_modified_keys_map_to_codes() {
        let out = events(b"\x1b[1;2A\x1b[Z");
        assert_eq!(out.len(), 2);
        let (code, modifiers) = key(&out[0]);
        assert_eq!(code, &KeyCode::Up);
        assert!(modifiers.shift);
        let (code, modifiers) = key(&out[1]);
        assert_eq!(code, &KeyCode::BackTab);
        assert!(modifiers.shift);
    }

    #[cfg(feature = "media")]
    #[test]
    fn image_probe_responses_do_not_become_keys() {
        use crate::caps::{ImageSupport, ProbeState};
        use tui_core::ImageProtocol;

        let probe = ImageProbe::new(ImageSupport::default(), false);
        let mut parser = VtParser::with_probe(probe.clone());
        let mut out = Vec::new();
        parser.feed(b"\x1b[?62;4c\x1b[6;18;9t", &mut out);
        assert!(out.is_empty());

        let support = probe.snapshot();
        assert_eq!(support.protocol, ImageProtocol::Sixel);
        assert_eq!(support.cell_px, Some((9, 18)));
        assert_eq!(support.probe, ProbeState::Ready);
    }

    #[test]
    fn csi_u_and_modify_other_keys_are_supported() {
        let out = events(b"\x1b[13;5u\x1b[27;5;13~");
        assert_eq!(out.len(), 2);
        for event in &out {
            let (code, modifiers) = key(event);
            assert_eq!(code, &KeyCode::Enter);
            assert!(modifiers.ctrl);
        }
    }

    #[test]
    fn sgr_mouse_drag_release_and_wheel() {
        let out = events(b"\x1b[<32;10;5M\x1b[<0;10;5m\x1b[<64;10;5M");
        assert_eq!(out.len(), 3);
        let InputEvent::Mouse(mouse) = &out[0] else {
            panic!("expected mouse");
        };
        assert!(matches!(
            mouse.kind,
            MouseEventKind::Drag(MouseButton::Left)
        ));
        assert_eq!(mouse.x, 9);
        assert_eq!(mouse.y, 4);
        let InputEvent::Mouse(mouse) = &out[1] else {
            panic!("expected mouse");
        };
        assert!(matches!(mouse.kind, MouseEventKind::Up(MouseButton::Left)));
        let InputEvent::Mouse(mouse) = &out[2] else {
            panic!("expected mouse");
        };
        assert!(matches!(mouse.kind, MouseEventKind::ScrollUp));
    }

    #[test]
    fn bracketed_paste_is_one_event_and_split_chunks_are_kept() {
        let mut parser = VtParser::new();
        let mut out = Vec::new();
        parser.feed(b"\x1b[200~a\x1b[2", &mut out);
        assert!(out.is_empty());
        parser.feed(b"01~", &mut out);
        assert_eq!(out.len(), 1);
        let InputEvent::Paste(text) = &out[0] else {
            panic!("expected paste");
        };
        assert_eq!(text, "a");
    }

    #[test]
    fn ctrl_c_is_parsed_as_a_ctrl_key_not_a_copy_command() {
        let out = events(b"\x03");
        assert_eq!(out.len(), 1);
        let (code, modifiers) = key(&out[0]);
        assert_eq!(code, &KeyCode::Char('c'));
        assert!(modifiers.ctrl);
    }

    #[test]
    fn focus_and_text_controls_are_normalized() {
        let out = events(b"\x1b[Ia\t\r");
        assert_eq!(out.len(), 4);
        assert!(matches!(out[0], InputEvent::Focus(true)));
        let (code, _) = key(&out[1]);
        assert_eq!(code, &KeyCode::Char('a'));
        let (code, _) = key(&out[2]);
        assert_eq!(code, &KeyCode::Tab);
        let (code, _) = key(&out[3]);
        assert_eq!(code, &KeyCode::Enter);
    }

    #[test]
    fn incomplete_escape_is_flushed_as_escape() {
        let mut parser = VtParser::new();
        let mut out = Vec::new();
        parser.feed(b"\x1b", &mut out);
        assert!(out.is_empty());
        parser.flush(&mut out);
        assert_eq!(out.len(), 1);
        let (code, _) = key(&out[0]);
        assert_eq!(code, &KeyCode::Esc);
    }

    /// 外部写进终端的 `\x1b[B` 被 conhost 拆成一行 `Vk=Sc=Cs=0` 记录：重组必须还原
    /// 成方向键，而不是退化成 Esc 加两个字母
    #[test]
    fn decomposed_classic_key_sequence_becomes_the_key() {
        let out = events(&synthesized("\x1b[B"));
        assert_eq!(out.len(), 1, "{out:?}");
        let (code, modifiers) = key(&out[0]);
        assert_eq!(code, &KeyCode::Down);
        assert_eq!(*modifiers, Modifiers::default());

        let out = events(&synthesized("\x1b[1;3D"));
        assert_eq!(out.len(), 1, "{out:?}");
        let (code, modifiers) = key(&out[0]);
        assert_eq!(code, &KeyCode::Left);
        assert!(modifiers.alt);

        let out = events(&synthesized("\x1b[3~"));
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(key(&out[0]).0, &KeyCode::Delete);
    }

    // ---- decomposed protocol stream (see PASTE_START) ---------------------

    /// One win32 record: `CSI Vk;Sc;Uc;Kd;Cs;Rc _`.
    fn record(vk: u32, sc: u32, uc: u32, key_down: u32, cs: u32) -> Vec<u8> {
        format!("\x1b[{vk};{sc};{uc};{key_down};{cs};1_").into_bytes()
    }

    /// The shape a 9001 host uses for synthesized protocol bytes: one
    /// record per UTF-16 unit, Vk=Sc=0.
    fn synthesized(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for ch in text.chars() {
            out.extend(record(0, 0, ch as u32, 1, 0));
        }
        out
    }

    /// A paste stream as a 9001 host emits it: the markers are synthesized
    /// records, while the body carries the "typed" Vk/Sc pair.
    fn paste_stream(body: &str) -> Vec<u8> {
        let mut out = synthesized(PASTE_START);
        for ch in body.chars() {
            out.extend(record(0x41, 0x1e, ch as u32, 1, 0));
            out.extend(record(0x41, 0x1e, ch as u32, 0, 0));
        }
        out.extend(synthesized(PASTE_END));
        out
    }

    #[test]
    fn decomposed_paste_is_reassembled() {
        let out = events(&paste_stream("hello"));
        assert_eq!(out.len(), 1, "{out:?}");
        let InputEvent::Paste(text) = &out[0] else {
            panic!("expected paste, got {out:?}");
        };
        assert_eq!(text, "hello");
    }

    #[test]
    fn decomposed_paste_folds_crlf() {
        let out = events(&paste_stream("a\r\nb"));
        let InputEvent::Paste(text) = &out[0] else {
            panic!("expected paste, got {out:?}");
        };
        assert_eq!(text, "a\nb");
    }

    #[test]
    fn decomposed_paste_survives_split_reads() {
        let mut parser = VtParser::new();
        let mut out = Vec::new();
        for chunk in paste_stream("hello").chunks(7) {
            parser.feed(chunk, &mut out);
        }
        assert_eq!(out.len(), 1, "{out:?}");
        let InputEvent::Paste(text) = &out[0] else {
            panic!("expected paste, got {out:?}");
        };
        assert_eq!(text, "hello");
    }

    #[test]
    fn decomposed_paste_false_start_is_released_as_keys() {
        let out = events(&synthesized("\x1b[20x"));
        let codes: Vec<KeyCode> = out.iter().map(|event| *key(event).0).collect();
        assert_eq!(
            codes,
            vec![
                KeyCode::Esc,
                KeyCode::Char('['),
                KeyCode::Char('2'),
                KeyCode::Char('0'),
                KeyCode::Char('x'),
            ]
        );
    }

    #[test]
    fn decomposed_mouse_is_reassembled() {
        let out = events(&synthesized("\x1b[<0;11;6M"));
        assert_eq!(out.len(), 1, "{out:?}");
        let InputEvent::Mouse(mouse) = &out[0] else {
            panic!("expected mouse, got {out:?}");
        };
        assert!(matches!(
            mouse.kind,
            MouseEventKind::Down(MouseButton::Left)
        ));
        assert_eq!(mouse.x, 10);
        assert_eq!(mouse.y, 5);
    }

    #[test]
    fn decomposed_mouse_false_start_is_released_as_keys() {
        let out = events(&synthesized("\x1b[<0;x"));
        let codes: Vec<KeyCode> = out.iter().map(|event| *key(event).0).collect();
        assert_eq!(
            codes,
            vec![
                KeyCode::Esc,
                KeyCode::Char('['),
                KeyCode::Char('<'),
                KeyCode::Char('0'),
                KeyCode::Char(';'),
                KeyCode::Char('x'),
            ]
        );
    }

    #[test]
    fn decomposed_paste_is_finished_on_eof() {
        let mut parser = VtParser::new();
        let mut out = Vec::new();
        parser.feed(&synthesized("\x1b[200~hi"), &mut out);
        assert!(out.is_empty(), "{out:?}");
        parser.finish(&mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(matches!(&out[0], InputEvent::Paste(text) if text == "hi"));
    }

    #[test]
    fn decomposed_idle_flush_keeps_paste_open() {
        let mut parser = VtParser::new();
        let mut out = Vec::new();
        parser.feed(&synthesized("\x1b[200~hi"), &mut out);
        parser.flush(&mut out);
        assert!(out.is_empty(), "{out:?}");
        parser.feed(&synthesized("!\x1b[201~"), &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(matches!(&out[0], InputEvent::Paste(text) if text == "hi!"));
    }

    #[test]
    fn decomposed_end_marker_survives_idle_flush() {
        let mut parser = VtParser::new();
        let mut out = Vec::new();
        parser.feed(&synthesized("\x1b[200~hi\x1b[20"), &mut out);
        parser.flush(&mut out);
        assert!(out.is_empty(), "{out:?}");
        parser.feed(&synthesized("1~"), &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(matches!(&out[0], InputEvent::Paste(text) if text == "hi"));
    }

    #[test]
    fn decomposed_prefix_is_released_on_flush() {
        let mut parser = VtParser::new();
        let mut out = Vec::new();
        parser.feed(&synthesized("\x1b["), &mut out);
        assert!(out.is_empty(), "{out:?}");
        parser.flush(&mut out);
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(key(&out[0]).0, &KeyCode::Esc);
        assert_eq!(key(&out[1]).0, &KeyCode::Char('['));
    }

    #[test]
    fn leaked_probe_replies_never_become_keys() {
        let mut parser = VtParser::new();
        let mut out = Vec::new();
        parser.feed(
            &synthesized("\x1b[?62;4c\x1b[6;18;9t\x1b[4;528;800t"),
            &mut out,
        );
        assert!(out.is_empty(), "{out:?}");
        parser.feed(&record(0x41, 0x1e, 97, 1, 0), &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(key(&out[0]).0, &KeyCode::Char('a'));
    }

    #[cfg(feature = "media")]
    #[test]
    fn leaked_probe_replies_reach_the_probe_across_chunks() {
        use crate::caps::{ImageSupport, ProbeState};
        use tui_core::ImageProtocol;

        let probe = ImageProbe::new(ImageSupport::default(), false);
        let mut parser = VtParser::with_probe(probe.clone());
        let mut out = Vec::new();
        let stream = synthesized("\x1b[?62;4c\x1b[6;18;9t\x1b[4;528;800t");
        for chunk in stream.chunks(7) {
            parser.feed(chunk, &mut out);
        }
        assert!(out.is_empty(), "{out:?}");
        let support = probe.snapshot();
        assert_eq!(support.protocol, ImageProtocol::Sixel);
        assert_eq!(support.cell_px, Some((9, 18)));
        assert_eq!(support.probe, ProbeState::Ready);
    }
}
