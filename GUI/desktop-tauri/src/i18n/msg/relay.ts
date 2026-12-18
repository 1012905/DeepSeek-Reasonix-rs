import type { Messages } from "./types";

export const RELAY: Messages = {
  "relay.code_expires": { zh: "还有 {n} 分钟有效", en: "Valid for {n} more minutes" },
  "relay.code_label": { zh: "配对码", en: "Pairing code" },
  "relay.code_placeholder": { zh: "六位数字", en: "Six digits" },
  "relay.connect": { zh: "连接", en: "Connect" },
  "relay.connected": { zh: "已连接", en: "Connected" },
  "relay.connecting": { zh: "正在连接…", en: "Connecting…" },
  "relay.err_ended": { zh: "桌面端已断开这次连接，请重新获取配对码。", en: "The desktop closed this session. Ask it for a new pairing code." },
  "relay.err_invalid_code": { zh: "这个配对码没有打开会话。先核对六位数字有没有输错；如果没输错，说明它已经过期或失效，请在 Reasonix Studio (Rust) 的「设置 → 远程 → 网页访问」里重新获取一个配对码，再试一次。", en: "That pairing code did not open a session. Check the six digits were typed correctly; if they were, it has expired or is no longer valid, so get a fresh code from Reasonix Studio (Rust) under Settings → Remote → Web access and try that one." },
  "relay.err_offline": { zh: "连不上中继服务，请检查网络后重试。", en: "The relay cannot be reached. Check the connection and try again." },
  "relay.err_protocol": { zh: "网页和桌面端未能完成握手，请更新 Reasonix Studio (Rust) 或刷新本页。", en: "The page and the desktop could not complete the handshake. Update Reasonix Studio (Rust) or reload this page." },
  "relay.offline": { zh: "离线", en: "Offline" },
  "relay.online": { zh: "在线", en: "Online" },
  "relay.pair_hint": { zh: "输入 Reasonix Studio (Rust) 中「设置 → 远程 → 网页访问」里显示的配对码。", en: "Enter the pairing code shown in Reasonix Studio (Rust) under Settings → Remote → Web access." },
  "relay.pair_title": { zh: "连接到这台电脑", en: "Connect to this desktop" },
  "relay.show_code": { zh: "显示配对码", en: "Show pairing code" },
  "relay.turn_off": { zh: "关闭", en: "Turn off" },
  "relay.turn_on": { zh: "开启", en: "Turn on" },
  "relay.web_access": { zh: "网页访问", en: "Web access" },
  "relay.web_access_hint": { zh: "在浏览器里打开 Reasonix 网页版，输入配对码即可访问这台电脑。", en: "Open the Reasonix web app in a browser and enter a pairing code to reach this computer." },
};
