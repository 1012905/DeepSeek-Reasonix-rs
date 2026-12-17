import { MONO_FAMILY } from './metrics';

// 中文网字项目把字体按 unicode-range 切片、按字重分包，只能吃 CDN 上的 result.css；字体文件不进仓库
const CDN = 'https://cdn.jsdelivr.net/npm/@chinese-fonts/maple-mono-cn@2.0.0/dist';
// 300 暗色、400 正文、600 粗体：缺 600 浏览器会合成加粗，步进被撑宽后整块格子对不齐
const VARIANTS = ['MapleMono-CN-Light', 'MapleMono-CN-Regular', 'MapleMono-CN-SemiBold'];
// 斜体不进启动门槛：合成斜体不改步进，真斜体随后台到货由 loadingdone 重画补上
const ITALIC_VARIANTS = ['MapleMono-CN-Italic', 'MapleMono-CN-SemiBoldItalic'];
const WEIGHTS = [300, 400, 600];
// 首屏只催 W 所在子集：格宽就靠它，其余字形按需加载，到货后整幅重画
const PROBE = 'WM0il';
const GATE_MS = 2000;

const addSheet = (variant: string) => new Promise<HTMLLinkElement | null>((resolve) => {
  const link = document.createElement('link');
  link.rel = 'stylesheet';
  link.href = `${CDN}/${variant}/result.css`;
  link.onload = () => resolve(link);
  link.onerror = () => resolve(null);
  document.head.appendChild(link);
});

const loaded = (weight: number) => document.fonts
  .load(`${weight} 16px "${MONO_FAMILY}"`, PROBE)
  .then((faces) => faces.length > 0, () => false);

// 回退默认：撤掉 @font-face，别让晚到的字体套在按本机字体量好的格子上
const drop = (sheets: (HTMLLinkElement | null)[]) => {
  for (const sheet of sheets) sheet?.remove();
};

export const ensureTerminalFont = async (): Promise<boolean> => {
  if (navigator.onLine === false) return false;
  const sheets = await Promise.all(VARIANTS.map(addSheet));
  if (sheets.includes(null)) {
    drop(sheets);
    return false;
  }
  const ready = Promise.all(WEIGHTS.map(loaded)).then((results) => results.every(Boolean));
  let timer = 0;
  const timeout = new Promise<boolean>((resolve) => {
    timer = window.setTimeout(() => resolve(false), GATE_MS);
  });
  const ok = await Promise.race([ready, timeout]);
  window.clearTimeout(timer);
  if (!ok) {
    drop(sheets);
    return false;
  }
  void Promise.all(ITALIC_VARIANTS.map(addSheet));
  return true;
};
